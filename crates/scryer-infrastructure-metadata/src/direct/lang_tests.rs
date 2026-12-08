use scryer_domain::TaggedAlias;

use super::{iso639_2, merge_tagged_aliases, tmdb_language};

fn alias(name: &str, language: &str) -> TaggedAlias {
    TaggedAlias {
        name: name.to_string(),
        language: language.to_string(),
        country: None,
    }
}

#[test]
fn tmdb_language_table() {
    assert_eq!(tmdb_language("eng"), "en-US");
    assert_eq!(tmdb_language("rus"), "ru-RU");
    assert_eq!(tmdb_language("por"), "pt-PT");
    assert_eq!(tmdb_language("xxx"), "en-US");
}

#[test]
fn iso639_2_maps_two_letter_codes() {
    assert_eq!(iso639_2("ru").as_deref(), Some("rus"));
    assert_eq!(iso639_2("uk").as_deref(), Some("ukr"));
    assert_eq!(iso639_2("en").as_deref(), Some("eng"));
    assert_eq!(iso639_2("eng"), None);
    assert_eq!(iso639_2(""), None);
}

#[test]
fn merge_tagged_aliases_dedupes_by_lookup_form_and_language() {
    let mut aliases = vec![alias("выдуманное  шоу", "rus")];

    merge_tagged_aliases(&mut aliases, vec![alias("Выдуманное шоу", "rus")]);
    assert_eq!(aliases.len(), 1);

    merge_tagged_aliases(&mut aliases, vec![alias("Выдуманное шоу", "ukr")]);
    assert_eq!(aliases.len(), 2);
    assert_eq!(aliases[1], alias("Выдуманное шоу", "ukr"));
}
