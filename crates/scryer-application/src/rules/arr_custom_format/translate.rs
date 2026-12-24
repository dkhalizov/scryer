//! Compiles normalized custom formats into one Rego module.
//!
//! Arr regexes are .NET regexes matched case-insensitively. Plain ones become
//! `regex.match` calls. Lookarounds have no Rego equivalent, so a pattern that
//! uses them becomes a `scryer.regex_match` call. fork (P124): they used to be
//! lowered into Rego relations over every `[start, end]` slice of the name,
//! which passed the evaluation limit on stock formats.

use super::codes;
use super::inspection::{ImportedFormat, MAX_SPECIFICATIONS, Specification};
use super::js::utf16_len;
use super::onig::{self, Node};
use super::rego::{
    Expr, Rule, Term, call, call_term, number, predicate, print_module, reference, single, text,
};
use super::specifications::{Compiled, compile_leaf};
use super::{ArrDiagnostic, ArrDiagnosticSeverity, ArrFormatStatus, ArrSourceApplication};
use regex::Regex;
use std::collections::HashMap;
use std::sync::LazyLock;

const MAX_REGEX_LENGTH: usize = 8_192;

static BACKREFERENCE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\\(?:[1-9]|k<)").expect("valid backreference precheck"));
static RE2_INCOMPATIBLE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\(\?>|(?:\*|\+|\?|\{[0-9]+(?:,[0-9]*)?\})\+|\\K|\(\?[x-]")
        .expect("valid RE2 precheck")
});

pub(super) struct FormatOutcome {
    pub(super) status: ArrFormatStatus,
    pub(super) diagnostics: Vec<ArrDiagnostic>,
}

pub(super) struct Translation {
    pub(super) rego_source: String,
    pub(super) name: String,
    pub(super) description: String,
    pub(super) applied_facets: Vec<String>,
    pub(super) formats: Vec<FormatOutcome>,
    pub(super) diagnostics: Vec<ArrDiagnostic>,
}

fn diagnostic(
    code: &'static str,
    message: impl Into<String>,
    format_id: &str,
    specification_index: Option<usize>,
) -> ArrDiagnostic {
    ArrDiagnostic {
        code,
        severity: ArrDiagnosticSeverity::Error,
        message: message.into(),
        location: None,
        format_id: Some(format_id.to_string()),
        specification_index,
    }
}

fn identifier(value: &str) -> String {
    let lower = value.to_lowercase();
    let mut normalized = String::with_capacity(lower.len());
    let mut in_run = false;
    for c in lower.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' {
            normalized.push(c);
            in_run = false;
        } else if !in_run {
            normalized.push('_');
            in_run = true;
        }
    }
    let trimmed = normalized.trim_matches('_');
    if trimmed.starts_with(|c: char| c.is_ascii_lowercase() || c == '_') {
        trimmed.to_string()
    } else {
        "imported_format".to_string()
    }
}

fn specification_name(format_index: usize, spec_index: usize) -> String {
    format!("_arr_{format_index}_spec_{spec_index}")
}

fn group_name(format_index: usize, group_index: usize) -> String {
    format!("_arr_{format_index}_group_{group_index}")
}

fn format_name(format_index: usize) -> String {
    format!("_arr_{format_index}_matches")
}

fn regex_failure(
    code: &'static str,
    message: impl Into<String>,
    format_id: &str,
    spec: &Specification,
) -> Compiled {
    Compiled::failed(diagnostic(code, message, format_id, Some(spec.index)))
}

/// fork (P9): Arr's `MatchString` is false on a null field
/// (RegexSpecificationBase.cs:41). Rego's string builtins raise on null
/// instead, and one raise voids every `score_entry` of the imported module.
/// The guard runs first, and a negated condition matches through `not`, as in Arr.
/// Regex compiles only produce a body (no alternatives).
pub(super) fn when_string(field: Term, mut compiled: Compiled) -> Compiled {
    compiled.body.insert(0, call("is_string", vec![field]));
    compiled
}

