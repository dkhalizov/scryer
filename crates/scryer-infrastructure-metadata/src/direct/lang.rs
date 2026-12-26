//! Language codes between Scryer (ISO 639-2) and the providers, and alias merging.

use scryer_domain::TaggedAlias;
use scryer_domain::title_spelling::title_lookup_form;

/// Request language for TMDB from Scryer's metadata language (ISO 639-2). Table of the 12 codes
/// `normalize_metadata_language_code` accepts: eng en-US, spa es-ES, fra fr-FR, deu de-DE, ita it-IT, por pt-PT,
/// kor ko-KR, zho zh-CN, jpn ja-JP, nld nl-NL, ces cs-CZ, rus ru-RU. Anything else -> "en-US".
pub(crate) fn tmdb_language(language: &str) -> &'static str {
    match language.trim().to_ascii_lowercase().as_str() {
        "spa" => "es-ES",
        "fra" => "fr-FR",
        "deu" => "de-DE",
        "ita" => "it-IT",
        "por" => "pt-PT",
        "kor" => "ko-KR",
        "zho" => "zh-CN",
        "jpn" => "ja-JP",
        "nld" => "nl-NL",
        "ces" => "cs-CZ",
        "rus" => "ru-RU",
        _ => "en-US",
    }
}

/// ISO 639-1 -> 639-2 through `scryer_application::normalize_known_audio_language_code`; None unless input is 2 ASCII letters.
pub(crate) fn iso639_2(code: &str) -> Option<String> {
    let code = code.trim();
    if code.len() != 2 || !code.bytes().all(|byte| byte.is_ascii_alphabetic()) {
        return None;
    }
    scryer_application::normalize_known_audio_language_code(code)
}

/// Appends `extra` to `target`, skipping entries whose (title_lookup_form(name), language) already exists.
pub(crate) fn merge_tagged_aliases(target: &mut Vec<TaggedAlias>, extra: Vec<TaggedAlias>) {
    for alias in extra {
        let form = title_lookup_form(&alias.name);
        let known = target.iter().any(|existing| {
            existing.language.eq_ignore_ascii_case(&alias.language)
                && title_lookup_form(&existing.name) == form
        });
        if !known {
            target.push(alias);
        }
    }
}

/// fork (P162): puts the work's original title first and tags it with its language, so a search
/// by original name starts with it; `main_name` itself is no alias.
pub(crate) fn put_original_title_first(
    aliases: &mut Vec<TaggedAlias>,
    main_name: &str,
    original_title: Option<&str>,
    language: Option<&str>,
) {
    let (Some(name), Some(language)) = (original_title.map(str::trim), language) else {
        return;
    };
    let form = title_lookup_form(name);
    if form.is_empty() || language.is_empty() || form == title_lookup_form(main_name) {
        return;
    }
    let known = aliases.iter().position(|alias| {
        alias.language.eq_ignore_ascii_case(language) && title_lookup_form(&alias.name) == form
    });
    let original = match known {
        Some(position) => aliases.remove(position),
        None => TaggedAlias {
            name: name.to_string(),
            language: language.to_string(),
            country: None,
        },
    };
    aliases.insert(0, original);
}

#[cfg(test)]
#[path = "lang_tests.rs"]
mod tests;
