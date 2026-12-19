//! fork (P102): Sonarr/Radarr naming formats as Scryer templates, so the arr
//! import can apply the source's naming instead of only suggesting it. The
//! token table started in the parity harness (P5, D59); tests/parity_naming.rs
//! now calls this translation.
//!
//! Token names match case-insensitively, as in the arr. A `.`, `_` or `-`
//! between the words of a text token (`{Series.Title}`) adds `|space:<sep>`.
//! A prefix or suffix inside the braces (`{-Release Group}`) becomes an
//! optional group `{?token:<prefix>{token}<suffix>}`. A number format must be
//! all zeros; its length is Scryer's pad width. Every other token is lacking:
//! an all-upper or all-lower text token (the arr changes case, Scryer has no
//! case filter), a text token with a custom format, and any name not in
//! `TOKENS` (`{MediaInfo Full}`, `{Air-Date}`, `{Quality Title}`, ...).

use scryer_domain::MediaFacet;

#[derive(Clone, Copy)]
enum Kind {
    Text,
    Number,
}

/// Arr token name, lowercased with separators removed -> Scryer token.
const TOKENS: &[(&str, &str, Kind)] = &[
    ("seriestitle", "title", Kind::Text),
    ("movietitle", "title", Kind::Text),
    ("episodetitle", "episode_title", Kind::Text),
    ("releasegroup", "group", Kind::Text),
    ("mediainfovideodynamicrange", "dynamic_range", Kind::Text),
    ("season", "season", Kind::Number),
    ("episode", "episode", Kind::Number),
    ("absolute", "absolute_episode", Kind::Number),
    ("releaseyear", "year", Kind::Number),
    ("qualityfull", "quality_full", Kind::Text),
];

/// An arr naming format translated to Scryer's template syntax.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArrNamingTemplate {
    pub scryer: String,
    /// Arr tokens with no Scryer equivalent, dropped from `scryer`.
    pub lacking: Vec<String>,
}

pub fn translate_arr_naming_format(format: &str) -> ArrNamingTemplate {
    let chars: Vec<char> = format.chars().collect();
    let mut scryer = String::new();
    let mut lacking = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if matches!(c, '{' | '}') && chars.get(i + 1) == Some(&c) {
            scryer.push(c);
            scryer.push(c);
            i += 2;
            continue;
        }
        if c == '{'
            && let Some(len) = chars[i + 1..].iter().position(|x| *x == '}')
        {
            let inner: String = chars[i + 1..i + 1 + len].iter().collect();
            match translate_token(&inner) {
                Some(token) => scryer.push_str(&token),
                None => lacking.push(format!("{{{inner}}}")),
            }
            i += len + 2;
            continue;
        }
        scryer.push(c);
        i += 1;
    }
    ArrNamingTemplate { scryer, lacking }
}

/// One arr token (the text between its braces) as a Scryer token, or None
/// when Scryer has no equivalent.
fn translate_token(inner: &str) -> Option<String> {
    let prefix_len = inner
        .find(|c: char| !"- ._[(".contains(c))
        .unwrap_or(inner.len());
    let (prefix, rest) = inner.split_at(prefix_len);
    let core_len = rest.trim_end_matches(|c: char| "- ._)]".contains(c)).len();
    let (core, suffix) = rest.split_at(core_len);
    let (name, format) = match core.split_once(':') {
        Some((name, format)) => (name, Some(format)),
        None => (core, None),
    };
    let is_sep = |c: char| "- ._".contains(c);
    let key = name.split(is_sep).collect::<String>().to_lowercase();
    let sep: String = name.chars().filter(|c| is_sep(*c)).collect();
    let &(_, scryer, kind) = TOKENS.iter().find(|(arr, _, _)| *arr == key)?;
    let token = match kind {
        Kind::Number => match format {
            None => format!("{{{scryer}}}"),
            Some(f) if !f.is_empty() && f.chars().all(|c| c == '0') => {
                format!("{{{scryer}:{}}}", f.len())
            }
            Some(_) => return None,
        },
        Kind::Text => {
            let letters: Vec<char> = name.chars().filter(|c| c.is_alphabetic()).collect();
            let all_upper = letters.iter().all(|c| c.is_uppercase());
            let all_lower = letters.iter().all(|c| c.is_lowercase());
            if format.is_some() || all_upper || all_lower {
                return None;
            }
            match sep.as_str() {
                "" | " " => format!("{{{scryer}}}"),
                "." | "_" | "-" => format!("{{{scryer}|space:{sep}}}"),
                _ => return None,
            }
        }
    };
    Some(if prefix.is_empty() && suffix.is_empty() {
        token
    } else {
        format!("{{?{scryer}:{prefix}{token}{suffix}}}")
    })
}

