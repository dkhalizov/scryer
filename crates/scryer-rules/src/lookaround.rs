//! fork (P124): `scryer.regex_match`, regex matching with lookarounds.
//!
//! `regex.match` has none, and arr custom formats lean on them. A pattern is
//! matched by carrying the set of reachable text positions through it, never by
//! backtracking: a lookahead holds where its body, walked backwards from every
//! position, arrives; a lookbehind where it arrives walking forwards. Each
//! assertion is one pass over the text, so its width and nesting are cheap.
//! Only stars nested in stars and long literals can still multiply, and
//! [`MAX_WORK`] stops them with an error, because the engine's own time limit
//! cannot interrupt a builtin.

use regex_syntax::hir::{Class, Hir, HirKind, Look};
use std::cell::Cell;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

/// The import limit of the translator; the longest stock lookaround pattern
/// has 504.
const MAX_PATTERN_BYTES: usize = 8 * 1024;
/// [`LookaroundRegex::bytes`] a pattern may compile to: one `\w` takes 6 KiB.
const MAX_COMPILED_BYTES: usize = 4 * 1024 * 1024;
const MAX_NESTING: usize = 64;
/// Text positions visited per match, some tens of milliseconds. Stock arr
/// formats stay far below a hundredth of it on a release name.
const MAX_WORK: usize = 50_000_000;
/// Compiled bytes kept; a pattern that would pass it drops the others.
const MAX_CACHED_BYTES: usize = 64 * 1024 * 1024;

const MARKER: &str = "__scryer_look_";
/// Prefix, looks behind, negated.
const LOOKAROUNDS: [(&str, bool, bool); 4] = [
    ("(?=", false, false),
    ("(?!", false, true),
    ("(?<=", true, false),
    ("(?<!", true, true),
];

/// Text positions, `0..=chars`: whether a walk can stand there.
type Positions = Vec<bool>;

/// A compiled pattern. Its syntax and case folding are the `regex` crate's.
/// `$` also matches before a final line feed, as in .NET, and the only inline
/// flag is `i`, for the whole pattern.
#[derive(Debug)]
pub struct LookaroundRegex {
    /// The pattern with each lookaround replaced by an empty marker group.
    hir: Hir,
    lookarounds: Vec<Lookaround>,
    /// Estimated memory of all of it, lookaround bodies included.
    bytes: usize,
}

#[derive(Debug)]
struct Lookaround {
    behind: bool,
    negate: bool,
    body: LookaroundRegex,
}

impl LookaroundRegex {
    pub fn new(pattern: &str) -> Result<Self, String> {
        if pattern.len() > MAX_PATTERN_BYTES {
            return Err("the pattern is too long".to_string());
        }
        let mut rest = pattern;
        let mut flags = "";
        while let Some(after) = rest.strip_prefix("(?i)") {
            flags = "(?i)";
            rest = after;
        }
        Self::parse(&mut rest, flags, 0)
    }

    /// Reads up to the end, or for a lookaround body past its closing bracket.
    fn parse(rest: &mut &str, flags: &str, nesting: usize) -> Result<Self, String> {
        if nesting > MAX_NESTING {
            return Err("lookarounds nest too deeply".to_string());
        }
        let mut pattern = flags.to_string();
        let mut lookarounds = Vec::new();
        let mut open_groups = 0usize;
        loop {
            let Some(first) = rest.chars().next() else {
                if nesting > 0 {
                    return Err("unclosed lookaround".to_string());
                }
                break;
            };
            let lookaround = if let Some((prefix, behind, negate)) = LOOKAROUNDS
                .into_iter()
                .find(|(prefix, ..)| rest.starts_with(prefix))
            {
                *rest = &rest[prefix.len()..];
                Some(Lookaround {
                    behind,
                    negate,
                    body: Self::parse(rest, flags, nesting + 1)?,
                })
            } else if let Some(after) = rest.strip_prefix('$').or(rest.strip_prefix("\\Z")) {
                *rest = after;
                Some(Lookaround {
                    behind: false,
                    negate: false,
                    body: Self::compile("\\n?\\z", Vec::new())?,
                })
            } else {
                None
            };
            if let Some(lookaround) = lookaround {
                pattern.push_str(&format!("(?P<{MARKER}{}>)", lookarounds.len()));
                lookarounds.push(lookaround);
                continue;
            }
            let length = match first {
                '\\' => 1 + rest[1..].chars().next().map_or(0, char::len_utf8),
                '[' => class_length(rest),
                '(' => {
                    let flag = rest.strip_prefix("(?").and_then(|rest| rest.chars().next());
                    let repeated =
                        !flags.is_empty() && (rest.starts_with("(?i)") || rest.starts_with("(?i:"));
                    if !repeated && flag.is_some_and(|f| f == '-' || f.is_ascii_lowercase()) {
                        return Err("inline flags other than a leading (?i)".to_string());
                    }
                    open_groups += 1;
                    1
                }
                ')' if open_groups == 0 && nesting > 0 => {
                    *rest = &rest[1..];
                    break;
                }
                ')' => {
                    open_groups = open_groups.saturating_sub(1);
                    1
                }
                other => other.len_utf8(),
            };
            pattern.push_str(&rest[..length]);
            *rest = &rest[length..];
        }
        Self::compile(&pattern, lookarounds)
    }

