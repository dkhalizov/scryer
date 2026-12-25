//! fork (P141): work one policy would repeat for every release it scores.
//!
//! Two things, both decided from the policy's syntax tree when the engine is
//! built. A large literal table is evaluated once per engine and handed out by
//! a host function ([`lift_tables`]). And a policy whose input reads are all
//! known ([`input_reads`]) keeps its last answers under exactly those parts of
//! the input ([`Results`]): the releases of one search share their audio
//! format, codec, group and profile far more often than their name.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, PoisonError};

use regorus::unstable::{AssignOp, Expr, Literal, Module, Query, Rule, RuleAssign, RuleHead};
use regorus::{Engine, Value};

use crate::runtime::{self, RuntimeLimits};
use crate::validation::{
    StaticReference, object_get_reference, static_reference, visit_expr_nodes,
    visit_rule_expr_nodes,
};

/// The host function a lifted table is read through. Validation does not know
/// it, so no stored policy can call it.
const TABLE_FUNCTION: &str = "scryer.internal_table";
/// A smaller literal costs about as much as the call that would replace it.
const MIN_TABLE_BYTES: usize = 1024;
/// The host function a lifted chain of `replace` calls runs in.
const REPLACE_FUNCTION: &str = "scryer.internal_replace";
const MIN_REPLACE_CALLS: usize = 3;

/// Replace the large literal tables of `source` by calls that hand out their
/// value, and append those values to `tables`. A function that only chains
/// `replace` calls becomes one call that finds its pairs there: the bundled
/// pack folds case that way, 26 interpreted calls per string. `None` leaves the
/// policy as it is, which is also the answer to anything unusual about it.
pub(super) fn lift_tables(
    path: &str,
    source: &str,
    limits: &RuntimeLimits,
    tables: &mut Vec<Value>,
) -> Option<String> {
    if source.len() < MIN_TABLE_BYTES {
        return None;
    }
    let mut engine = runtime::configured_engine(limits);
    engine
        .add_policy(path.to_string(), source.to_string())
        .ok()?;
    let module = engine.get_modules().first()?.clone();
    let package = module.package.refr.span().text().to_string();

    let mut lifted = String::with_capacity(source.len());
    let mut copied = 0;
    let mut values = Vec::new();
    let replace_is_builtin = !replace_is_redefined(&module, source);
    for rule in &module.policy {
        if let Some(chain) = replace_chain(rule).filter(|_| replace_is_builtin) {
            let text = source.get(chain.start..chain.end)?;
            if chain.start < copied || !text.ends_with(')') {
                continue;
            }
            lifted.push_str(&source[copied..chain.start]);
            lifted.push_str(&format!(
                "{} := {REPLACE_FUNCTION}({}, {})",
                chain.result,
                tables.len() + values.len(),
                chain.first
            ));
            lifted.extend(text.matches('\n'));
            values.push(Value::from(chain.pairs));
            copied = chain.end;
            continue;
        }
        let Some((name, assign)) = literal_table(rule) else {
            continue;
        };
        let defined_once = module
            .policy
            .iter()
            .filter(|other| rule_name(other) == Some(name))
            .count()
            == 1;
        // `:= {…}`; an object's own span starts inside its brace.
        let span = &assign.span;
        let (start, end) = (span.start as usize, span.end as usize);
        let text = source.get(start..end)?;
        if !defined_once
            || text.len() < MIN_TABLE_BYTES
            || start < copied
            || !text.starts_with(":=")
            || !text.ends_with(['}', ']'])
        {
            continue;
        }
        values.push(engine.eval_rule(format!("data.{package}.{name}")).ok()?);
        lifted.push_str(&source[copied..start]);
        lifted.push_str(&format!(
            ":= {TABLE_FUNCTION}({})",
            tables.len() + values.len() - 1
        ));
        // A diagnostic quotes line numbers, so every line keeps its own.
        lifted.extend(text.matches('\n'));
        copied = end;
    }
    if values.is_empty() {
        return None;
    }
    lifted.push_str(&source[copied..]);
    tables.append(&mut values);
    Some(lifted)
}

