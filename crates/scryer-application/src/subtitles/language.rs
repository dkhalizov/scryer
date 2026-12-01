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
        "CHI" | "ZH" | "ZHO" | "ZH-CN" | "CHS" | "SC" | "ZHS" | "HANS" | "GB" => "zho",
        "CHT" | "TC" | "ZHT" | "HANT" | "BIG5" | "ZH-TW" => "zht",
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
        "NOR" | "NB" | "NN" | "NO" => "nor",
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
// ponytail: only the codes of the table above map; any other code keeps its alpha-3 form.
pub fn subtitle_file_language_tag(code: &str) -> String {
    let Some(code) = normalize_subtitle_language_code(code) else {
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
        _ => return code,
    };
    tag.to_string()
}

pub fn same_subtitle_language(a: &str, b: &str) -> bool {
    match (
        normalize_subtitle_language_code(a),
        normalize_subtitle_language_code(b),
    ) {
        (Some(left), Some(right)) => left == right,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(subtitle_file_language_tag("tgl"), "tgl");
        for code in ["sqi", "zho", "zht", "ea", "eng", "nor", "pob", "por", "srp", "vie"] {
            assert!(same_subtitle_language(&subtitle_file_language_tag(code), code), "{code}");
        }
    }

    #[test]
    fn compares_language_aliases() {
        assert!(same_subtitle_language("fre", "fra"));
        assert!(same_subtitle_language("pt-PT", "por"));
        assert!(same_subtitle_language("zh-CN", "zho"));
        assert!(!same_subtitle_language("por", "pob"));
    }
}