    fn compile(pattern: &str, lookarounds: Vec<Lookaround>) -> Result<Self, String> {
        let hir = regex_syntax::parse(pattern).map_err(|error| match error {
            regex_syntax::Error::Parse(error) => error.kind().to_string(),
            regex_syntax::Error::Translate(error) => error.kind().to_string(),
            other => other.to_string(),
        })?;
        if hir.properties().look_set().iter().any(|look| {
            !matches!(
                look,
                Look::Start | Look::End | Look::WordUnicode | Look::WordUnicodeNegate
            )
        }) {
            return Err("unsupported assertion".to_string());
        }
        let bytes = lookarounds
            .iter()
            .fold(hir_bytes(&hir), |bytes, look| bytes + look.body.bytes);
        if bytes > MAX_COMPILED_BYTES {
            return Err("the compiled pattern is too large".to_string());
        }
        Ok(Self {
            hir,
            lookarounds,
            bytes,
        })
    }

    /// An error when the match takes too much work; never a false "no match".
    pub fn is_match(&self, text: &str) -> Result<bool, String> {
        let text: Vec<char> = text.chars().collect();
        let work = Cell::new(MAX_WORK);
        let matches = self.reachable(&text, false, &work).contains(&true);
        if work.get() == 0 {
            return Err("the pattern takes too long to match".to_string());
        }
        Ok(matches)
    }

    /// Where a match that may begin (`backward`: end) anywhere ends (begins).
    fn reachable(&self, text: &[char], backward: bool, work: &Cell<usize>) -> Positions {
        let holds: Vec<Positions> = self
            .lookarounds
            .iter()
            .map(|look| {
                let mut holds = look.body.reachable(text, !look.behind, work);
                holds.iter_mut().for_each(|held| *held ^= look.negate);
                holds
            })
            .collect();
        let walk = Walk {
            text,
            backward,
            holds,
            work,
        };
        walk.step(&self.hir, vec![true; text.len() + 1])
    }
}

struct Walk<'a> {
    text: &'a [char],
    backward: bool,
    /// Per marker group, where its lookaround holds.
    holds: Vec<Positions>,
    /// What is left of [`MAX_WORK`].
    work: &'a Cell<usize>,
}

impl Walk<'_> {
    /// Every position one match of `hir` can lead to from the positions in `at`.
    fn step(&self, hir: &Hir, mut at: Positions) -> Positions {
        if !self.spend(at.len()) {
            return vec![false; at.len()];
        }
        if !at.contains(&true) {
            return at;
        }
        match hir.kind() {
            HirKind::Empty => at,
            HirKind::Literal(literal) => {
                let literal = String::from_utf8_lossy(&literal.0);
                let consume = |at, wanted| self.consume(at, |c| c == wanted);
                if self.backward {
                    literal.chars().rev().fold(at, consume)
                } else {
                    literal.chars().fold(at, consume)
                }
            }
            HirKind::Class(class) => self.consume(at, |c| class_contains(class, c)),
            HirKind::Look(look) => {
                for (position, reached) in at.iter_mut().enumerate() {
                    *reached = *reached && self.look_holds(*look, position);
                }
                at
            }
            HirKind::Capture(capture) => {
                let marker = capture
                    .name
                    .as_deref()
                    .and_then(|name| name.strip_prefix(MARKER)?.parse::<usize>().ok())
                    .and_then(|index| self.holds.get(index));
                let Some(holds) = marker else {
                    return self.step(&capture.sub, at);
                };
                at.iter_mut()
                    .zip(holds)
                    .for_each(|(reached, held)| *reached &= held);
                at
            }
            HirKind::Concat(parts) if self.backward => {
                parts.iter().rev().fold(at, |at, part| self.step(part, at))
            }
            HirKind::Concat(parts) => parts.iter().fold(at, |at, part| self.step(part, at)),
            HirKind::Alternation(options) => {
                let mut reached = vec![false; at.len()];
                for option in options {
                    add(&mut reached, &self.step(option, at.clone()));
                }
                reached
            }
            HirKind::Repetition(repetition) => {
                for _ in 0..repetition.min {
                    let next = self.step(&repetition.sub, at.clone());
                    // Neither an empty nor an unchanged set moves any further.
                    if next == at {
                        break;
                    }
                    at = next;
                }
                let mut newest = at.clone();
                for _ in repetition.min..repetition.max.unwrap_or(u32::MAX) {
                    newest = self.step(&repetition.sub, newest);
                    newest
                        .iter_mut()
                        .zip(&at)
                        .for_each(|(new, known)| *new &= !known);
                    if !newest.contains(&true) {
                        break;
                    }
                    add(&mut at, &newest);
                }
                at
            }
        }
    }

    /// Whether the budget still covers `work` more positions.
    fn spend(&self, work: usize) -> bool {
        self.work.set(self.work.get().saturating_sub(work));
        self.work.get() > 0
    }

    fn consume(&self, at: Positions, accepts: impl Fn(char) -> bool) -> Positions {
        let mut reached = vec![false; at.len()];
        // Charged here too: one literal calls this once per character.
        if !self.spend(at.len()) {
            return reached;
        }
        for (index, c) in self.text.iter().enumerate() {
            let (from, to) = if self.backward {
                (index + 1, index)
            } else {
                (index, index + 1)
            };
            reached[to] = at[from] && accepts(*c);
        }
        reached
    }

    fn look_holds(&self, look: Look, position: usize) -> bool {
        let word = |index: Option<usize>| {
            index
                .and_then(|index| self.text.get(index))
                .is_some_and(|c| regex_syntax::is_word_character(*c))
        };
        let at_boundary = || word(position.checked_sub(1)) != word(Some(position));
        match look {
            Look::Start => position == 0,
            Look::End => position == self.text.len(),
            Look::WordUnicode => at_boundary(),
            Look::WordUnicodeNegate => !at_boundary(),
            _ => false,
        }
    }
}