/// The lines of `lifted` that call the host, each before what `source` has
/// there, so that a diagnostic can quote the author.
pub(super) fn rewritten_lines(lifted: &str, source: &str) -> Vec<(String, String)> {
    lifted
        .lines()
        .zip(source.lines())
        .filter(|(lifted, source)| lifted != source && lifted.contains("scryer.internal_"))
        .map(|(lifted, source)| (lifted.to_string(), source.to_string()))
        .collect()
}

/// Register the functions the lifted policies read their tables through.
pub(super) fn register_tables(engine: &mut Engine, tables: Vec<Value>) {
    let tables = Arc::new(tables);
    let pairs = Arc::clone(&tables);
    engine
        .add_extension(
            REPLACE_FUNCTION.to_string(),
            2,
            Box::new(move |params: Vec<Value>| {
                // A stored policy that names this function itself may pass
                // any number: an unknown list has no answer, never a panic.
                let index = params.first().and_then(|value| value.as_u64().ok());
                let list = index.and_then(|index| pairs.get(usize::try_from(index).ok()?));
                let Some(list) = list else {
                    return Ok(Value::Undefined);
                };
                let mut pairs = list.as_array()?.iter();
                let mut text = params[1].as_string()?.to_string();
                while let (Some(old), Some(new)) = (pairs.next(), pairs.next()) {
                    let (old, new) = (old.as_string()?, new.as_string()?);
                    if text.contains(old.as_ref()) {
                        text = text.replace(old.as_ref(), new);
                    }
                }
                Ok(Value::from(text))
            }),
        )
        .expect("failed to register the replace function");
    engine
        .add_extension(
            TABLE_FUNCTION.to_string(),
            1,
            Box::new(move |params: Vec<Value>| {
                let index = params.first().and_then(|value| value.as_u64().ok());
                Ok(index
                    .and_then(|index| tables.get(usize::try_from(index).ok()?))
                    .cloned()
                    .unwrap_or(Value::Undefined))
            }),
        )
        .expect("failed to register the table function");
}

/// `name := <literal>` without a body.
fn literal_table(rule: &Rule) -> Option<(&str, &RuleAssign)> {
    let Rule::Spec {
        head:
            RuleHead::Compr {
                refr,
                assign: Some(assign),
                ..
            },
        bodies,
        ..
    } = rule
    else {
        return None;
    };
    let Expr::Var { span, .. } = refr.as_ref() else {
        return None;
    };
    (bodies.is_empty()
        && matches!(assign.op, AssignOp::ColEq)
        && matches!(
            assign.value.as_ref(),
            Expr::Object { .. } | Expr::Array { .. }
        )
        && is_literal(&assign.value))
    .then(|| (span.text(), assign))
}

struct ReplaceChain<'a> {
    /// Where the calls after the first one are. The first one stays: it
    /// reports an argument that is no text.
    start: usize,
    end: usize,
    first: &'a str,
    result: &'a str,
    /// The text to replace and its replacement, in turn.
    pairs: Vec<Value>,
}

