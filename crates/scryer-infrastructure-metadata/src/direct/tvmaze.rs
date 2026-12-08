//! TVmaze extra series aliases: Russian and Ukrainian names (owner T9, D123).

use scryer_application::AppResult;
use scryer_domain::TaggedAlias;
use scryer_domain::title_spelling::untagged_name_language;
use serde::Deserialize;

use super::DirectMetadataGateway;
use super::http::Fetched;

#[derive(Deserialize)]
struct Show {
    id: i64,
}

#[derive(Deserialize)]
struct Aka {
    name: Option<String>,
    country: Option<Country>,
}

#[derive(Deserialize)]
struct Country {
    code: Option<String>,
}

impl DirectMetadataGateway {
    /// RU and UA Cyrillic akas of the show TVmaze knows by TVDB id (else IMDb id).
    /// A 404 on either call is "not on TVmaze" (no aliases); any other failure is
    /// `Err`, so the series fetch fails instead of storing a smaller alias set.
    pub(super) async fn tvmaze_aliases(
        &self,
        tvdb_id: Option<i64>,
        imdb_id: Option<&str>,
    ) -> AppResult<Vec<TaggedAlias>> {
        let imdb_id = imdb_id.map(str::trim).filter(|id| !id.is_empty());
        let query = match (tvdb_id.filter(|id| *id > 0), imdb_id) {
            (Some(tvdb_id), _) => ("thetvdb", tvdb_id.to_string()),
            (None, Some(imdb_id)) => ("imdb", imdb_id.to_string()),
            (None, None) => return Ok(vec![]),
        };
        let base = &self.config.tvmaze_base;
        // The lookup answers 301 to /shows/<id>; the outbound policy follows it.
        let show = match self
            .tvmaze
            .get_json::<Show>("lookup", &format!("{base}/lookup/shows"), &[query], None)
            .await?
        {
            Fetched::Found(show) => show,
            Fetched::NotFound => return Ok(vec![]),
        };
        let akas = match self
            .tvmaze
            .get_json::<Vec<Aka>>("akas", &format!("{base}/shows/{}/akas", show.id), &[], None)
            .await?
        {
            Fetched::Found(akas) => akas,
            Fetched::NotFound => return Ok(vec![]),
        };
        let mut aliases = Vec::new();
        for aka in akas {
            let (Some(name), Some(code)) = (aka.name, aka.country.and_then(|c| c.code)) else {
                continue;
            };
            let language = match code.as_str() {
                "RU" => "rus",
                "UA" => "ukr",
                _ => continue,
            };
            // Cyrillic only: a Latin romanization listed under RU is not a Russian title.
            if untagged_name_language(&name, Some(&code)) != Some(language) {
                continue;
            }
            aliases.push(TaggedAlias {
                name,
                language: language.to_string(),
                country: Some(code),
            });
        }
        Ok(aliases)
    }
}

#[cfg(test)]
#[path = "tvmaze_tests.rs"]
mod tests;
