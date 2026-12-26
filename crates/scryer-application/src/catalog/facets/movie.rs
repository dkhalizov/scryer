use async_trait::async_trait;
use scryer_domain::MediaFacet;

use crate::facet_handler::FacetHandler;

pub struct MovieFacetHandler;

#[async_trait]
impl FacetHandler for MovieFacetHandler {
    fn facet(&self) -> MediaFacet {
        MediaFacet::Movie
    }

    fn facet_id(&self) -> &str {
        "movie"
    }

    fn download_category(&self) -> &str {
        "movie"
    }

    fn default_library_path(&self) -> &str {
        "/data/movies"
    }

    fn has_episodes(&self) -> bool {
        false
    }

    fn search_category(&self) -> &str {
        "movie"
    }
}