/// `f(x) := z if { a := replace(x, "…", "…"); …; z := replace(y, "…", "…") }`.
fn replace_chain(rule: &Rule) -> Option<ReplaceChain<'_>> {
    let Rule::Spec {
        head: RuleHead::Func { args, assign, .. },
        bodies,
        ..
    } = rule
    else {
        return None;
    };
    let ([argument], [body]) = (args.as_slice(), bodies.as_slice()) else {
        return None;
    };
    let argument = variable(argument)?;
    let result = variable(&assign.as_ref()?.value)?;

    let mut last = argument;
    let mut first = None;
    let mut pairs = Vec::new();
    let mut range = None;
    for statement in &body.query.stmts {
        let Literal::Expr { expr, .. } = &statement.literal else {
            return None;
        };
        let Expr::AssignExpr {
            op: AssignOp::ColEq,
            lhs,
            rhs,
            ..
        } = expr.as_ref()
        else {
            return None;
        };
        let Expr::Call {
            span, fcn, params, ..
        } = rhs.as_ref()
        else {
            return None;
        };
        let [text, old, new] = params.as_slice() else {
            return None;
        };
        let (Expr::String { value: old, .. }, Expr::String { value: new, .. }) =
            (old.as_ref(), new.as_ref())
        else {
            return None;
        };
        if !statement.with_mods.is_empty()
            || variable(fcn) != Some("replace")
            || variable(text) != Some(last)
        {
            return None;
        }
        last = variable(lhs)?;
        if first.is_none() {
            first = Some(last);
            continue;
        }
        pairs.extend([old.clone(), new.clone()]);
        let start = range.map_or(lhs.span().start as usize, |(start, _)| start);
        range = Some((start, span.end as usize));
    }
    let (start, end) = range?;
    (last == result && pairs.len() >= 2 * MIN_REPLACE_CALLS).then_some(ReplaceChain {
        start,
        end,
        first: first?,
        result,
        pairs,
    })
}

fn variable(expr: &Expr) -> Option<&str> {
    match expr {
        Expr::Var { span, .. } => Some(span.text()),
        _ => None,
    }
}

/// Whether `replace` may be something else than the builtin in this module.
fn replace_is_redefined(module: &Module, source: &str) -> bool {
    let words = source.split_whitespace().collect::<Vec<_>>();
    !imports_only_keywords(module)
        || module
            .policy
            .iter()
            .any(|rule| rule_name(rule) == Some("replace"))
        || words
            .windows(2)
            .any(|words| words[0] == "with" && words[1].starts_with("replace"))
}

/// Whether the module imports nothing but the language's own keywords.
fn imports_only_keywords(module: &Module) -> bool {
    module.imports.iter().all(|import| {
        static_reference(&import.refr).is_some_and(|reference| {
            reference.starts_with(&["rego"]) || reference.starts_with(&["future"])
        })
    })
}

fn is_literal(expr: &Expr) -> bool {
    match expr {
        Expr::String { .. } | Expr::Number { .. } | Expr::Bool { .. } | Expr::Null { .. } => true,
        Expr::Array { items, .. } => items.iter().all(|item| is_literal(item)),
        Expr::Object { fields, .. } => fields
            .iter()
            .all(|(_, key, value)| is_literal(key) && is_literal(value)),
        _ => false,
    }
}

/// The name a rule defines, or defines a part of.
fn rule_name(rule: &Rule) -> Option<&str> {
    let mut refr = match rule {
        Rule::Spec { head, .. } => match head {
            RuleHead::Compr { refr, .. }
            | RuleHead::Set { refr, .. }
            | RuleHead::Func { refr, .. } => refr,
        },
        Rule::Default { refr, .. } => refr,
    };
    loop {
        match refr.as_ref() {
            Expr::Var { span, .. } => return Some(span.text()),
            Expr::RefDot { refr: inner, .. } | Expr::RefBrack { refr: inner, .. } => refr = inner,
            _ => return None,
        }
    }
}

/// Every part of the input `module` can read, or `None` when its answer may
/// depend on anything else: another policy, an import, the clock.
///
/// A read whose field is only known at run time counts as a read of everything
/// around it, unless the field is a parameter that every caller fills with a
/// literal.
pub(super) fn input_reads(module: &Module) -> Option<Vec<Vec<String>>> {
    if !imports_only_keywords(module) {
        return None;
    }

    let mut reads = BTreeSet::new();
    let mut elsewhere = false;
    for rule in &module.policy {
        visit_every_expr(rule, &mut |expr| {
            let Some(reference) =
                static_reference(expr).or_else(|| object_get_reference(expr, &HashMap::new()))
            else {
                return;
            };
            elsewhere |=
                reference.starts_with(&["data"]) || reference.starts_with(&["time", "now_ns"]);
            if !reference.starts_with(&["input"]) {
                return;
            }
            let path = known_fields(&reference);
            let fields = (path.len() + 2 == reference.len())
                .then(|| last_field(expr))
                .flatten()
                .and_then(|field| literal_arguments(module, rule, field));
            match fields {
                Some(fields) => reads.extend(fields.into_iter().map(|field| {
                    let mut path = path.clone();
                    path.push(field);
                    path
                })),
                None => {
                    reads.insert(path);
                }
            }
        });
    }
    if elsewhere {
        return None;
    }
    // A read of the whole covers the reads of its parts.
    let covered = |path: &Vec<String>| (0..path.len()).any(|end| reads.contains(&path[..end]));
    Some(
        reads
            .iter()
            .filter(|path| !covered(path))
            .cloned()
            .collect(),
    )
}

