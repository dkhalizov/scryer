//! fork (P141): one parse per GraphQL query text.
//!
//! Admission, rate limiting and logging each read the parsed query before the
//! schema does, and every one of them parsed the text again: eight parses per
//! request, about 1 ms each for a title page's query. They now share one
//! document, and because a web client sends the same few texts all day the
//! document is also kept between requests.
//!
//! The key is the exact query text, which is the parser's only input. The
//! store is bounded by [`STORE_BUDGET`]; a text that does not parse is never
//! kept, so the schema still reports its own error for it.

use std::any::TypeId;
use std::collections::HashMap;
use std::hash::{BuildHasher, RandomState};
use std::sync::{Arc, LazyLock, Mutex};

use async_graphql::parser::{
    parse_query,
    types::{BaseType, ExecutableDocument, OperationType},
};
use async_graphql::{Request, ValidationResult, Value};

/// Ceiling on the estimated bytes of all kept documents. Every query of the
/// web client together is estimated at under 5 MiB and really takes 2 MiB.
const STORE_BUDGET: usize = 8 * 1024 * 1024;
/// Variable sets remembered per document before the memory starts over.
const VALIDATED_LIMIT: usize = 64;

static STORE: LazyLock<Mutex<Store>> = LazyLock::new(Mutex::default);
/// Keyed per process, so a client cannot aim for a colliding variable set.
static VALIDATION_HASHER: LazyLock<RandomState> = LazyLock::new(RandomState::new);

#[derive(Default)]
struct Store {
    documents: HashMap<String, Arc<QueryDocument>>,
    weight: usize,
}

impl Store {
    fn keep(&mut self, query: &str, document: &Arc<QueryDocument>) {
        let weight = estimated_bytes(query);
        if weight > STORE_BUDGET {
            return;
        }
        // ponytail: start over when full; evict one by one if a client ever
        // sends more distinct texts than fit.
        if self.weight + weight > STORE_BUDGET {
            self.documents.clear();
            self.weight = 0;
        }
        if self
            .documents
            .insert(query.to_owned(), document.clone())
            .is_none()
        {
            self.weight += weight;
        }
    }
}

/// Upper estimate of a parsed document's memory. Each node of the tree costs
/// the text at least one word or one of these signs, and no node is larger
/// than 256 bytes.
fn estimated_bytes(query: &str) -> usize {
    let words = query
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .filter(|word| !word.is_empty())
        .count();
    let signs = query
        .bytes()
        .filter(|byte| b"{}[]()$@.:\"".contains(byte))
        .count();
    query.len() + 256 * (words + signs)
}

/// A parsed query text, shared by everything that reads the request.
pub struct QueryDocument {
    document: ExecutableDocument,
    /// Variable sets this document already passed the schema's validation
    /// with. A process serves one schema, so its rules are not in the key.
    validated: Mutex<HashMap<u64, ValidationResult>>,
}

impl QueryDocument {
    /// The document of `request`, or `None` when its text does not parse.
    pub fn of(request: &Request) -> Option<Arc<Self>> {
        if let Some(attached) = Self::attached(request) {
            return Some(attached.clone());
        }
        if let Some(kept) = lock(&STORE).documents.get(&request.query) {
            return Some(kept.clone());
        }
        let document = Arc::new(Self {
            document: parse_query(&request.query).ok()?,
            validated: Mutex::default(),
        });
        lock(&STORE).keep(&request.query, &document);
        Some(document)
    }

    /// Hands the parsed document to the request, for the readers here and for
    /// the schema. The query text must not change afterwards.
    pub fn attach(mut request: Request) -> Request {
        let Some(document) = Self::of(&request) else {
            return request;
        };
        request.set_parsed_query(document.document.clone());
        request.data(document)
    }

    fn attached(request: &Request) -> Option<&Arc<Self>> {
        request.data.get(&TypeId::of::<Arc<Self>>())?.downcast_ref()
    }

    pub fn document(&self) -> &ExecutableDocument {
        &self.document
    }
}

/// One request's place in its document's list of passed validations.
pub(crate) struct ValidationKey {
    document: Arc<QueryDocument>,
    key: u64,
}

