pub fn normalize_subtitle_language_code(code: &str) -> Option<String> {
    let trimmed = code.trim();
    if trimmed.is_empty() {
        return None;
    }

    let upper = trimmed.replace('_', "-").to_ascii_uppercase();
    let normalized = match upper.as_str() {
        "ALB" | "SQ" | "SQI" => "sqi",
        "ARA" | "AR" => "ara",
        "ARM" | "HY" | "HYE" => "hye",
        "BAQ" | "EU" | "EUS" => "eus",
        "BEN" | "BN" => "ben",
        "BOS" | "BS" => "bos",
        "BUL" | "BG" | "BGAUDIO" | "BG-AUDIO" => "bul",
        "BUR" | "MY" | "MYA" => "mya",
        "CAT" | "CA" => "cat",
        // fork (P59 review): the zh-Hans / zh-Hant script tags.
        "CHI" | "ZH" | "ZHO" | "ZH-CN" | "CHS" | "SC" | "ZHS" | "HANS" | "GB" | "ZH-HANS" => "zho",
        "CHT" | "TC" | "ZHT" | "HANT" | "BIG5" | "ZH-TW" | "ZH-HANT" => "zht",
        "CES" | "CS" | "CZE" => "ces",
        "DAN" | "DA" | "DK" => "dan",
        "DE" | "DEU" | "GER" | "GERMAN" => "deu",
        "DUT" | "NL" | "NLD" => "nld",
        "EA" | "ES-MX" => "ea",
        "EL" | "ELL" | "GRE" => "ell",
        "EN" | "ENG" | "EN-GB" | "EN-US" => "eng",
        "ES" | "SPA" | "ESP" => "spa",
        "EST" | "ET" => "est",
        "FA" | "FAS" | "PER" => "fas",
        "FI" | "FIN" => "fin",
        "FRA" | "FR" | "FRE" | "VF" | "VF2" | "VFF" | "VFQ" => "fra",
        "GEO" | "KA" | "KAT" => "kat",
        "HE" | "HEB" | "IW" => "heb",
        "HI" | "HIN" => "hin",
        "HR" | "HRV" => "hrv",
        "HU" | "HUN" => "hun",
        "ICE" | "IS" | "ISL" => "isl",
        "ID" | "IND" => "ind",
        "IT" | "ITA" => "ita",
        "JA" | "JPN" | "JP" => "jpn",
        "KO" | "KOR" | "KORSUB" | "KORSUBS" => "kor",
        "LAV" | "LV" => "lav",
        "LIT" | "LT" => "lit",
        "MAC" | "MK" | "MKD" => "mkd",
        "MAY" | "MS" | "MSA" => "msa",
        // fork (P59 review): Bokmal and Nynorsk fold into Norwegian by their codes too.
        "NOR" | "NB" | "NN" | "NO" | "NOB" | "NNO" => "nor",
        "PL" | "POL" => "pol",
        "POB" | "PB" | "PT-BR" => "pob",
        "POR" | "PT" | "PT-PT" => "por",
        "RO" | "RON" | "RUM" | "RODUBBED" => "ron",
        "RU" | "RUS" => "rus",
        "SCC" | "SR" | "SRP" => "srp",
        "SIN" | "SI" => "sin",
        "SK" | "SLK" | "SLO" => "slk",
        "SLV" | "SL" => "slv",
        "SV" | "SWE" => "swe",
        "TH" | "THA" => "tha",
        "TR" | "TUR" => "tur",
        "UK" | "UKR" => "ukr",
        "UR" | "URD" => "urd",
        "VI" | "VIE" => "vie",
        _ if upper.len() == 3 && upper.chars().all(|ch| ch.is_ascii_alphanumeric()) => {
            return Some(upper.to_ascii_lowercase());
        }
        _ => return None,
    };

    Some(normalized.to_string())
}

/// fork (P59): the language tag Bazarr writes in a subtitle file name, babelfish's
/// `str(Language)`: the alpha-2 code where one exists, with the country for its custom
/// pt-BR, zh-TW and es-MX (subliminal_patch/core.py:1168, languages/custom_lang.py).
/// A language outside that table takes its ISO alpha-2 code, or keeps alpha-3 without one.
pub fn subtitle_file_language_tag(code: &str) -> String {
    let Some(code) = comparable_subtitle_language(code) else {
        return code.to_string();
    };
    let tag = match code.as_str() {
        "sqi" => "sq", "ara" => "ar", "hye" => "hy", "eus" => "eu", "ben" => "bn",
        "bos" => "bs", "bul" => "bg", "mya" => "my", "cat" => "ca", "zho" => "zh",
        "zht" => "zh-TW", "ces" => "cs", "dan" => "da", "deu" => "de", "nld" => "nl",
        "ea" => "es-MX", "ell" => "el", "eng" => "en", "spa" => "es", "est" => "et",
        "fas" => "fa", "fin" => "fi", "fra" => "fr", "kat" => "ka", "heb" => "he",
        "hin" => "hi", "hrv" => "hr", "hun" => "hu", "isl" => "is", "ind" => "id",
        "ita" => "it", "jpn" => "ja", "kor" => "ko", "lav" => "lv", "lit" => "lt",
        "mkd" => "mk", "msa" => "ms", "nor" => "no", "pol" => "pl", "pob" => "pt-BR",
        "por" => "pt", "ron" => "ro", "rus" => "ru", "srp" => "sr", "sin" => "si",
        "slk" => "sk", "slv" => "sl", "swe" => "sv", "tha" => "th", "tur" => "tr",
        "ukr" => "uk", "urd" => "ur", "vie" => "vi",
        // An alpha-2 code this table gives another language (`sc`) keeps alpha-3.
        _ => {
            return crate::media::language::iso_two_letter_code(&code)
                .filter(|tag| normalize_subtitle_language_code(tag).is_none())
                .map_or(code, str::to_string);
        }
    };
    tag.to_string()
}

