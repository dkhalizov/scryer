//! Series routing between the TVDB and TMDB sources (T1 `fetch_series`; T4 `resolve_series_ref`).

use scryer_application::{AppError, AppResult, SeriesMetadata, SeriesTitleRef};

use super::config::SeriesSource;
use super::http::Fetched;
use super::ids::{self, DirectId};
use super::lang::merge_tagged_aliases;
use super::{DirectMetadataGateway, Target};

impl DirectMetadataGateway {
    pub(super) async fn resolve_series_ref(&self, r: &SeriesTitleRef) -> AppResult<Option<Target>> {
        let _ = r;
        Err(AppError::Repository(
            "direct metadata: resolve_series_ref lands in T4".into(),
        ))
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
}