/// [`visit_rule_expr_nodes`], and the keys inside a base it reports as one
/// reference: `object.get(object.get(weights, input.a, 0), input.b, 0)` also
/// reads `input.a`, and `weights[input.a][input.b]` does too.
fn visit_every_expr(rule: &Rule, sink: &mut dyn FnMut(&Expr)) {
    fn visit(expr: &Expr, sink: &mut dyn FnMut(&Expr)) {
        sink(expr);
        match expr {
            Expr::RefDot { refr, .. } | Expr::RefBrack { refr, .. }
                if static_reference(refr).is_some() =>
            {
                visit_keys(refr, sink);
            }
            Expr::Call { params, .. } if object_get_reference(expr, &HashMap::new()).is_some() => {
                visit_keys(&params[0], sink);
            }
            _ => {}
        }
    }
    fn visit_keys(base: &Expr, sink: &mut dyn FnMut(&Expr)) {
        let (inner, keys) = match base {
            Expr::RefDot { refr, .. } => (refr, &[][..]),
            Expr::RefBrack { refr, index, .. } => (refr, std::slice::from_ref(index)),
            Expr::Call { params, .. } if !params.is_empty() => (&params[0], &params[1..]),
            _ => return,
        };
        for key in keys {
            visit_expr_nodes(key, &mut |expr| visit(expr, sink));
        }
        visit_keys(inner, sink);
    }
    visit_rule_expr_nodes(rule, |expr| visit(expr, sink));
}

/// The fields after `input`, up to the first one only known at run time.
fn known_fields(reference: &StaticReference) -> Vec<String> {
    (1..reference.len())
        .map_while(|index| reference.field(index).map(str::to_string))
        .collect()
}

/// The expression naming the last field of `base[field]` or
/// `object.get(base, field, _)`.
fn last_field(expr: &Expr) -> Option<&Expr> {
    match expr {
        Expr::RefBrack { index, .. } => Some(index),
        Expr::Call { params, .. } => params.get(1).map(|param| param.as_ref()),
        _ => None,
    }
}

/// The strings `field` can hold when it is a parameter of the function `rule`
/// defines and every call in the module passes a literal for it.
fn literal_arguments(module: &Module, rule: &Rule, field: &Expr) -> Option<BTreeSet<String>> {
    let Expr::Var { span, .. } = field else {
        return None;
    };
    let parameter = span.text();
    let is_parameter =
        |expr: &Expr| matches!(expr, Expr::Var { span, .. } if span.text() == parameter);
    let Rule::Spec {
        head: RuleHead::Func { refr, args, .. },
        bodies,
        ..
    } = rule
    else {
        return None;
    };
    let Expr::Var { span: function, .. } = refr.as_ref() else {
        return None;
    };
    let position = args.iter().position(|arg| is_parameter(arg))?;

    // The name must mean the parameter everywhere in the body.
    let mut rebound = bodies.iter().any(|body| declares_names(&body.query));
    visit_every_expr(rule, &mut |expr| match expr {
        Expr::ArrayCompr { query, .. }
        | Expr::SetCompr { query, .. }
        | Expr::ObjectCompr { query, .. } => rebound |= declares_names(query),
        Expr::AssignExpr { lhs, .. } => {
            visit_expr_nodes(lhs, &mut |expr| rebound |= is_parameter(expr));
        }
        _ => {}
    });
    if rebound {
        return None;
    }

    let mut arguments = Some(BTreeSet::new());
    for caller in &module.policy {
        visit_every_expr(caller, &mut |expr| {
            let Expr::Call { fcn, params, .. } = expr else {
                return;
            };
            if !matches!(fcn.as_ref(), Expr::Var { span, .. } if span.text() == function.text()) {
                return;
            }
            match params.get(position).map(|param| param.as_ref()) {
                Some(Expr::String { value, .. }) if value.as_string().is_ok() => {
                    if let (Some(arguments), Ok(value)) = (&mut arguments, value.as_string()) {
                        arguments.insert(value.to_string());
                    }
                }
                _ => arguments = None,
            }
        });
    }
    arguments
}