fn add(to: &mut Positions, from: &Positions) {
    to.iter_mut().zip(from).for_each(|(to, from)| *to |= from);
}

/// Estimated memory of a parsed pattern, its nodes and class ranges.
fn hir_bytes(hir: &Hir) -> usize {
    /// A node with its boxed properties.
    const NODE: usize = 128;
    NODE + match hir.kind() {
        HirKind::Empty | HirKind::Look(_) => 0,
        HirKind::Literal(literal) => literal.0.len(),
        HirKind::Class(Class::Unicode(class)) => std::mem::size_of_val(class.ranges()),
        HirKind::Class(Class::Bytes(class)) => std::mem::size_of_val(class.ranges()),
        HirKind::Repetition(repetition) => hir_bytes(&repetition.sub),
        HirKind::Capture(capture) => hir_bytes(&capture.sub),
        HirKind::Concat(parts) | HirKind::Alternation(parts) => parts.iter().map(hir_bytes).sum(),
    }
}

fn class_contains(class: &Class, c: char) -> bool {
    let Class::Unicode(class) = class else {
        return false;
    };
    class
        .ranges()
        .binary_search_by(|range| {
            if range.end() < c {
                std::cmp::Ordering::Less
            } else if range.start() > c {
                std::cmp::Ordering::Greater
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .is_ok()
}

/// Bytes of the character class `pattern` starts with; all of it if unclosed.
fn class_length(pattern: &str) -> usize {
    let mut depth = 0usize;
    let mut opened_at = 0;
    let mut chars = pattern.char_indices();
    while let Some((index, c)) = chars.next() {
        match c {
            '\\' => {
                chars.next();
            }
            '[' => {
                depth += 1;
                opened_at = index + 1;
                if pattern[opened_at..].starts_with('^') {
                    opened_at += 1;
                }
            }
            // A bracket right after the opening one is a member.
            ']' if index != opened_at => {
                depth -= 1;
                if depth == 0 {
                    return index + 1;
                }
            }
            _ => {}
        }
    }
    pattern.len()
}

/// Compiled patterns by source.
#[derive(Default)]
struct PatternCache {
    patterns: HashMap<String, Arc<LookaroundRegex>>,
    bytes: usize,
}

impl PatternCache {
    fn insert(&mut self, pattern: &str, regex: Arc<LookaroundRegex>) {
        if self.bytes + regex.bytes > MAX_CACHED_BYTES {
            *self = Self::default();
        }
        let bytes = regex.bytes;
        if self.patterns.insert(pattern.to_string(), regex).is_none() {
            self.bytes += bytes;
        }
    }
}

/// [`LookaroundRegex::is_match`] with the compiled pattern cached.
pub(crate) fn is_match(pattern: &str, text: &str) -> Result<bool, String> {
    static CACHE: LazyLock<Mutex<PatternCache>> = LazyLock::new(Mutex::default);
    let cache = || CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    let cached = cache().patterns.get(pattern).cloned();
    let regex = match cached {
        Some(regex) => regex,
        None => {
            let regex = Arc::new(LookaroundRegex::new(pattern)?);
            cache().insert(pattern, Arc::clone(&regex));
            regex
        }
    };
    regex.is_match(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matches(pattern: &str, text: &str) -> bool {
        LookaroundRegex::new(pattern)
            .unwrap_or_else(|error| panic!("{pattern}: {error}"))
            .is_match(text)
            .unwrap()
    }

    #[test]
    fn assertions_of_any_width_nesting_and_repetition_match_like_dotnet() {
        for (pattern, text, expected) in [
            ("a(?=b)", "ab", true),
            ("a(?=b)", "aB", false),
            ("(?i)a(?=b)", "aB", true),
            ("a(?!b)", "ab ac", true),
            // Any width behind, with an assertion inside the assertion.
            ("(?<=a|bcd*)e(?!f)", "bcdde", true),
            ("(?<=a|bcd*)e(?!f)", "bcddef", false),
            ("(?<=(?<!q)a.*)e", "a--e", true),
            ("(?<=(?<!q)a.*)e", "qa--e", false),
            // Quantified assertions, alone and inside a group.
            ("(?=foo)*bar", "bar", true),
            ("(?=foo){2}f", "fo", false),
            (r"(?i)(?:ab(?!\d))?cd(?=$|[^a-z])", "ab1CD", true),
            (r"(?i)(?:ab(?!\d))?cd(?=$|[^a-z])", "cdx", false),
            (r"^(?:ab(?!\d))+$", "abab", true),
            (r"^(?:ab(?!\d))+\d?$", "abab1", false),
            // The end is also before one final line feed.
            ("a(?=b$)", "ab\n", true),
            ("a(?=b$)", "ab\r\n", false),
            (r"a(?=b\z)", "ab\n", false),
            // Brackets of a class or an escape close nothing.
            (r"a(?=[)\]]b)", "a]b", true),
            (r"a(?=\)b)", "a)b", true),
            (r"\bé(?=ß)", "éß", true),
        ] {
            assert_eq!(matches(pattern, text), expected, "{pattern} on {text:?}");
        }
    }

    #[test]
    fn unreadable_patterns_are_errors() {
        for pattern in [
            "a(?=b",
            "a(?=b))",
            "(?m)a(?=b)",
            "a(?-i)b",
            r"(a)\1",
            "(?>a)",
            "a**(",
        ] {
            assert!(LookaroundRegex::new(pattern).is_err(), "{pattern}");
        }
        let nested = format!("{}a{}", "(?=".repeat(100), ")".repeat(100));
        assert!(LookaroundRegex::new(&nested).is_err());
    }

    #[test]
    fn a_runaway_pattern_is_an_error_and_not_a_missing_match() {
        let runaway = "^(?:(?:(?:(?:a*$|a)*$|a)*$|a)*$|a)*b(?=c)";
        let regex = LookaroundRegex::new(runaway).unwrap();
        assert!(regex.is_match(&"a".repeat(2_000)).is_err());
    }

    #[test]
    fn a_long_literal_is_charged_per_character() {
        // 8,000 characters over 10,000 positions: past the budget, not one step.
        let regex = LookaroundRegex::new(&"a".repeat(8_000)).unwrap();
        assert!(regex.is_match(&"a".repeat(10_000)).is_err());
        assert_eq!(regex.is_match(&"a".repeat(100)), Ok(false));
    }

    #[test]
    fn an_oversized_pattern_is_refused() {
        // Short to write, 6 KiB each once compiled.
        assert!(LookaroundRegex::new(&r"\w".repeat(2_000)).is_err());
        // Also when the size sits in lookaround bodies.
        let split = format!("(?={})", r"\w".repeat(500)).repeat(4);
        assert!(LookaroundRegex::new(&split).is_err());
        assert!(LookaroundRegex::new(&r"\w".repeat(100)).is_ok());
        assert!(LookaroundRegex::new(&"a".repeat(MAX_PATTERN_BYTES + 1)).is_err());
    }

    #[test]
    fn the_cache_is_bounded_by_its_total_size() {
        let mut cache = PatternCache::default();
        for index in 0..200 {
            let pattern = format!("{}{index}", r"\w".repeat(100));
            let regex = Arc::new(LookaroundRegex::new(&pattern).unwrap());
            cache.insert(&pattern, regex);
            let held: usize = cache.patterns.values().map(|regex| regex.bytes).sum();
            assert_eq!(cache.bytes, held);
            assert!(held <= MAX_CACHED_BYTES);
        }
        assert!(cache.patterns.len() < 200 && !cache.patterns.is_empty());
    }
}
