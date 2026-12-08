//! Series routing between the TVDB and TMDB sources (T1 `fetch_series`; T4 `resolve_series_ref`).

use scryer_application::{AppError, AppResult, SeriesMetadata, SeriesTitleRef};

use super::config::SeriesSource;
use super::http::Fetched;
use super::ids::{self, DirectId};
use super::lang::merge_tagged_aliases;
use super::{DirectMetadataGateway, Target};

impl DirectMetadataGateway {
    /// Our own tag-2 smg id pins the target; a tag-3 one may have gained a TVDB
    /// id; a foreign smg id is remembered as `redirected_from`. Then the
    /// provider ids, highest P64 source first: tvdb, tmdb, imdb.
    pub(super) async fn resolve_series_ref(&self, r: &SeriesTitleRef) -> AppResult<Option<Target>> {
        let mut redirected_from = None;
        if let Some(smg_id) = r.smg_id.filter(|id| *id > 0) {
            match DirectId::decode(smg_id) {
                Some(id @ DirectId::TvdbSeries(_)) => {
                    return Ok(Some(Target {
                        id,
                        redirected_from: None,
                        pinned: true,
                    }));
                }
                Some(DirectId::TmdbSeries(tmdb_id)) => {
                    return self.resolve_tag3(tmdb_id).await.map(Some);
                }
                Some(DirectId::TmdbMovie(_)) | None => redirected_from = Some(smg_id),
            }
        }
        let tvdb_series = |tvdb_id: i64| Target {
            id: DirectId::TvdbSeries(tvdb_id),
            redirected_from: None,
            pinned: false,
        };
        let imdb_id = r
            .imdb_id
            .as_deref()
            .map(str::trim)
            .filter(|imdb_id| !imdb_id.is_empty());
        let target = if let Some(tvdb_id) = r.tvdb_id.filter(|id| *id > 0) {
            Some(tvdb_series(tvdb_id))
        } else if let Some(tmdb_id) = r.tmdb_id.filter(|id| *id > 0) {
            self.series_target_from_tmdb(tmdb_id).await?
        } else if let Some(imdb_id) = imdb_id {
            let by_tvdb = match self.config.series_source {
                SeriesSource::Tvdb => self.tvdb_series_id_by_remote(imdb_id).await?,
                SeriesSource::Tmdb => None,
            };
            match by_tvdb {
                Some(tvdb_id) => Some(tvdb_series(tvdb_id)),
                None => self.series_target_from_imdb_via_tmdb(imdb_id).await?,
            }
        } else {
            None
        };
        Ok(target.map(|target| Target {
            redirected_from: target.redirected_from.or(redirected_from),
            ..target
        }))
    }

    /// Routes by id and series source, stamps identity, then merges
    /// `tvmaze_aliases(tvdb id, imdb id)` into `tagged_aliases`.
    pub(super) async fn fetch_series(
        &self,
        id: DirectId,
        language: &str,
        include_episodes: bool,
        include_episode_orders: bool,
    ) -> AppResult<Fetched<SeriesMetadata>> {
        let fetched = self
            .fetch_series_base(id, language, include_episodes, include_episode_orders)
            .await?;
        let Fetched::Found(mut series) = fetched else {
            return Ok(Fetched::NotFound);
        };
        let tvdb_id = (series.tvdb_id > 0).then_some(series.tvdb_id);
        let imdb_id = series
            .external_ids
            .iter()
            .find(|external_id| external_id.source.trim().eq_ignore_ascii_case("imdb"))
            .map(|external_id| external_id.value.trim().to_string());
        let extra = self.tvmaze_aliases(tvdb_id, imdb_id.as_deref()).await?;
        merge_tagged_aliases(&mut series.tagged_aliases, extra);
        Ok(Fetched::Found(series))
    }

    /// `fetch_series` without the TVmaze aliases: routing and identity only.
    /// Search uses it, so a scan neither waits on TVmaze's rate nor fails with it (T5).
    pub(super) async fn fetch_series_base(
        &self,
        id: DirectId,
        language: &str,
        include_episodes: bool,
        include_episode_orders: bool,
    ) -> AppResult<Fetched<SeriesMetadata>> {
        let source = self.config.series_source;
        let fetched = match (id, source) {
            (DirectId::TvdbSeries(tvdb_id), SeriesSource::Tvdb) => {
                self.fetch_tvdb_series(tvdb_id, language, include_episodes, include_episode_orders)
                    .await?
            }
            (DirectId::TvdbSeries(tvdb_id), SeriesSource::Tmdb) => {
                match self.tmdb_find_tv("tvdb_id", &tvdb_id.to_string()).await? {
                    Some(tmdb_id) => match self
                        .fetch_tmdb_series(tmdb_id, language, include_episodes)
                        .await?
                    {
                        Fetched::Found(mut series) => {
                            series.tvdb_id = tvdb_id;
                            Fetched::Found(series)
                        }
                        Fetched::NotFound => Fetched::NotFound,
                    },
                    None => Fetched::NotFound,
                }
            }
            (DirectId::TmdbSeries(tmdb_id), _) => {
                self.fetch_tmdb_series(tmdb_id, language, include_episodes)
                    .await?
            }
            (DirectId::TmdbMovie(_), _) => {
                return Err(AppError::Repository(format!(
                    "direct metadata: {id:?} is not a series id"
                )));
            }
        };
        let Fetched::Found(mut series) = fetched else {
            return Ok(Fetched::NotFound);
        };
        ids::stamp_identity(id, &mut series.smg_id, &mut series.external_ids);
        series.primary_source = ids::primary_source(id, source).to_string();
        Ok(Fetched::Found(series))
    }
}

#[cfg(test)]
#[path = "series_tests.rs"]
mod tests;
