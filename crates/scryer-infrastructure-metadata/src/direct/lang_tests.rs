use scryer_domain::TaggedAlias;

use super::{iso639_2, merge_tagged_aliases, put_original_title_first, tmdb_language};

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

#[test]
fn the_original_title_leads_the_aliases_unless_it_is_the_main_name() {
    let mut aliases = vec![alias("Шоу", "rus"), alias("Выдуманное шоу", "rus")];
    let mut put = |title: &str| {
        put_original_title_first(&mut aliases, "Invented Show", Some(title), Some("rus"));
        aliases.clone()
    };

    let moved = [alias("Выдуманное шоу", "rus"), alias("Шоу", "rus")];
    assert_eq!(put("Выдуманное шоу"), moved);
    assert_eq!(put("Invented show"), moved);
    assert_eq!(put("Первое имя")[0], alias("Первое имя", "rus"));
}