/// The parser is the structural gate; constructs Rego's regex engine cannot
/// express never reach generated source.
pub(super) fn compile_regex(
    value: Option<&serde_json::Value>,
    input: &Term,
    format_id: &str,
    spec: &Specification,
) -> Compiled {
    let value = match value {
        Some(serde_json::Value::String(value)) if !value.is_empty() => value.as_str(),
        _ => {
            return regex_failure(
                codes::REGEX_VALUE_INVALID,
                "Regex specifications need a non-empty string value.",
                format_id,
                spec,
            );
        }
    };
    if value.chars().any(|c| (c as u32) < 32 || c as u32 == 127) {
        return regex_failure(
            codes::REGEX_CONTROL_CHARACTER,
            "Regex control characters cannot be safely emitted by the Rego deparser.",
            format_id,
            spec,
        );
    }
    if utf16_len(value) > MAX_REGEX_LENGTH {
        return regex_failure(
            codes::REGEX_TOO_LARGE,
            format!("Regex exceeds the {MAX_REGEX_LENGTH}-character import limit."),
            format_id,
            spec,
        );
    }
    // Backreferences require capture state, which neither regex builtin keeps.
    if BACKREFERENCE.is_match(value) {
        return regex_failure(
            codes::REGEX_BACKREFERENCE_UNSUPPORTED,
            "Backreferences cannot be represented by Rego's regex engine.",
            format_id,
            spec,
        );
    }
    if RE2_INCOMPATIBLE.is_match(value) {
        return regex_failure(
            codes::REGEX_RE2_INCOMPATIBLE,
            "This .NET regex construct has no equivalent in Rego's regex engine.",
            format_id,
            spec,
        );
    }
    // Arr accepts variable-width .NET lookbehind, which Oniguruma's own
    // validation would refuse; `scryer.regex_match` handles any width.
    let parsed = onig::parse(value).and_then(|regex| {
        onig::check_capabilities(&regex)?;
        Ok(regex)
    });
    let regex = match parsed {
        Ok(regex) => regex,
        Err(detail) => {
            return regex_failure(
                codes::REGEX_PARSE_FAILED,
                format!("Regex could not be parsed: {detail}"),
                format_id,
                spec,
            );
        }
    };
    // Arr's custom-format regexes ignore case unless a specification carries
    // an explicit case-sensitive option, which its JSON export never does.
    if !regex.body.iter().any(contains_lookaround) {
        return Compiled::ok(vec![call(
            "regex.match",
            vec![text(format!("(?i){value}")), input.clone()],
        )]);
    }
    // fork (P124): Rego's own regexes have no lookarounds, Scryer's builtin
    // does. The pattern is printed back from the parse because .NET leaves
    // brackets and braces unescaped where the builtin wants them escaped.
    let pattern = format!("(?i){}", onig::generate(&regex.body));
    if let Err(detail) = scryer_rules::lookaround::LookaroundRegex::new(&pattern) {
        return regex_failure(
            codes::REGEX_PARSE_FAILED,
            format!("Regex could not be parsed: {detail}"),
            format_id,
            spec,
        );
    }
    Compiled::ok(vec![call(
        "scryer.regex_match",
        vec![text(pattern), input.clone()],
    )])
}

fn contains_lookaround(node: &Node) -> bool {
    matches!(node, Node::Lookaround { .. }) || node.children().iter().any(contains_lookaround)
}