/// fork (P59 review): a subtitle language code in one form for comparing: Scryer's table
/// first, then the full ISO 639 table (alpha-2 `ta`, bibliographic `tib`), then the same
/// for the primary subtag (`en-AU`). A provider may answer in any of those forms.
fn comparable_subtitle_language(code: &str) -> Option<String> {
    let lookup = |code: &str| {
        normalize_subtitle_language_code(code).or_else(|| {
            crate::media::language::iso_language_from_short_code(code).map(str::to_string)
        })
    };
    let code = code.trim();
    let found = lookup(code).or_else(|| {
        code.split_once(['-', '_'])
            .and_then(|(primary, _)| lookup(primary))
    })?;
    if found.len() != 3 {
        return Some(found);
    }
    Some(crate::media::language::iso_language_from_short_code(&found).map_or(found, str::to_string))
}

pub fn same_subtitle_language(a: &str, b: &str) -> bool {
    match (
        comparable_subtitle_language(a),
        comparable_subtitle_language(b),
    ) {
        (Some(left), Some(right)) => left == right,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// fork (P139): a web picker code the server stores under another spelling
    /// comes back unticked and unnamed.
    #[test]
    fn the_web_picker_offers_the_codes_the_server_stores() {
        let table = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../apps/scryer-web/lib/constants/subtitle-languages.ts"),
        )
        .expect("the web picker table should be readable");
        let codes = table
            .split("code: \"")
            .skip(1)
            .filter_map(|rest| rest.split('"').next())
            .collect::<Vec<_>>();
        assert!(codes.len() > 40);
        for code in codes {
            assert_eq!(
                normalize_subtitle_language_code(code).as_deref(),
                Some(code)
            );
        }
    }

    #[test]
    fn normalizes_legacy_and_provider_codes() {
        assert_eq!(
            normalize_subtitle_language_code("fre").as_deref(),
            Some("fra")
        );
        assert_eq!(
            normalize_subtitle_language_code("ger").as_deref(),
            Some("deu")
        );
        assert_eq!(
            normalize_subtitle_language_code("pt-PT").as_deref(),
            Some("por")
        );
        assert_eq!(
            normalize_subtitle_language_code("pt-BR").as_deref(),
            Some("pob")
        );
        assert_eq!(
            normalize_subtitle_language_code("zh-CN").as_deref(),
            Some("zho")
        );
        assert_eq!(
            normalize_subtitle_language_code("zh-TW").as_deref(),
            Some("zht")
        );
        assert_eq!(
            normalize_subtitle_language_code("es-MX").as_deref(),
            Some("ea")
        );
    }

    // fork (P59): BAZ-SUBTITLES-0014; every tag reads back as its own language.
    #[test]
    fn file_tags_are_bazarr_alpha2_and_round_trip() {
        assert_eq!(subtitle_file_language_tag("eng"), "en");
        assert_eq!(subtitle_file_language_tag("fre"), "fr");
        assert_eq!(subtitle_file_language_tag("pob"), "pt-BR");
        assert_eq!(subtitle_file_language_tag("zht"), "zh-TW");
        assert_eq!(subtitle_file_language_tag("ea"), "es-MX");
        // fork (P59 review): outside the short table, ISO alpha-2 where one exists.
        assert_eq!(subtitle_file_language_tag("tgl"), "tl");
        assert_eq!(subtitle_file_language_tag("tam"), "ta");
        assert_eq!(subtitle_file_language_tag("tib"), "bo");
        assert_eq!(subtitle_file_language_tag("haw"), "haw");
        assert_eq!(subtitle_file_language_tag("srd"), "srd"); // `sc` reads as Chinese here
        assert_eq!(subtitle_file_language_tag("nob"), "no");
        for code in [
            "sqi", "zho", "zht", "ea", "eng", "nor", "pob", "por", "srp", "vie", "tgl", "tam",
            "gle", "tib",
        ] {
            assert!(same_subtitle_language(&subtitle_file_language_tag(code), code), "{code}");
        }
    }

    #[test]
    fn compares_language_aliases() {
        assert!(same_subtitle_language("fre", "fra"));
        assert!(same_subtitle_language("pt-PT", "por"));
        assert!(same_subtitle_language("zh-CN", "zho"));
        assert!(!same_subtitle_language("por", "pob"));
        // fork (P59 review): providers answer in alpha-2 or with a script tag.
        assert!(same_subtitle_language("tam", "ta"));
        assert!(same_subtitle_language("gle", "ga"));
        assert!(same_subtitle_language("tib", "bo"));
        assert!(same_subtitle_language("zho", "zh-Hans"));
        assert!(same_subtitle_language("zht", "zh-Hant"));
        assert!(same_subtitle_language("eng", "en-AU"));
        assert!(!same_subtitle_language("zho", "zh-Hant"));
        assert!(!same_subtitle_language("tam", "tel"));
    }
}