impl ValidationKey {
    /// `None` when the request was not given a shared document, or when it is
    /// not a query: a write is always validated in full.
    pub(crate) fn of(request: &Request) -> Option<Self> {
        let document = QueryDocument::attached(request)?.clone();
        // The web client sends one operation per text.
        let mut operations = document.document.operations.iter();
        let (Some((_, operation)), None) = (operations.next(), operations.next()) else {
            return None;
        };
        if operation.node.ty != OperationType::Query {
            return None;
        }
        // Validation accepts every string as an `ID`, so which title a page
        // asks for does not change the outcome. All other values are part of
        // the key as they are.
        let id_variable = |name: &str| {
            operation
                .node
                .variable_definitions
                .iter()
                .any(|definition| {
                    definition.node.name.node == name
                        && matches!(&definition.node.var_type.node.base,
                            BaseType::Named(ty) if ty == "ID")
                })
        };
        let variables = request
            .variables
            .iter()
            .map(|(name, value)| match value {
                Value::String(_) if id_variable(name) => (name.as_str(), None),
                value => (name.as_str(), Some(value.to_string())),
            })
            .collect::<Vec<_>>();
        let key = VALIDATION_HASHER.hash_one((&request.operation_name, variables));
        Some(Self { document, key })
    }

    pub(crate) fn passed(&self) -> Option<ValidationResult> {
        lock(&self.document.validated).get(&self.key).copied()
    }

    pub(crate) fn remember(&self, result: ValidationResult) {
        let mut validated = lock(&self.document.validated);
        if validated.len() >= VALIDATED_LIMIT {
            validated.clear();
        }
        validated.insert(self.key, result);
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .expect("query document lock must not be poisoned")
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_graphql::Variables;

    fn key(query: &str, variables: serde_json::Value) -> Option<u64> {
        let request = Request::new(query).variables(Variables::from_json(variables));
        ValidationKey::of(&QueryDocument::attach(request)).map(|key| key.key)
    }

    #[test]
    fn one_text_is_parsed_once_and_another_text_is_not_mistaken_for_it() {
        let first = QueryDocument::of(&Request::new("{ shared }")).expect("parses");
        let again = QueryDocument::of(&Request::new("{ shared }")).expect("parses");
        let other = QueryDocument::of(&Request::new("{ shared  }")).expect("parses");
        assert!(Arc::ptr_eq(&first, &again));
        assert!(!Arc::ptr_eq(&first, &other));

        let attached = QueryDocument::attach(Request::new("{ shared }"));
        let read = QueryDocument::of(&attached).expect("attached");
        assert!(Arc::ptr_eq(&first, &read));
    }

    #[test]
    fn a_text_that_does_not_parse_is_left_to_the_schema() {
        let request = QueryDocument::attach(Request::new("{ broken"));
        assert!(QueryDocument::of(&request).is_none());
        assert!(QueryDocument::attached(&request).is_none());
        assert!(!lock(&STORE).documents.contains_key("{ broken"));
    }

    #[test]
    fn the_store_stays_within_its_budget() {
        let mut store = Store::default();
        let document = QueryDocument::of(&Request::new("{ a }")).expect("parses");
        let mut largest = 0;
        for index in 0..200 {
            store.keep(&format!("{index} {}", "a ".repeat(1_000)), &document);
            largest = largest.max(store.documents.len());
            assert!(store.weight <= STORE_BUDGET);
        }
        assert!((2..200).contains(&largest), "kept {largest}");

        store.keep(&"a ".repeat(STORE_BUDGET / 256), &document);
        assert!(store.documents.keys().all(|text| text.len() < 10_000));
    }

    #[test]
    fn a_passed_validation_is_only_reused_for_the_same_kind_of_variables() {
        let query = "query Q($id: ID!, $limit: Int) { item(id: $id, limit: $limit) }";
        let base = key(query, serde_json::json!({ "id": "one", "limit": 1 }));
        assert!(base.is_some());
        // Every string is a valid ID, so another item reuses the outcome.
        assert_eq!(
            base,
            key(query, serde_json::json!({ "id": "two", "limit": 1 }))
        );
        for changed in [
            serde_json::json!({ "id": "one", "limit": 2 }),
            serde_json::json!({ "id": "one", "limit": "1" }),
            serde_json::json!({ "id": null, "limit": 1 }),
            serde_json::json!({ "id": ["one"], "limit": 1 }),
            serde_json::json!({ "limit": 1 }),
            serde_json::json!({ "id": "one", "limit": 1, "extra": 1 }),
        ] {
            assert_ne!(base, key(query, changed.clone()), "{changed}");
        }
        assert_eq!(None, key("mutation { write }", serde_json::json!({})));
    }
}