fn compile_specification(spec: &Specification, format: &ImportedFormat) -> Compiled {
    let input = |field: &str| reference(&["input", "release", field]);
    let unsupported_fields = |label: &str| {
        Compiled::failed(diagnostic(
            codes::FIELDS_UNSUPPORTED,
            format!("{label} regex fields are not supported."),
            &format.id,
            Some(spec.index),
        ))
    };
    let only_value = spec.fields.iter().all(|(key, _)| key == "value");
    match spec.implementation.as_str() {
        "ReleaseTitleSpecification" => {
            if !only_value {
                return unsupported_fields("Release title");
            }
            let title = if format.source == ArrSourceApplication::Radarr {
                call_term(
                    "regex.replace",
                    vec![input("raw_title"), text("\\s*(?:[<>?*|])"), text("")],
                )
            } else {
                input("raw_title")
            };
            compile_regex(spec.field("value"), &title, &format.id, spec)
        }
        "ReleaseGroupSpecification" => {
            if !only_value {
                return unsupported_fields("Release group");
            }
            // fork (P9): a missing group does not match.
            when_string(
                input("release_group"),
                compile_regex(
                    spec.field("value"),
                    &input("release_group"),
                    &format.id,
                    spec,
                ),
            )
        }
        "EditionSpecification" => {
            if !only_value {
                return unsupported_fields("Edition");
            }
            if format.source != ArrSourceApplication::Radarr {
                return Compiled::failed(diagnostic(
                    codes::EDITION_UNMAPPED,
                    "Edition specifications are Radarr-specific.",
                    &format.id,
                    Some(spec.index),
                ));
            }
            // fork (P9): a missing edition does not match.
            when_string(
                input("edition"),
                compile_regex(spec.field("value"), &input("edition"), &format.id, spec),
            )
        }
        _ => compile_leaf(spec, format).unwrap_or_else(|| {
            Compiled::failed(diagnostic(
                codes::IMPLEMENTATION_UNSUPPORTED,
                format!("Unsupported Arr implementation {}.", spec.implementation),
                &format.id,
                Some(spec.index),
            ))
        }),
    }
}

fn helper_rule(name: String, body: Vec<Expr>) -> Rule {
    Rule {
        name,
        key: None,
        value: None,
        body,
    }
}

