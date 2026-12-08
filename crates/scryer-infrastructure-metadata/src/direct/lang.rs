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

#[cfg(test)]
#[path = "lang_tests.rs"]
mod tests;