fn declares_names(query: &Query) -> bool {
    query.stmts.iter().any(|statement| {
        matches!(
            statement.literal,
            Literal::SomeVars { .. } | Literal::SomeIn { .. } | Literal::Every { .. }
        )
    })
}

/// Answers one policy keeps; at the bound they are all dropped.
const MAX_RESULTS: usize = 512;

/// The last answers of one policy, by a digest of the parts of the input it
/// reads: a rule that names `input.file` reads the analysis of a whole disc.
/// It belongs to the engine that holds the policy, so it goes with it.
pub(super) struct Results {
    reads: Vec<Vec<String>>,
    answers: Mutex<HashMap<blake3::Hash, Value>>,
}

impl Results {
    pub(super) fn new(reads: Vec<Vec<String>>) -> Self {
        Self {
            reads,
            answers: Mutex::default(),
        }
    }

    /// Everything the policy can learn from `document`: per read, how far the
    /// path leads and what is there.
    pub(super) fn key(&self, document: &serde_json::Value) -> blake3::Hash {
        let mut key = Vec::new();
        for path in &self.reads {
            let mut value = Some(document);
            let mut depth = 0u8;
            for field in path {
                let Some(serde_json::Value::Object(object)) = value else {
                    break;
                };
                value = object.get(field);
                depth = depth.saturating_add(1);
            }
            key.push(depth);
            match value {
                Some(value) => {
                    serde_json::to_writer(&mut key, value).expect("JSON writes to memory");
                }
                None => key.push(b'-'),
            }
            key.push(b'\n');
        }
        blake3::hash(&key)
    }

    pub(super) fn get(&self, key: &blake3::Hash) -> Option<Value> {
        self.lock().get(key).cloned()
    }