fn comments(lines: &[String]) -> String {
    lines
        .iter()
        .map(|line| {
            let mut out = String::from("# ");
            let mut in_break = false;
            for c in line.chars() {
                if c == '\r' || c == '\n' {
                    if !in_break {
                        out.push(' ');
                    }
                    in_break = true;
                } else {
                    out.push(c);
                    in_break = false;
                }
            }
            out
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Compiles normalized formats into Rego source.
pub(super) fn translate_formats(
    formats: &[ImportedFormat],
    scores: &HashMap<String, i32>,
) -> Translation {
    let mut diagnostics = Vec::new();
    let mut rules: Vec<Rule> = Vec::new();
    let mut annotations = vec![
        "Generated from Arr custom formats. Review disabled entries before saving.".to_string(),
    ];
    let mut outcomes = Vec::with_capacity(formats.len());
    let mut has_radarr = false;
    let mut has_sonarr = false;

    for (format_index, format) in formats.iter().enumerate() {
        has_radarr |= format.source == ArrSourceApplication::Radarr;
        has_sonarr |= format.source == ArrSourceApplication::Sonarr;
        let mut local = format.inspection_diagnostics.clone();
        if format.specifications.len() > MAX_SPECIFICATIONS {
            local.push(diagnostic(
                codes::FORMAT_TOO_LARGE,
                format!("Format exceeds the {MAX_SPECIFICATIONS}-specification import limit."),
                &format.id,
                None,
            ));
        }
        if format.specifications.is_empty() {
            local.push(diagnostic(
                codes::SPECIFICATIONS_EMPTY,
                "A format needs at least one valid condition.",
                &format.id,
                None,
            ));
        }
        let compiled: Vec<Compiled> = format
            .specifications
            .iter()
            .take(MAX_SPECIFICATIONS)
            .map(|spec| compile_specification(spec, format))
            .collect();
        for item in &compiled {
            local.extend(item.diagnostics.iter().cloned());
        }
        let score = scores.get(&format.id).copied();
        if score.is_none() {
            local.push(diagnostic(
                codes::SCORE_INVALID,
                "Choose a signed 32-bit integer score before translating this format.",
                &format.id,
                None,
            ));
        }
        let disabled = local
            .iter()
            .any(|item| item.severity == ArrDiagnosticSeverity::Error);
        let score_key = format!("{}_{}", identifier(&format.name), format_index + 1);
        if disabled {
            annotations.push(format!(
                "{}: disabled ({})",
                format.name,
                local
                    .iter()
                    .map(|item| item.message.as_str())
                    .collect::<Vec<_>>()
                    .join("; ")
            ));
            rules.push(Rule {
                name: "score_entry".to_string(),
                key: Some(text(score_key)),
                value: Some(number(f64::from(score.unwrap_or(0)))),
                body: vec![single(Term::Bool(false))],
            });
            diagnostics.extend(local.iter().cloned());
            outcomes.push(FormatOutcome {
                status: ArrFormatStatus::Disabled,
                diagnostics: local,
            });
            continue;
        }

        let mut by_implementation: Vec<(&str, Vec<usize>)> = Vec::new();
        for (position, (spec, item)) in format
            .specifications
            .iter()
            .zip(compiled.iter())
            .enumerate()
        {
            match by_implementation
                .iter_mut()
                .find(|(implementation, _)| *implementation == spec.implementation)
            {
                Some((_, positions)) => positions.push(position),
                None => by_implementation.push((&spec.implementation, vec![position])),
            }
            rules.push(helper_rule(
                specification_name(format_index, position),
                item.body.clone(),
            ));
            for alternative in &item.alternatives {
                rules.push(helper_rule(
                    specification_name(format_index, position),
                    alternative.clone(),
                ));
            }
        }
        let matches = |index: usize| {
            predicate(
                &specification_name(format_index, index),
                format.specifications[index].negate && !compiled[index].handles_negation,
            )
        };
        for (group_index, (_, positions)) in by_implementation.iter().enumerate() {
            let required: Vec<usize> = positions
                .iter()
                .copied()
                .filter(|index| format.specifications[*index].required)
                .collect();
            // Arr's DidMatch needs every required spec and at least one spec in
            // the group; any required match already satisfies the latter.
            if required.is_empty() {
                for option in positions {
                    rules.push(helper_rule(
                        group_name(format_index, group_index),
                        vec![matches(*option)],
                    ));
                }
            } else {
                rules.push(helper_rule(
                    group_name(format_index, group_index),
                    required.iter().map(|index| matches(*index)).collect(),
                ));
            }
        }
        rules.push(helper_rule(
            format_name(format_index),
            (0..by_implementation.len())
                .map(|index| predicate(&group_name(format_index, index), false))
                .collect(),
        ));
        rules.push(Rule {
            name: "score_entry".to_string(),
            key: Some(text(score_key)),
            value: Some(number(f64::from(score.unwrap_or(0)))),
            body: vec![predicate(&format_name(format_index), false)],
        });
        outcomes.push(FormatOutcome {
            status: ArrFormatStatus::Translated,
            diagnostics: Vec::new(),
        });
    }

    let rego = print_module(&rules);
    let applied_facets: &[&str] = match (has_radarr, has_sonarr) {
        (true, true) => &["movie", "series", "anime"],
        (true, false) => &["movie"],
        _ => &["series", "anime"],
    };
    Translation {
        rego_source: format!("{rego}\n\n{}\n", comments(&annotations)),
        name: if formats.len() == 1 {
            formats[0].name.clone()
        } else {
            "Imported Arr custom formats".to_string()
        },
        description: "Generated from pasted Arr custom-format JSON.".to_string(),
        applied_facets: applied_facets
            .iter()
            .map(|facet| facet.to_string())
            .collect(),
        formats: outcomes,
        diagnostics,
    }
}