/// The Scryer setting an arr naming format feeds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArrNamingTarget {
    /// Sonarr `standardEpisodeFormat` -> series `rename.template`.
    EpisodeFile,
    /// Radarr `standardMovieFormat` -> movie `rename.template`.
    MovieFile,
    /// `seriesFolderFormat` / `movieFolderFormat` -> `folder.template`.
    TitleFolder,
    /// `seasonFolderFormat` -> `folder.season_template`.
    SeasonFolder,
    /// `specialsFolderFormat` -> `folder.specials_template`.
    SpecialsFolder,
}

/// The Scryer template for an arr naming format, or why it cannot be
/// applied. File formats get `.{ext}`: the arr adds the extension itself,
/// Scryer's import renders the template as the whole file name.
pub fn arr_naming_template(format: &str, target: ArrNamingTarget) -> Result<String, String> {
    let translated = translate_arr_naming_format(format.trim());
    if !translated.lacking.is_empty() {
        return Err(format!(
            "source format uses tokens Scryer lacks: {}",
            translated.lacking.join(" ")
        ));
    }
    let template = match target {
        ArrNamingTarget::EpisodeFile | ArrNamingTarget::MovieFile => {
            format!("{}.{{ext}}", translated.scryer)
        }
        _ => translated.scryer,
    };
    let validated = match target {
        ArrNamingTarget::EpisodeFile => {
            crate::validate_rename_template_for_facet(&template, &MediaFacet::Series)
        }
        ArrNamingTarget::MovieFile => {
            crate::validate_rename_template_for_facet(&template, &MediaFacet::Movie)
        }
        ArrNamingTarget::TitleFolder => crate::validate_title_folder_template(&template),
        ArrNamingTarget::SeasonFolder => crate::validate_season_folder_template(&template),
        ArrNamingTarget::SpecialsFolder => crate::validate_specials_folder_template(&template),
    };
    validated
        .map(|()| template)
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arr_naming_template_applies_the_stack_formats() {
        let t = arr_naming_template;
        assert_eq!(
            t(
                "{Series Title} - S{season:00}E{episode:00} - {Episode Title} {Quality Full}",
                ArrNamingTarget::EpisodeFile
            ),
            Ok("{title} - S{season:2}E{episode:2} - {episode_title} {quality_full}.{ext}".into())
        );
        assert_eq!(
            t(
                "{Movie Title} ({Release Year}) {Quality Full}",
                ArrNamingTarget::MovieFile
            ),
            Ok("{title} ({year}) {quality_full}.{ext}".into())
        );
        assert_eq!(
            t("{Series Title}", ArrNamingTarget::TitleFolder),
            Ok("{title}".into())
        );
        assert_eq!(
            t(
                "{Movie Title} ({Release Year})",
                ArrNamingTarget::TitleFolder
            ),
            Ok("{title} ({year})".into())
        );
        assert_eq!(
            t("Season {season}", ArrNamingTarget::SeasonFolder),
            Ok("Season {season}".into())
        );
        assert_eq!(
            t("Specials", ArrNamingTarget::SpecialsFolder),
            Ok("Specials".into())
        );
    }

    #[test]
    fn arr_naming_template_refuses_formats_scryer_cannot_render() {
        let lacking = arr_naming_template(
            "{Series Title} - {Air-Date} {MediaInfo Full}",
            ArrNamingTarget::EpisodeFile,
        )
        .expect_err("lacking tokens are not applied");
        assert!(lacking.contains("{Air-Date}") && lacking.contains("{MediaInfo Full}"));
        // Episode tokens are valid in a series file name only.
        assert!(
            arr_naming_template("{Movie Title} S{season:00}", ArrNamingTarget::MovieFile).is_err()
        );
    }
}