    pub(super) fn insert(&self, key: blake3::Hash, answer: Value) {
        let mut answers = self.lock();
        if answers.len() >= MAX_RESULTS {
            answers.clear();
        }
        answers.insert(key, answer);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<blake3::Hash, Value>> {
        self.answers.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use serde_json::{Value as Json, json};

    use super::*;
    use crate::{PolicyOrigin, UserPolicy, UserRulesEngine, rewrite_package_declaration};

    fn policy(id: &str, source: &str) -> UserPolicy {
        UserPolicy {
            id: id.to_string(),
            name: id.to_string(),
            rego_source: rewrite_package_declaration(source, id),
            origin: PolicyOrigin::User,
            applied_facets: vec![],
        }
    }

    fn reads(source: &str) -> Option<Vec<String>> {
        let engine = UserRulesEngine::build(&[policy("probe", source)]).unwrap();
        engine.results[0]
            .as_ref()
            .map(|results| results.reads.iter().map(|path| path.join(".")).collect())
    }

    fn answer(engine: &mut Engine, id: &str, input: &Json) -> Value {
        engine.set_input(input.clone().into());
        engine
            .eval_rule(crate::score_entry_wrapper_rule_path(id))
            .unwrap()
    }

    #[test]
    fn a_policy_reads_what_its_source_names() {
        let reads = |body: &str| reads(&format!("score_entry[\"x\"] := 1 if {{ {body} }}"));
        assert_eq!(
            reads("input.release.quality == \"1080P\"; input.release.is_remux"),
            Some(vec!["release.is_remux".into(), "release.quality".into()])
        );
        assert_eq!(
            reads("object.get(object.get(input.profile, \"o\", {\"x\": 1}), \"x\", 0) == 1"),
            Some(vec!["profile.o.x".into()])
        );
        assert_eq!(
            reads("some i; input.release.audio_codecs[i] == \"DTS\"; input.release.quality"),
            Some(vec![
                "release.audio_codecs".into(),
                "release.quality".into()
            ])
        );
        // An alias or a field only known at run time reads the whole around it.
        assert_eq!(
            reads("r := input.release; r.quality; input.release.year > 1"),
            Some(vec!["release".into()])
        );
        assert_eq!(
            reads("some k in [\"quality\"]; object.get(input.release, k, 1) == 1"),
            Some(vec!["release".into()])
        );
        assert_eq!(reads("count(input) > 0"), Some(vec![String::new()]));
        // A key inside the base of another read is a read too.
        assert_eq!(
            reads("w := {}; object.get(object.get(w, input.profile.id, {}), \"x\", 0) == 1"),
            Some(vec!["profile.id".into()])
        );
        assert_eq!(
            reads("w := {}; w[input.profile.id][input.release.year].x"),
            Some(vec!["profile.id".into(), "release.year".into()])
        );
        // Anything outside the input is not in the key.
        assert_eq!(reads("time.now_ns() > 0"), None);
        assert_eq!(reads("w := {}; w[time.now_ns()][1]"), None);
        assert_eq!(reads("not data.scryer.rules.user.other"), None);
    }

    #[test]
    fn a_field_passed_by_name_is_known_when_every_caller_writes_it() {
        let source = |body: &str, call: &str| {
            format!(
                "field(name) := value if {{ {body} }}\n\
                 score_entry[\"x\"] := 1 if {{ field(\"source\") == \"WEB-DL\" }}\n\
                 score_entry[\"y\"] := 1 if {{ {call} }}\n"
            )
        };
        let plain = "value := object.get(input.release, name, \"\")";
        assert_eq!(
            reads(&source(plain, "field(\"quality\") == \"1080P\"")),
            Some(vec!["release.quality".into(), "release.source".into()])
        );
        let whole = Some(vec!["release".to_string()]);
        assert_eq!(
            reads(&source(plain, "field(input.release.source) == \"\"")),
            whole
        );
        assert_eq!(
            reads(&source(
                "values := [v | some name in [\"year\"]; v := input.release[name]]; value := values[0]",
                "field(\"quality\") == \"1080P\""
            )),
            whole
        );
    }

    /// Change everything in `value` that no read reaches.
    fn change_unread(value: &mut Json, path: &mut Vec<String>, reads: &[Vec<String>], round: u8) {
        if reads.iter().any(|read| read == path) {
            return;
        }
        let leads_to_a_read = reads.iter().any(|read| read.starts_with(path));
        match value {
            Json::Object(object) if leads_to_a_read || round == 0 => {
                for (key, value) in object.iter_mut() {
                    path.push(key.clone());
                    change_unread(value, path, reads, round);
                    path.pop();
                }
            }
            _ if leads_to_a_read => {}
            Json::Bool(flag) => *flag = !*flag,
            Json::String(text) => {
                *text = if text == "BluRay" { "WEB-DL" } else { "BluRay" }.to_string();
            }
            Json::Array(items) => items.push(json!("DTS")),
            Json::Number(_) => *value = json!(7),
            Json::Null | Json::Object(_) => *value = json!("LUMEN"),
        }
    }

    /// The bundled pack is what runs on every release: the same key has to
    /// mean the same answer whatever else about the release is different, and
    /// a lifted table has to answer like the literal it replaced.
    #[test]
    fn the_same_key_is_the_same_answer_for_the_bundled_pack() {
        let pack: Json = serde_json::from_str(include_str!(
            "../../../scryer-application/src/rules/builtin_trash.json"
        ))
        .unwrap();
        let policies = pack["rules"]
            .as_array()
            .unwrap()
            .iter()
            .map(|rule| {
                let id = rule["id"].as_str().unwrap().replace('-', "_");
                policy(&id, rule["regoSource"].as_str().unwrap())
            })
            .collect::<Vec<_>>();
        let engine = UserRulesEngine::build(&policies).unwrap();
        let mut lifted = (*engine.template).clone();
        let mut answers = 0;
        for (index, policy) in policies.iter().enumerate() {
            let results = engine.results[index].as_ref().expect("the pack is pure");
            let mut plain = runtime::configured_engine(&RuntimeLimits::release_defaults());
            for (path, source) in [
                ("policy", policy.rego_source.clone()),
                ("wrapper", crate::score_entry_wrapper_source(&policy.id)),
            ] {
                plain.add_policy(path.to_string(), source).unwrap();
            }
            for (category, group, source) in [
                ("movie", "Unknown", "WEB-DL"),
                ("series", "PLAYWEB", "BluRay"),
                ("anime", "9VOLT", "WEB-DL"),
            ] {
                let mut input = crate::trash_pack_validation::fixture("balanced", category);
                input["release"]["release_group"] = json!(group);
                input["release"]["source"] = json!(source);
                let key = results.key(&input);
                let expected = answer(&mut plain, &policy.id, &input);
                assert_eq!(answer(&mut lifted, &policy.id, &input), expected);
                answers += usize::from(
                    expected
                        .as_object()
                        .is_ok_and(|entries| !entries.is_empty()),
                );
                for round in 0..2 {
                    let mut other = input.clone();
                    change_unread(&mut other, &mut Vec::new(), &results.reads, round);
                    assert_ne!(other, input, "{}", policy.id);
                    assert_eq!(results.key(&other), key, "{}", policy.id);
                    assert_eq!(
                        answer(&mut lifted, &policy.id, &other),
                        expected,
                        "{} {category} {round}",
                        policy.id
                    );
                }
            }
        }
        assert!(answers > 10, "the inputs have to make the rules speak");
    }

    #[test]
    fn a_changed_fact_is_scored_anew_and_the_store_is_bounded() {
        let source = "score_entry[\"x\"] := object.get(input.context, \"existing_score\", 5)";
        let engine = UserRulesEngine::build(&[policy("probe", source)]).unwrap();
        let results = engine.results[0].as_ref().unwrap();
        let keys = [
            json!({"context": {"existing_score": 5}}),
            json!({"context": {"existing_score": null}}),
            json!({"context": {}}),
            json!({"context": null}),
            json!({}),
        ]
        .map(|input| results.key(&input));
        assert_eq!(keys.iter().collect::<HashSet<_>>().len(), keys.len());

        for number in 0..=MAX_RESULTS {
            results.insert(blake3::hash(number.to_string().as_bytes()), Value::Null);
        }
        assert_eq!(results.lock().len(), 1);
    }

    #[test]
    fn a_lifted_replace_chain_answers_like_the_calls_it_was() {
        let source = "package p.q\nimport rego.v1\n\
             fold(value) := result if {\n\
             a := replace(value, \"A\", \"b\")\n\
             b := replace(a, \"b\", \"C\"); c := replace(b, \"\\n\", \"\")\n\
             result := replace(c, \"xy\", \"y\")\n}\n\
             x := fold(input.x)\n";
        let limits = RuntimeLimits::release_defaults();
        let mut tables = vec![Value::Null];
        let lifted = lift_tables("p", &padded(source), &limits, &mut tables).unwrap();
        assert!(lifted.contains("\"A\", \"b\")\nresult := scryer.internal_replace(1, a)\n\n}\n"));
        let [mut plain, mut quick] = [padded(source), lifted].map(|source| {
            let mut engine = runtime::configured_engine(&limits);
            engine.add_policy("p".to_string(), source).unwrap();
            register_tables(&mut engine, tables.clone());
            engine
        });
        for x in [
            json!("ABba\nxxyy"),
            json!(""),
            json!("Å"),
            json!(1),
            json!(null),
        ] {
            let [plain, quick] = [&mut plain, &mut quick].map(|engine| {
                engine.set_input(json!({ "x": x.clone() }).into());
                engine
                    .eval_rule("data.p.q.x".to_string())
                    .map_err(|error| error.to_string())
            });
            assert_eq!(plain, quick, "{x}");
            assert_eq!(plain.is_ok(), x.is_string(), "{x}");
        }

        // Not one chain from the argument to the result, or not the builtin.
        for (from, to) in [
            ("replace(b,", "replace(a,"),
            ("result := replace(c", "result := replace(b"),
            ("replace(a, \"b\"", "replace(a, value"),
            ("replace(b, ", "trim(b, "),
            (
                ":= fold(input.x)",
                ":= fold(input.x) with replace as concat",
            ),
            (
                "import rego.v1",
                "import rego.v1\nimport data.other as replace",
            ),
            ("x := ", "replace(a, b, c) := a\nx := "),
        ] {
            let source = source.replace(from, to);
            assert_eq!(
                lift_tables("p", &padded(&source), &limits, &mut Vec::new()),
                None,
                "{source}"
            );
        }
    }

    /// Release builds abort on a panic, so a stored policy that names an
    /// internal function itself must not reach one with a number it made up.
    #[test]
    fn a_made_up_list_number_has_no_answer() {
        let limits = RuntimeLimits::release_defaults();
        for number in ["7", "18446744073709551616", "-1", "\"0\"", "null", "0"] {
            for call in [
                format!("internal_replace({number}, \"text\")"),
                format!("internal_table({number})"),
            ] {
                let mut engine = runtime::configured_engine(&limits);
                let source = format!("package p.q\nimport rego.v1\nx := scryer.{call}\n");
                engine.add_policy("p".to_string(), source).unwrap();
                register_tables(&mut engine, vec![Value::Undefined]);
                let answer = engine.eval_rule("data.p.q.x".to_string());
                assert!(!matches!(answer, Ok(value) if value != Value::Undefined));
            }
        }
    }

    /// Long enough to be looked at.
    fn padded(source: &str) -> String {
        format!("{source}# {}\n", "-".repeat(1000))
    }

    #[test]
    fn a_lifted_table_keeps_every_line_where_it_was() {
        let rows = (0..200)
            .map(|row| format!("  \"K{row}\": [{row}, null, 1.5]"))
            .collect::<Vec<_>>()
            .join(",\n");
        let source = format!(
            "package p.q\nimport rego.v1\nrows := {{\n{rows}\n}}\nx := rows[\"K7\"][0]\nsmall := {{\"a\": 1}}\n"
        );
        let limits = RuntimeLimits::release_defaults();
        let mut tables = vec![Value::Null];
        let lifted = lift_tables("p", &source, &limits, &mut tables).unwrap();
        assert_eq!(tables.len(), 2);
        assert!(lifted.contains("rows := scryer.internal_table(1)\n"));
        assert_eq!(
            lifted.lines().position(|line| line.starts_with("x :=")),
            source.lines().position(|line| line.starts_with("x :="))
        );
        let mut engine = runtime::configured_engine(&limits);
        engine.add_policy("p".to_string(), lifted).unwrap();
        register_tables(&mut engine, tables);
        assert_eq!(
            engine.eval_rule("data.p.q.x".to_string()).unwrap(),
            Value::from(7u64)
        );

        // Built from the input, or in two parts: not a table.
        for source in [
            source.replace("[0, null", "[input.a, null"),
            format!("{source}\nrows := {{\"other\": 1}} if {{ input.a }}\n"),
        ] {
            assert_eq!(lift_tables("p", &source, &limits, &mut Vec::new()), None);
        }
    }
}
