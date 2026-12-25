use std::borrow::Cow;
use std::ops::Deref;

use async_graphql::parser::types::{Field, Selection};
use async_graphql::registry::Registry;
use async_graphql::resolver_utils::resolve_container;
use async_graphql::{
    ContextSelectionSet, Name, ObjectType, OutputType, Positioned, ServerResult, Value,
    indexmap::IndexMap,
};

/// fork (P141): an object whose fields are all plain data, resolved in one pass.
///
/// async-graphql boxes a future, looks the type up and queues every field of
/// every object, as if each could wait for a database. For the stream lists of
/// a media analysis (forty thousand fields on a long series) that was a third
/// of the request. The answer and the schema are those of `T`: anything but a
/// list of plain, distinct fields goes the library's own way.
#[derive(Clone)]
pub struct Eager<T>(pub T);

impl<T> Deref for Eager<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.0
    }
}

impl<T: ObjectType> OutputType for Eager<T> {
    fn type_name() -> Cow<'static, str> {
        T::type_name()
    }

    fn create_type_info(registry: &mut Registry) -> String {
        T::create_type_info(registry)
    }

    async fn resolve(
        &self,
        ctx: &ContextSelectionSet<'_>,
        _field: &Positioned<Field>,
    ) -> ServerResult<Value> {
        let selection = &ctx.item.node.items;
        let mut values = IndexMap::with_capacity(selection.len());
        for item in selection {
            let Selection::Field(field) = &item.node else {
                return resolve_container(ctx, &self.0).await;
            };
            let key: &Name = &field.node.response_key().node;
            if !field.node.directives.is_empty()
                || field.node.name.node == "__typename"
                || values.contains_key(key)
            {
                return resolve_container(ctx, &self.0).await;
            }
            let value = self.0.resolve_field(&ctx.with_field(field)).await?;
            values.insert(key.clone(), value.unwrap_or_default());
        }
        Ok(Value::Object(values))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_graphql::{EmptyMutation, EmptySubscription, Object, Schema, SimpleObject};

    #[derive(SimpleObject, Clone)]
    struct Track {
        name: Option<String>,
        channels: i32,
    }

    #[derive(SimpleObject, Clone)]
    struct Disc {
        id: i32,
        first: Option<Track>,
        tracks: Vec<Track>,
    }

    #[derive(SimpleObject, Clone)]
    #[graphql(name = "Disc")]
    struct EagerDisc {
        id: i32,
        first: Option<Eager<Track>>,
        tracks: Vec<Eager<Track>>,
    }

    fn track(channels: i32) -> Track {
        Track {
            name: (channels > 2).then(|| "Surround".to_string()),
            channels,
        }
    }

    struct Plain;
    #[Object(name = "Query")]
    impl Plain {
        async fn disc(&self) -> Disc {
            Disc {
                id: 1,
                first: Some(track(2)),
                tracks: vec![track(6), track(2)],
            }
        }
    }

    struct Quick;
    #[Object(name = "Query")]
    impl Quick {
        async fn disc(&self) -> Eager<EagerDisc> {
            Eager(EagerDisc {
                id: 1,
                first: Some(Eager(track(2))),
                tracks: vec![Eager(track(6)), Eager(track(2))],
            })
        }
    }

    /// Nothing here waits for anything, so polling is all the runtime needed.
    fn run<F: Future>(future: F) -> F::Output {
        let mut future = std::pin::pin!(future);
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        loop {
            if let std::task::Poll::Ready(output) = future.as_mut().poll(&mut context) {
                return output;
            }
        }
    }

    #[test]
    fn the_answer_and_the_schema_are_those_of_the_plain_object() {
        let plain = Schema::build(Plain, EmptyMutation, EmptySubscription).finish();
        let quick = Schema::build(Quick, EmptyMutation, EmptySubscription).finish();
        assert_eq!(plain.sdl(), quick.sdl());

        for query in [
            "{ disc { id first { name channels } tracks { channels name } } }",
            "{ disc { tracks { sound: channels name } id number: id } }",
            // Merged, conditional, spread and introspection selections.
            "{ disc { first { name } id first { channels } } }",
            "{ disc { id @skip(if: true) tracks { name @include(if: true) } } }",
            "{ disc { __typename tracks { __typename ...T } } } fragment T on Track { name }",
            "{ disc { tracks { ... on Track { channels } } } }",
            "{ disc { nothing } }",
        ] {
            let expected = serde_json::to_string(&run(plain.execute(query)));
            let actual = serde_json::to_string(&run(quick.execute(query)));
            assert_eq!(expected.unwrap(), actual.unwrap(), "{query}");
        }
    }
}
