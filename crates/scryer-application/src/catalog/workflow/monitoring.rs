const EXTERNAL_IMPORT_MONITOR_SNAPSHOT_APPLY_CHUNK_BATCH_SIZE: i32 = 4;

#[derive(Debug, Default)]
pub(crate) struct MonitorSnapshotApplyReport {
    pub(crate) claimed: bool,
    pub(crate) failed_entries: usize,
    /// Chunks not enumerated; entry counts are unknowable when reading fails.
    pub(crate) unprocessed_chunks: u64,
    pub(crate) cleanup_failed: bool,
}

impl MonitorSnapshotApplyReport {
    pub(crate) fn has_failures(&self) -> bool {
        self.failed_entries > 0 || self.unprocessed_chunks > 0 || self.cleanup_failed
    }
}
/// Per-title `TitleUpdated` activity events one monitor apply may emit. Beyond
/// this the apply is a bulk operation, not a feed of individual edits: the
/// activity feed and the web title-list reactive refresh both react per title,
/// so an unbounded emit floods the feed and fans out one refetch per title.
const MONITOR_APPLY_TITLE_ACTIVITY_LIMIT: usize = 200;
fn parse_external_import_monitor_snapshot_line<T: serde::de::DeserializeOwned>(
    line: &str,
) -> AppResult<T> {
    serde_json::from_str(line).map_err(|err| {
        AppError::validation_refused(crate::error_reasons::catalog::SNAPSHOT_JSON_COLUMN_INVALID, format!(
            "invalid snapshot JSON ({:?}, column {})",
            err.classify(),
            err.column()
        ))
    })
}
fn snapshot_title_refused(message: &str) -> AppError {
    AppError::validation_refused(
        crate::error_reasons::catalog::SNAPSHOT_TITLE_MISSING_AMBIGUOUS,
        message,
    )
}
/// fork (P78): the ids a file-less title is created with; empty when the
/// snapshot carries none metadata can be fetched by.
fn snapshot_title_external_ids(
    facet: &MediaFacet,
    provider_id: Option<&str>,
    imdb_id: Option<&str>,
) -> Vec<ExternalId> {
    let source = if *facet == MediaFacet::Movie {
        "tmdb"
    } else {
        "tvdb"
    };
    let provider_id = provider_id
        .and_then(|id| id.trim().parse::<i64>().ok())
        .filter(|id| *id > 0)
        .map(|id| ExternalId::new(source, id.to_string()));
    let imdb_id = imdb_id
        .and_then(crate::normalize::normalize_imdb_id)
        .map(|id| ExternalId::new("imdb", id));
    provider_id.into_iter().chain(imdb_id).collect()
}
#[cfg(test)]
impl AppUseCase {
    pub(crate) async fn apply_pending_external_import_monitor_snapshot_for_facet(
        &self,
        actor: &User,
        facet: &MediaFacet,
    ) -> AppResult<bool> {
        let library_id = scryer_domain::default_library_id_for_facet(facet);
        self.apply_pending_external_import_monitor_snapshot_for_library(actor, facet, &library_id)
            .await
            .map(|report| report.claimed)
    }
}
impl AppUseCase {
    /// Low-level title monitoring persistence and side effects. This helper
    /// intentionally does not emit domain events; canonical apply helpers do.
    async fn persist_title_monitoring(&self, title_id: &str, monitored: bool) -> AppResult<Title> {
        let title = self
            .services
            .catalog
            .titles
            .update_monitored(title_id, monitored)
            .await?;
        self.runtime.acquisition.target_cache.mark_title(title_id);
        // The monitored flag decides whether the matcher indexes this title at
        // all, so the cached matcher is stale the instant it flips.
        self.invalidate_monitored_title_matcher().await;

        self.reconcile_series_movie_link_monitoring_for_title(&title)
            .await?;

        if title.monitored {
            self.sync_title_for_immediate_acquisition(&title).await;
        } else if let Err(err) = self
            .services
            .workflow
            .acquisition_scope_states
            .delete_acquisition_scope_states_for_title(&title.id)
            .await
        {
            warn!(
                title_id = title.id.as_str(),
                error = %err,
                "failed to delete wanted items after disabling monitoring"
            );
        }

        Ok(title)
    }
}
/// External ids used to match a stored series-movie selection against a link.
fn monitor_selection_external_ids_from_movie_entity(
    movie: &scryer_domain::MovieEntity,
) -> Vec<ExternalId> {
    [
        ("tvdb", movie.tvdb_id.as_deref()),
        ("tmdb", movie.tmdb_id.as_deref()),
        ("imdb", movie.imdb_id.as_deref()),
        ("anidb", movie.anidb_id.as_deref()),
        ("mal", movie.mal_id.as_deref()),
    ]
    .into_iter()
    .filter_map(|(source, value)| {
        let value = value?.trim();
        (!value.is_empty()).then(|| ExternalId::new(source.to_string(), value.to_string()))
    })
    .collect()
}

/// External ids used to match a stored series-movie selection against the
/// metadata form of the same movie.
fn monitor_selection_external_ids_from_anime_movie(movie: &AnimeMovie) -> Vec<ExternalId> {
    [
        ("tvdb", movie.movie_tvdb_id.map(|id| id.to_string())),
        ("tmdb", movie.movie_tmdb_id.map(|id| id.to_string())),
        ("imdb", movie.movie_imdb_id.clone()),
        ("anidb", movie.movie_anidb_id.map(|id| id.to_string())),
        ("mal", movie.movie_mal_id.map(|id| id.to_string())),
    ]
    .into_iter()
    .filter_map(|(source, value)| {
        let value = value?.trim().to_string();
        (!value.is_empty()).then(|| ExternalId::new(source.to_string(), value))
    })
    .collect()
}

fn title_policy_monitors_series_movie(
    title: &Title,
    continuity_status: &str,
    metadata_active: bool,
    monitor_selection: Option<&MonitorSelection>,
    movie_external_ids: &[ExternalId],
) -> bool {
    if title.facet != MediaFacet::Anime || !title.monitored || !metadata_active {
        return false;
    }
    if !continuity_status.eq_ignore_ascii_case("canon") {
        return false;
    }
    let monitor_type = title
        .tags
        .iter()
        .find_map(|tag| tag.strip_prefix("scryer:monitor-type:"))
        .map(|value| value.trim().to_ascii_lowercase())
        .unwrap_or_default();
    if monitor_type == MONITOR_TYPE_ADVANCED {
        // Advanced monitoring monitors exactly the movies the user picked; a
        // movie that only shows up in a later metadata refresh is not in the
        // stored selection and therefore stays unmonitored.
        return monitor_selection
            .is_some_and(|selection| selection.monitors_series_movie(movie_external_ids));
    }
    matches!(
        monitor_type.as_str(),
        "allepisodes" | "monitored" | "missing" | "missingandfutureepisodes"
    )
}

impl AppUseCase {
    async fn reconcile_series_movie_link_monitoring_for_title(
        &self,
        title: &Title,
    ) -> AppResult<()> {
        if title.facet != MediaFacet::Anime {
            return Ok(());
        }

        let monitor_selection = self.load_advanced_monitor_selection(title).await?;

        for mut link in self
            .services
            .catalog
            .shows
            .list_series_movie_links_for_title(&title.id)
            .await?
        {
            if link.monitoring_override.is_some() {
                continue;
            }
            let monitored = title_policy_monitors_series_movie(
                title,
                link.continuity_status.as_deref().unwrap_or_default(),
                link.metadata_active,
                monitor_selection.as_ref(),
                &monitor_selection_external_ids_from_movie_entity(&link.movie),
            );
            if link.monitored == monitored {
                continue;
            }

            link.monitored = monitored;
            let link = self
                .services
                .catalog
                .shows
                .upsert_series_movie_link(link)
                .await?;
            self.runtime.acquisition.target_cache.mark_title(&title.id);
            if !link.monitored
                && let Err(err) = self
                    .services
                    .workflow
                    .acquisition_scope_states
                    .delete_acquisition_scope_states_for_series_movie_link(&link.id)
                    .await
            {
                warn!(
                    series_movie_link_id = link.id.as_str(),
                    error = %err,
                    "failed to delete wanted items after policy disabled series movie monitoring"
                );
            }
        }
        Ok(())
    }
}
impl AppUseCase {
    /// Canonical owner for direct title monitoring changes.
    async fn apply_title_monitoring_change(
        &self,
        actor: impl Into<DomainEventActor>,
        title_id: &str,
        monitored: bool,
    ) -> AppResult<Title> {
        let current_title = self
            .services
            .catalog
            .titles
            .get_by_id(title_id)
            .await?
            .ok_or_else(|| AppError::not_found_reason(crate::error_reasons::catalog::TITLE_NOT_FOUND, format!("title {}", title_id)))?;
        if current_title.monitored == monitored {
            return Ok(current_title);
        }

        let title = self.persist_title_monitoring(title_id, monitored).await?;
        self.emit_title_updated_activity(actor, &title).await;
        Ok(title)
    }
}
impl AppUseCase {
    /// Low-level collection monitoring persistence. This helper intentionally
    /// does not emit domain events; canonical apply helpers do.
    async fn persist_collection_monitoring(
        &self,
        collection_id: &str,
        monitored: bool,
        propagate_to_episodes: bool,
    ) -> AppResult<Collection> {
        let collection = self
            .services
            .catalog
            .shows
            .update_collection(
                collection_id,
                CollectionUpdate {
                    monitored: Some(monitored),
                    ..Default::default()
                },
            )
            .await?;
        self.runtime
            .acquisition
            .target_cache
            .mark_title(&collection.title_id);

        if propagate_to_episodes {
            self.services
                .catalog
                .shows
                .set_collection_episodes_monitored(collection_id, monitored)
                .await?;
        }

        if !monitored
            && let Err(err) = self
                .services
                .workflow
                .acquisition_scope_states
                .delete_acquisition_scope_states_for_collection(collection_id)
                .await
        {
            warn!(
                collection_id,
                error = %err,
                "failed to delete wanted items after disabling collection monitoring"
            );
        }

        Ok(collection)
    }
}
impl AppUseCase {
    /// Low-level episode monitoring persistence. This helper intentionally
    /// does not emit domain events; canonical apply helpers do.
    async fn persist_episode_monitoring(
        &self,
        episode_id: &str,
        monitored: bool,
    ) -> AppResult<Episode> {
        let episode = self
            .services
            .catalog
            .shows
            .update_episode(
                episode_id,
                EpisodeUpdate {
                    monitored: Some(monitored),
                    ..Default::default()
                },
            )
            .await?;
        self.runtime
            .acquisition
            .target_cache
            .mark_title(&episode.title_id);

        if !monitored
            && let Err(err) = self
                .services
                .workflow
                .acquisition_scope_states
                .delete_acquisition_scope_states_for_episode(episode_id)
                .await
        {
            warn!(
                episode_id,
                error = %err,
                "failed to delete wanted items after disabling episode monitoring"
            );
        }

        Ok(episode)
    }
}
/// fork (P122): what `row` should say of its release, given what the arr knows
/// of the file at its path. `None` when nothing changes or the row's name is
/// Scryer's own: a grab, an import (which records the path it took the file
/// from), or any name but the file's, which is what a scan stores.
fn arr_release_facts(
    row: &crate::TitleMediaFile,
    file: &crate::ExternalImportMonitorFileEntry,
) -> Option<crate::MediaFileReleaseFacts> {
    let path = crate::stored_paths::stored_path_to_path_buf(&row.file_path);
    let stem = path.file_stem().and_then(|stem| stem.to_str());
    let scanned = row.grabbed_release_title.is_none()
        && row
            .original_file_path
            .as_ref()
            .is_none_or(|source| *source == row.file_path)
        && row
            .scene_name
            .as_deref()
            .map(str::trim)
            .is_none_or(|name| name.is_empty() || Some(name) == stem);
    if !scanned {
        return None;
    }
    let named = file
        .scene_name
        .as_deref()
        .map(crate::release_parser::parse_release_metadata);
    // Scoring takes the group from its column before the name, so the group
    // the scan read from the file's name must go with that name.
    let release_group = match &named {
        Some(named) => file
            .release_group
            .clone()
            .or_else(|| named.release_group.clone()),
        None => file.release_group.clone().or(row.release_group.clone()),
    };
    let source_type = row.source_type.clone().or_else(|| {
        named
            .as_ref()
            .and_then(crate::release_parser::parsed_release_source_type)
    });
    let facts = crate::MediaFileReleaseFacts {
        file_id: row.id.clone(),
        replaces_scene_name: row.scene_name.clone(),
        scene_name: file.scene_name.clone().or(row.scene_name.clone()),
        release_group,
        source_type,
    };
    (facts.scene_name != row.scene_name
        || facts.release_group != row.release_group
        || facts.source_type != row.source_type)
        .then_some(facts)
}
impl AppUseCase {
    /// fork (P122): gives scanned rows the release name the arr knows each file
    /// by, found by path, so the file scores here as it did there.
    pub(crate) async fn keep_arr_release_names(
        &self,
        files: &[crate::ExternalImportMonitorFileEntry],
    ) -> AppResult<()> {
        if files.is_empty() {
            return Ok(());
        }
        let by_path = files
            .iter()
            .map(|file| (file.path.as_str(), file))
            .collect::<HashMap<_, _>>();
        let paths = by_path
            .keys()
            .map(|path| path.to_string())
            .collect::<Vec<_>>();
        let media_files = &self.services.library.media_files;
        let mut facts = Vec::new();
        let mut title_ids = HashSet::new();
        for (path, row) in media_files.list_media_files_by_paths(&paths).await? {
            if let Some(changed) = by_path
                .get(path.as_str())
                .and_then(|file| arr_release_facts(&row, file))
            {
                facts.push(changed);
                title_ids.insert(row.title_id);
            }
        }
        media_files.set_media_file_release_facts(&facts).await?;
        // The bar memo is keyed by the row itself; the walk's cutoff targets
        // are not, and would stand on the old name's score for hours.
        for title_id in &title_ids {
            self.runtime.acquisition.target_cache.mark_title(title_id);
        }
        Ok(())
    }
}
impl AppUseCase {
    /// Applies one entry's title change and derived-state follow-ups.
    async fn apply_monitor_snapshot_title(
        &self,
        title: &mut Title,
        monitored: bool,
        persisted_change: &mut bool,
    ) -> AppResult<()> {
        let changed = title.monitored != monitored;
        if changed {
            self.services
                .catalog
                .titles
                .set_titles_monitored(std::slice::from_ref(&title.id), monitored)
                .await?;
            title.monitored = monitored;
            *persisted_change = true;
            self.invalidate_monitored_title_matcher().await;
        }
        if changed {
            self.reconcile_series_movie_link_monitoring_for_title(title)
                .await?;
            if !monitored {
                self.services
                    .workflow
                    .acquisition_scope_states
                    .delete_acquisition_scope_states_for_title(&title.id)
                    .await?;
            }
        }
        Ok(())
    }
}
impl AppUseCase {
    async fn apply_monitor_snapshot_chunks(
        &self,
        actor: &User,
        facet: &MediaFacet,
        session_id: &str,
        library_id: &str,
        report: &mut MonitorSnapshotApplyReport,
    ) -> AppResult<()> {
        let titles = self
            .services
            .catalog
            .titles
            .list_with_projection(
                Some(facet.clone()),
                Some(&[library_id.to_string()]),
                None,
                crate::TitleListProjection::without_canonical_tags(),
            )
            .await?;
        let mut primary = HashMap::<String, Vec<Title>>::new();
        let mut imdb = HashMap::<String, Vec<Title>>::new();
        let movie = *facet == MediaFacet::Movie;
        for title in &titles {
            push_title_external_id_index(
                &mut primary,
                title_external_id_value(title, if movie { "tmdb" } else { "tvdb" }),
                title,
            );
            if movie {
                push_title_external_id_index(
                    &mut imdb,
                    title_external_id_value(title, "imdb"),
                    title,
                );
            }
        }
        let kind = if movie {
            ExternalImportMonitorSnapshotEntryKind::Movie
        } else {
            ExternalImportMonitorSnapshotEntryKind::Series
        };
        let mut after_chunk_index = None;
        let mut emitted = 0;
        while report.unprocessed_chunks > 0 {
            let chunks = self
                .services
                .workflow
                .external_import_monitor_snapshots
                .list_external_import_monitor_snapshot_chunk_batch(
                    session_id,
                    facet.clone(),
                    kind.clone(),
                    after_chunk_index,
                    EXTERNAL_IMPORT_MONITOR_SNAPSHOT_APPLY_CHUNK_BATCH_SIZE,
                )
                .await?;
            if chunks.is_empty() {
                return Err(AppError::Repository(
                    "consumed snapshot chunks are missing".into(),
                ));
            }
            for chunk in chunks {
                after_chunk_index = Some(chunk.chunk_index);
                for (line_index, line) in chunk.payload_ndjson.lines().enumerate() {
                    let line = line.trim();
                    if line.is_empty() {
                        continue;
                    }
                    let mut external_id = None;
                    let mut fallback_id = None;
                    let mut operation = "parse";
                    let mut applied_title = None;
                    let mut persisted_change = false;
                    let mut files = Vec::new(); // fork (P122)
                    let result: AppResult<()> = async {
                        let (matched, path, monitored, has_file, series_entry) = if movie {
                            let entry: ExternalImportMonitorMovieEntry =
                                parse_external_import_monitor_snapshot_line(line)?;
                            external_id = entry.tmdb_id.clone();
                            fallback_id = entry.imdb_id.clone();
                            files = entry.files;
                            (
                                unique_title_match(&primary, entry.tmdb_id.as_deref()).or_else(
                                    || unique_title_match(&imdb, entry.imdb_id.as_deref()),
                                ),
                                entry.path,
                                entry.monitored,
                                entry.has_file,
                                None,
                            )
                        } else {
                            let mut entry: ExternalImportMonitorSeriesEntry =
                                parse_external_import_monitor_snapshot_line(line)?;
                            external_id = entry.tvdb_id.clone();
                            files = std::mem::take(&mut entry.files);
                            (
                                unique_title_match(&primary, entry.tvdb_id.as_deref()),
                                entry.path.clone(),
                                entry.monitored,
                                entry.has_file,
                                Some(entry),
                            )
                        };
                        operation = "match_title";
                        let held = |index: &HashMap<String, Vec<Title>>, id: &Option<String>| {
                            id.as_deref()
                                .is_some_and(|id| index.contains_key(id.trim()))
                        };
                        let matched = match matched {
                            Some(title) => title,
                            // fork (P78): the scan makes titles from files only.
                            None if !held(&primary, &external_id) && !held(&imdb, &fallback_id) => {
                                operation = "create_title";
                                if has_file {
                                    return Err(snapshot_title_refused(
                                        "snapshot title is missing though the arr has files for it",
                                    ));
                                }
                                self.create_fileless_snapshot_title(
                                    actor,
                                    facet,
                                    library_id,
                                    snapshot_title_external_ids(
                                        facet,
                                        external_id.as_deref(),
                                        fallback_id.as_deref(),
                                    ),
                                    path.as_deref(),
                                )
                                .await?
                            }
                            None => {
                                return Err(snapshot_title_refused("snapshot title is ambiguous"));
                            }
                        };
                        // Re-read monitoring so repeated entries see earlier successful writes.
                        operation = "read_title";
                        let title = self
                            .services
                            .catalog
                            .titles
                            .get_by_id(&matched.id)
                            .await?
                            .ok_or_else(|| {
                                AppError::validation_refused(crate::error_reasons::catalog::SNAPSHOT_TITLE_NO_LONGER_EXISTS, "snapshot title no longer exists")
                            })?;
                        let title = applied_title.insert(title);
                        operation = "apply_children";
                        if let Some(entry) = series_entry {
                            self.apply_series_monitor_snapshot_entry(
                                title,
                                &entry,
                                &mut persisted_change,
                            )
                            .await?;
                        }
                        operation = "apply_title";
                        self.apply_monitor_snapshot_title(title, monitored, &mut persisted_change)
                            .await
                    }
                    .await;
                    // Publish after all follow-ups, including successful writes in a
                    // partially failed entry. Consumed snapshots cannot repair these later.
                    if persisted_change && let Some(title) = applied_title {
                        if emitted < MONITOR_APPLY_TITLE_ACTIVITY_LIMIT {
                            emitted += 1;
                            self.emit_title_updated_activity(None, &title).await;
                        }
                        self.runtime.acquisition.target_cache.mark_title(&title.id);
                        self.runtime.acquisition.acquisition_wake.notify_one();
                    }
                    // Found by path, so an entry whose title did not match
                    // still names its files.
                    let named = self.keep_arr_release_names(&files).await;
                    if result.is_ok() && named.is_err() {
                        operation = "keep_release_names";
                    }
                    if let Err(error) = result.and(named) {
                        report.failed_entries += 1;
                        warn!(library_id, facet = facet.as_str(), attempt = session_id,
                            chunk = chunk.chunk_index, line = line_index + 1,
                            external_id = external_id.as_deref(), imdb_id = fallback_id.as_deref(),
                            operation, error = %error, "failed to apply migration monitoring entry");
                    }
                }
                report.unprocessed_chunks = report.unprocessed_chunks.saturating_sub(1);
            }
        }
        Ok(())
    }
}
impl AppUseCase {
    /// fork (P78): the title of an arr entry the scan found no files for,
    /// unmonitored until the caller applies the snapshot's flags. A series is
    /// hydrated here, because those flags need its seasons and episodes and the
    /// snapshot is applied only once.
    ///
    /// Refused unless the disk agrees there is nothing to find: an absent or
    /// empty root is what a vanished mount looks like, and a folder with video
    /// files is a title the scan failed on. Either would be downloaded again.
    async fn create_fileless_snapshot_title(
        &self,
        actor: &User,
        facet: &MediaFacet,
        library_id: &str,
        external_ids: Vec<ExternalId>,
        path: Option<&str>,
    ) -> AppResult<Title> {
        if external_ids.is_empty() {
            return Err(snapshot_title_refused(
                "snapshot title is missing and has no usable id",
            ));
        }
        // `..` resolved first: `<root>/../elsewhere` starts like a path under the root.
        let path = crate::stored_paths::lexically_normalize(std::path::Path::new(
            path.unwrap_or_default().trim(),
        ));
        let path = &*path.to_string_lossy();
        let library = self
            .services
            .catalog
            .libraries
            .get_by_id(library_id)
            .await?;
        let root = library.as_ref().and_then(|library| {
            let root_id = library_root_id_containing_path(library, path)?;
            library.roots.iter().find(|root| root.id == root_id)
        });
        let Some(root) = root else {
            return Err(snapshot_title_refused(
                "snapshot title is missing and its folder is under no root of the library",
            ));
        };
        if crate::library::workflow::library_root_state(std::path::Path::new(&root.path)).await?
            != crate::library::workflow::LibraryRootState::Populated
        {
            return Err(snapshot_title_refused(
                "snapshot title is missing and its library root is absent or empty",
            ));
        }
        if tokio::fs::try_exists(path)
            .await
            .map_err(|error| AppError::Repository(format!("cannot read title folder: {error}")))?
            && !self
                .services
                .library
                .library_scanner
                .scan_directory(path)
                .await?
                .is_empty()
        {
            return Err(snapshot_title_refused(
                "snapshot title is missing though its folder holds video files",
            ));
        }

        // A placeholder: hydration replaces it with the provider's name.
        let name = path
            .rsplit(['/', '\\'])
            .find(|component| !component.is_empty())
            .unwrap_or(path)
            .to_string();
        let title = self
            .create_title_without_hydration_after_library_authorization(
                actor,
                NewTitle {
                    name,
                    facet: facet.clone(),
                    monitored: false,
                    external_ids,
                    root_folder_id: Some(root.id.clone()),
                    ..Default::default()
                },
                library_id.to_string(),
            )
            .await?
            .title;
        if *facet == MediaFacet::Movie {
            self.runtime.catalog.title_hydration_wake.notify_one();
            return Ok(title);
        }
        // ponytail: one gateway call per file-less series; the bulk hydration
        // if an import with hundreds of them is slow.
        self.hydrate_title_single_apq(HydrationTarget {
            title,
            requested_tvdb_id: None,
            requested_movie_ref: None,
            sync_wanted_after_completion: false,
            source: HydrationSource::LibraryScanFull,
        })
        .await
    }

    /// Applies the season/episode/collection side of one series entry and
    /// tracks committed changes even when a later write fails.
    async fn apply_series_monitor_snapshot_entry(
        &self,
        title: &Title,
        entry: &ExternalImportMonitorSeriesEntry,
        persisted_change: &mut bool,
    ) -> AppResult<()> {
        let collections = self
            .services
            .catalog
            .shows
            .list_collections_for_title(&title.id)
            .await?;
        let episodes = self
            .services
            .catalog
            .shows
            .list_episodes_for_title(&title.id)
            .await?;

        let mut season_overrides = HashMap::<String, bool>::new();
        for season in &entry.seasons {
            season_overrides.insert(season.season_number.to_string(), season.monitored);
        }

        let mut episode_overrides_by_tvdb = HashMap::<String, bool>::new();
        let mut episode_overrides_by_number = HashMap::<(String, String), bool>::new();
        for episode in &entry.episodes {
            if let Some(tvdb_id) = episode.tvdb_id.as_deref().map(str::trim)
                && !tvdb_id.is_empty()
            {
                episode_overrides_by_tvdb.insert(tvdb_id.to_string(), episode.monitored);
            }
            episode_overrides_by_number.insert(
                (
                    episode.season_number.to_string(),
                    episode.episode_number.to_string(),
                ),
                episode.monitored,
            );
        }

        let mut collections_with_monitored_episodes = HashSet::new();
        let mut episodes_to_enable = Vec::new();
        let mut episodes_to_disable = Vec::new();
        for episode in &episodes {
            let season_default = episode
                .season_number
                .as_deref()
                .map(str::trim)
                .and_then(|season_number| season_overrides.get(season_number))
                .copied()
                .unwrap_or(entry.monitored);
            let desired = episode
                .tvdb_id
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .and_then(|tvdb_id| episode_overrides_by_tvdb.get(tvdb_id))
                .copied()
                .or_else(|| {
                    let season_number = episode.season_number.as_deref()?.trim();
                    let episode_number = episode.episode_number.as_deref()?.trim();
                    episode_overrides_by_number
                        .get(&(season_number.to_string(), episode_number.to_string()))
                        .copied()
                })
                .unwrap_or(season_default);
            if desired && let Some(collection_id) = episode.collection_id.as_deref() {
                collections_with_monitored_episodes.insert(collection_id.to_string());
            }
            if episode.monitored != desired {
                if desired {
                    episodes_to_enable.push(episode.id.clone());
                } else {
                    episodes_to_disable.push(episode.id.clone());
                }
            }
        }

        let mut collections_to_enable = Vec::new();
        let mut collections_to_disable = Vec::new();
        for collection in &collections {
            let desired = season_overrides
                .get(collection.collection_index.trim())
                .copied()
                .unwrap_or(entry.monitored)
                || collections_with_monitored_episodes.contains(&collection.id);
            if collection.monitored != desired {
                if desired {
                    collections_to_enable.push(collection.id.clone());
                } else {
                    collections_to_disable.push(collection.id.clone());
                }
            }
        }

        if !collections_to_disable.is_empty() {
            self.services
                .catalog
                .shows
                .set_collections_monitored(&collections_to_disable, false)
                .await?;
            *persisted_change = true;
        }
        if !collections_to_enable.is_empty() {
            self.services
                .catalog
                .shows
                .set_collections_monitored(&collections_to_enable, true)
                .await?;
            *persisted_change = true;
        }
        if !episodes_to_disable.is_empty() {
            self.services
                .catalog
                .shows
                .set_episodes_monitored(&episodes_to_disable, false)
                .await?;
            *persisted_change = true;
        }
        if !episodes_to_enable.is_empty() {
            self.services
                .catalog
                .shows
                .set_episodes_monitored(&episodes_to_enable, true)
                .await?;
            *persisted_change = true;
        }

        Ok(())
    }
}
impl AppUseCase {
    pub(crate) async fn has_pending_external_import_monitor_snapshot_for_library(
        &self,
        facet: &MediaFacet,
        library_id: &str,
    ) -> AppResult<bool> {
        let entry_kind = if *facet == MediaFacet::Movie {
            ExternalImportMonitorSnapshotEntryKind::Movie
        } else {
            ExternalImportMonitorSnapshotEntryKind::Series
        };
        let chunks = self
            .services
            .workflow
            .external_import_monitor_snapshots
            .list_external_import_monitor_snapshot_chunk_batch(
                &crate::external_import_monitor_apply_session_id_for_library(library_id),
                facet.clone(),
                entry_kind,
                None,
                1,
            )
            .await?;
        Ok(!chunks.is_empty())
    }

    pub(crate) async fn apply_pending_external_import_monitor_snapshot_for_library(
        &self,
        actor: &User,
        facet: &MediaFacet,
        library_id: &str,
    ) -> AppResult<MonitorSnapshotApplyReport> {
        let _apply_guard = self.acquire_external_import_apply_guard().await;
        let repo = &self.services.workflow.external_import_monitor_snapshots;
        let apply_session_id =
            crate::external_import_monitor_apply_session_id_for_library(library_id);
        // Hex encoding keeps library IDs literal in the repository's LIKE-prefix cleanup.
        let library_key: String = library_id
            .trim()
            .as_bytes()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let consumed_prefix = format!("external-import-monitor-apply-consumed:{library_key}:");
        let mut report = MonitorSnapshotApplyReport::default();
        if let Err(error) = repo
            .delete_external_import_monitor_snapshot_chunks_for_session_prefix(
                &consumed_prefix,
                facet.clone(),
            )
            .await
        {
            report.cleanup_failed = true;
            warn!(library_id, facet = facet.as_str(), operation = "cleanup_consumed",
                error = %error, "failed to clean consumed migration monitoring snapshots");
        }
        let consumed_session_id = format!("{consumed_prefix}{}", uuid::Uuid::new_v4());
        let claimed = match repo
            .claim_external_import_monitor_snapshot(
                &apply_session_id,
                &consumed_session_id,
                facet.clone(),
            )
            .await
        {
            Ok(count) => count,
            Err(error) => {
                warn!(library_id, facet = facet.as_str(), attempt = %consumed_session_id,
                    operation = "claim", error = %error, "failed to consume migration monitoring snapshot");
                return Err(error);
            }
        };
        if claimed == 0 {
            return Ok(report);
        }
        report.claimed = true;
        report.unprocessed_chunks = claimed;
        if let Err(error) = self
            .apply_monitor_snapshot_chunks(
                actor,
                facet,
                &consumed_session_id,
                library_id,
                &mut report,
            )
            .await
        {
            warn!(library_id, facet = facet.as_str(), attempt = %consumed_session_id,
                operation = "enumerate", unprocessed_chunks = report.unprocessed_chunks,
                error = %error, "could not finish reading consumed migration monitoring snapshot");
        }
        // Once claimed, every error path comes here. Cancellation/crashes leave inert rows.
        if let Err(error) = repo
            .delete_external_import_monitor_snapshot_chunks(&consumed_session_id, facet.clone())
            .await
        {
            report.cleanup_failed = true;
            warn!(library_id, facet = facet.as_str(), attempt = %consumed_session_id,
                operation = "cleanup", error = %error, "failed to delete consumed migration monitoring snapshot");
        }
        Ok(report)
    }
}
impl AppUseCase {
    /// Canonical owner for collection monitoring orchestration. Dedicated
    /// monitor mutations and generic collection updates must both delegate here
    /// so propagation and immediate acquisition behavior cannot drift.
    // fork (P69): crate-visible for a request's season top-up.
    pub(crate) async fn apply_collection_monitoring_change(
        &self,
        actor: impl Into<DomainEventActor>,
        collection_id: &str,
        monitored: bool,
        propagate_to_episodes: bool,
        sync_title_if_already_monitored: bool,
    ) -> AppResult<Collection> {
        let current_collection = self
            .services
            .catalog
            .shows
            .get_collection_by_id(collection_id)
            .await?
            .ok_or_else(|| AppError::not_found_reason(crate::error_reasons::catalog::COLLECTION_NOT_FOUND, format!("collection {}", collection_id)))?;
        let collection_changed = current_collection.monitored != monitored;
        let episode_propagation_changed = if propagate_to_episodes {
            self.services
                .catalog
                .shows
                .list_episodes_for_collection(collection_id)
                .await?
                .iter()
                .any(|episode| episode.monitored != monitored)
        } else {
            false
        };
        let effective_collection_change = collection_changed || episode_propagation_changed;
        let collection = if effective_collection_change {
            self.persist_collection_monitoring(collection_id, monitored, propagate_to_episodes)
                .await?
        } else {
            current_collection
        };
        let mut title_changed = false;
        let mut final_title = None;

        if monitored {
            let title = self
                .services
                .catalog
                .titles
                .get_by_id(&collection.title_id)
                .await?
                .ok_or_else(|| AppError::not_found_reason(crate::error_reasons::catalog::TITLE_NOT_FOUND, format!("title {}", collection.title_id)))?;

            if !title.monitored {
                final_title = Some(self.persist_title_monitoring(&title.id, true).await?);
                title_changed = true;
                tracing::info!(
                    title_id = %title.id,
                    title_name = %title.name,
                    "auto-monitored title because a collection was monitored"
                );
            } else {
                if effective_collection_change && sync_title_if_already_monitored {
                    self.sync_title_for_immediate_acquisition(&title).await;
                }
                final_title = Some(title);
            }
        }

        if (effective_collection_change || title_changed) && final_title.is_none() {
            final_title = self
                .services
                .catalog
                .titles
                .get_by_id(&collection.title_id)
                .await?;
        }

        if let Some(title) = final_title {
            self.emit_title_updated_activity(actor, &title).await;
        }

        Ok(collection)
    }
}
impl AppUseCase {
    /// Canonical owner for episode monitoring orchestration. Dedicated monitor
    /// mutations and generic episode updates must both delegate here so parent
    /// propagation and immediate acquisition behavior stay single-sourced.
    async fn apply_episode_monitoring_change(
        &self,
        actor: impl Into<DomainEventActor>,
        episode_id: &str,
        monitored: bool,
        sync_title_if_already_monitored: bool,
    ) -> AppResult<Episode> {
        let current_episode = self
            .services
            .catalog
            .shows
            .get_episode_by_id(episode_id)
            .await?
            .ok_or_else(|| AppError::not_found_reason(crate::error_reasons::catalog::EPISODE_NOT_FOUND, format!("episode {}", episode_id)))?;
        let episode_changed = current_episode.monitored != monitored;
        let episode = if episode_changed {
            self.persist_episode_monitoring(episode_id, monitored)
                .await?
        } else {
            current_episode
        };
        let mut collection_changed = false;
        let mut title_changed = false;
        let mut final_title = None;

        if monitored {
            if let Some(collection_id) = episode.collection_id.as_deref() {
                let collection = self
                    .services
                    .catalog
                    .shows
                    .get_collection_by_id(collection_id)
                    .await?
                    .ok_or_else(|| AppError::not_found_reason(crate::error_reasons::catalog::COLLECTION_NOT_FOUND, format!("collection {}", collection_id)))?;

                if !collection.monitored {
                    self.persist_collection_monitoring(collection_id, true, false)
                        .await?;
                    collection_changed = true;
                    tracing::info!(
                        collection_id = %collection_id,
                        "auto-monitored collection because an episode was monitored"
                    );
                }
            }

            let title = self
                .services
                .catalog
                .titles
                .get_by_id(&episode.title_id)
                .await?
                .ok_or_else(|| AppError::not_found_reason(crate::error_reasons::catalog::TITLE_NOT_FOUND, format!("title {}", episode.title_id)))?;

            if !title.monitored {
                final_title = Some(self.persist_title_monitoring(&title.id, true).await?);
                title_changed = true;
                tracing::info!(
                    title_id = %title.id,
                    title_name = %title.name,
                    "auto-monitored title because an episode was monitored"
                );
            } else {
                if (episode_changed || collection_changed) && sync_title_if_already_monitored {
                    self.sync_title_for_immediate_acquisition(&title).await;
                }
                final_title = Some(title);
            }
        }

        if (episode_changed || collection_changed || title_changed) && final_title.is_none() {
            final_title = self
                .services
                .catalog
                .titles
                .get_by_id(&episode.title_id)
                .await?;
        }

        if let Some(title) = final_title {
            self.emit_title_updated_activity(actor, &title).await;
        }

        Ok(episode)
    }
}
impl AppUseCase {
    pub async fn set_series_movie_monitored(
        &self,
        actor: &User,
        series_movie_link_id: &str,
        monitored: bool,
    ) -> AppResult<SeriesMovieLink> {
        let mut link = self
            .services
            .catalog
            .shows
            .get_series_movie_link_by_id(series_movie_link_id)
            .await?
            .ok_or_else(|| AppError::not_found_reason(crate::error_reasons::catalog::SERIES_MOVIE_NOT_FOUND, format!("series movie {}", series_movie_link_id)))?;
        let title = self
            .services
            .catalog
            .titles
            .get_by_id(&link.series_title_id)
            .await?
            .ok_or_else(|| AppError::not_found_reason(crate::error_reasons::catalog::TITLE_NOT_FOUND, format!("title {}", link.series_title_id)))?;
        self.require_library_permission(
            actor,
            &title.library_id,
            scryer_domain::LibraryPermission::ManageTitles,
        )
        .await?;

        let _location_guard = self
            .acquire_location_title_mutation(
                &crate::location::ownership_guard::SERIES_MOVIE_MONITOR_EDIT_ENTRY,
                &link.series_title_id,
            )
            .await?;
        link.monitored = monitored;
        link.monitoring_override = Some(monitored);
        let link = self
            .services
            .catalog
            .shows
            .upsert_series_movie_link(link)
            .await?;
        self.runtime
            .acquisition
            .target_cache
            .mark_title(&link.series_title_id);
        let mut final_title = Some(title);

        if monitored {
            if let Some(existing_title) = final_title.as_ref() {
                if !existing_title.monitored {
                    final_title = Some(
                        self.persist_title_monitoring(&existing_title.id, true)
                            .await?,
                    );
                } else {
                    self.sync_title_for_immediate_acquisition(existing_title)
                        .await;
                }
            }
        } else if let Err(err) = self
            .services
            .workflow
            .acquisition_scope_states
            .delete_acquisition_scope_states_for_series_movie_link(&link.id)
            .await
        {
            warn!(
                series_movie_link_id = link.id.as_str(),
                error = %err,
                "failed to delete wanted items after disabling series movie monitoring"
            );
        }

        if let Some(title) = final_title {
            self.emit_title_updated_activity(actor, &title).await;
        }

        Ok(link)
    }
}
impl AppUseCase {
    pub async fn set_title_monitored(
        &self,
        actor: &User,
        id: &str,
        monitored: bool,
    ) -> AppResult<Title> {
        let library_id = self
            .services
            .catalog
            .libraries
            .title_library_id(id)
            .await?
            .ok_or_else(|| AppError::not_found_reason(crate::error_reasons::catalog::TITLE_NOT_FOUND, format!("title {id}")))?;
        self.require_library_permission(
            actor,
            &library_id,
            scryer_domain::LibraryPermission::ManageTitles,
        )
        .await?;

        let _location_guard = self
            .acquire_location_title_mutation(
                &crate::location::ownership_guard::TITLE_MONITOR_EDIT_ENTRY,
                id,
            )
            .await?;
        self.apply_title_monitoring_change(actor, id, monitored)
            .await
    }
}
impl AppUseCase {
    pub async fn set_collection_monitored(
        &self,
        actor: &User,
        collection_id: &str,
        monitored: bool,
    ) -> AppResult<Collection> {
        let collection = self
            .services
            .catalog
            .shows
            .get_collection_by_id(collection_id)
            .await?
            .ok_or_else(|| AppError::not_found_reason(crate::error_reasons::catalog::COLLECTION_NOT_FOUND, format!("collection {}", collection_id)))?;
        let library_id = self
            .services
            .catalog
            .libraries
            .title_library_id(&collection.title_id)
            .await?
            .ok_or_else(|| AppError::not_found_reason(crate::error_reasons::catalog::TITLE_NOT_FOUND, format!("title {}", collection.title_id)))?;
        self.require_library_permission(
            actor,
            &library_id,
            scryer_domain::LibraryPermission::ManageTitles,
        )
        .await?;

        let _location_guard = self
            .acquire_location_title_mutation(
                &crate::location::ownership_guard::COLLECTION_MONITOR_EDIT_ENTRY,
                &collection.title_id,
            )
            .await?;
        let collection = self
            .apply_collection_monitoring_change(actor, collection_id, monitored, true, true)
            .await?;
        Ok(collection)
    }
}
impl AppUseCase {
    pub async fn set_episode_monitored(
        &self,
        actor: &User,
        episode_id: &str,
        monitored: bool,
    ) -> AppResult<Episode> {
        let episode = self
            .services
            .catalog
            .shows
            .get_episode_by_id(episode_id)
            .await?
            .ok_or_else(|| AppError::not_found_reason(crate::error_reasons::catalog::EPISODE_NOT_FOUND, format!("episode {}", episode_id)))?;
        let library_id = self
            .services
            .catalog
            .libraries
            .title_library_id(&episode.title_id)
            .await?
            .ok_or_else(|| AppError::not_found_reason(crate::error_reasons::catalog::TITLE_NOT_FOUND, format!("title {}", episode.title_id)))?;
        self.require_library_permission(
            actor,
            &library_id,
            scryer_domain::LibraryPermission::ManageTitles,
        )
        .await?;

        let _location_guard = self
            .acquire_location_title_mutation(
                &crate::location::ownership_guard::EPISODE_MONITOR_EDIT_ENTRY,
                &episode.title_id,
            )
            .await?;
        let episode = self
            .apply_episode_monitoring_change(actor, episode_id, monitored, true)
            .await?;
        Ok(episode)
    }
}
impl AppUseCase {
    #[expect(
        clippy::too_many_arguments,
        reason = "collection updates keep each mutable field explicit for callers and validation"
    )]
    pub async fn update_collection(
        &self,
        actor: &User,
        collection_id: String,
        collection_type: Option<String>,
        collection_index: Option<String>,
        label: Option<String>,
        ordered_path: Option<String>,
        first_episode_number: Option<String>,
        last_episode_number: Option<String>,
        monitored: Option<bool>,
    ) -> AppResult<Collection> {
        self.require_collection_permission(
            actor,
            &collection_id,
            scryer_domain::LibraryPermission::ManageTitles,
        )
        .await?;

        let collection = self
            .services
            .catalog
            .shows
            .get_collection_by_id(&collection_id)
            .await?
            .ok_or_else(|| AppError::not_found_reason(crate::error_reasons::catalog::COLLECTION_NOT_FOUND, format!("collection {collection_id}")))?;
        let _location_guard = self
            .acquire_location_title_mutation(
                &crate::location::ownership_guard::COLLECTION_EDIT_ENTRY,
                &collection.title_id,
            )
            .await?;
        if let Some(raw) = &collection_type
            && raw.trim().is_empty()
        {
            return Err(AppError::validation_refused(crate::error_reasons::catalog::COLLECTION_TYPE_REQUIRED, "collection type cannot be empty"));
        }
        let parsed_type = collection_type
            .map(|raw| {
                CollectionType::parse(raw.trim().to_lowercase().as_str()).ok_or_else(|| {
                    AppError::validation_refused(crate::error_reasons::catalog::COLLECTION_TYPE_UNKNOWN, format!("unknown collection type: {}", raw))
                })
            })
            .transpose()?;

        if let Some(raw) = &collection_index
            && raw.trim().is_empty()
        {
            return Err(AppError::validation_refused(crate::error_reasons::catalog::COLLECTION_INDEX_REQUIRED, "collection index cannot be empty"));
        }

        let update = CollectionUpdate {
            collection_type: parsed_type,
            collection_index: collection_index.map(|value| value.trim().to_string()),
            label: normalize_show_text_opt(label),
            ordered_path: normalize_show_text_opt(ordered_path),
            clear_ordered_path: false,
            first_episode_number: normalize_show_text_opt(first_episode_number),
            last_episode_number: normalize_show_text_opt(last_episode_number),
            monitored,
        };
        if !update.has_changes() {
            return Err(AppError::validation_refused(crate::error_reasons::catalog::COLLECTION_FIELD_REQUIRED, "at least one collection field must be provided"));
        }

        let has_non_monitor_updates = update.has_non_monitor_changes();
        let monitored = update.monitored;

        let mut collection = if has_non_monitor_updates {
            let mut repo_update = update.clone();
            repo_update.monitored = None;
            Some(
                self.services
                    .catalog
                    .shows
                    .update_collection(&collection_id, repo_update)
                    .await?,
            )
        } else {
            None
        };

        if let Some(monitored) = monitored {
            collection = Some(
                self.apply_collection_monitoring_change(
                    actor,
                    &collection_id,
                    monitored,
                    true,
                    true,
                )
                .await?,
            );
        }

        let collection = collection.ok_or_else(|| {
            AppError::validation_refused(crate::error_reasons::catalog::COLLECTION_FIELD_REQUIRED, "at least one collection field must be provided")
        })?;

        Ok(collection)
    }
}
impl AppUseCase {
    #[expect(
        clippy::too_many_arguments,
        reason = "episode updates keep each mutable field explicit for validation and auditing"
    )]
    pub async fn update_episode(
        &self,
        actor: &User,
        episode_id: String,
        episode_type: Option<String>,
        episode_number: Option<String>,
        season_number: Option<String>,
        episode_label: Option<String>,
        title: Option<String>,
        air_date: Option<String>,
        duration_seconds: Option<i64>,
        has_multi_audio: Option<bool>,
        has_subtitle: Option<bool>,
        monitored: Option<bool>,
        collection_id: Option<String>,
        overview: Option<String>,
    ) -> AppResult<Episode> {
        self.require_episode_permission(
            actor,
            &episode_id,
            scryer_domain::LibraryPermission::ManageTitles,
        )
        .await?;

        let episode = self
            .services
            .catalog
            .shows
            .get_episode_by_id(&episode_id)
            .await?
            .ok_or_else(|| AppError::not_found_reason(crate::error_reasons::catalog::EPISODE_NOT_FOUND, format!("episode {episode_id}")))?;
        let _location_guard = self
            .acquire_location_title_mutation(
                &crate::location::ownership_guard::EPISODE_EDIT_ENTRY,
                &episode.title_id,
            )
            .await?;
        if let Some(raw) = &episode_type
            && raw.trim().is_empty()
        {
            return Err(AppError::validation_refused(crate::error_reasons::catalog::EPISODE_TYPE_REQUIRED, "episode type cannot be empty"));
        }

        let parsed_episode_type = episode_type
            .map(|value| {
                scryer_domain::EpisodeType::parse(value.trim().to_lowercase().as_str())
                    .ok_or_else(|| AppError::validation_refused(crate::error_reasons::catalog::EPISODE_TYPE_UNKNOWN, format!("unknown episode type: {}", value)))
            })
            .transpose()?;

        let update = EpisodeUpdate {
            episode_type: parsed_episode_type,
            episode_number: normalize_show_text_opt(episode_number),
            season_number: normalize_show_text_opt(season_number),
            episode_label: normalize_show_text_opt(episode_label).map(Some),
            title: normalize_show_text_opt(title).map(Some),
            air_date: normalize_show_text_opt(air_date).map(Some),
            duration_seconds,
            has_multi_audio,
            has_subtitle,
            monitored,
            collection_id,
            overview: overview.map(Some),
            ..Default::default()
        };
        if !update.has_changes() {
            return Err(AppError::validation_refused(crate::error_reasons::catalog::EPISODE_FIELD_REQUIRED, "at least one episode field must be provided"));
        }

        let has_non_monitor_updates = update.has_non_monitor_changes();
        let monitored = update.monitored;

        let mut episode = if has_non_monitor_updates {
            let mut repo_update = update.clone();
            repo_update.monitored = None;
            Some(
                self.services
                    .catalog
                    .shows
                    .update_episode(&episode_id, repo_update)
                    .await?,
            )
        } else {
            None
        };

        if let Some(monitored) = monitored {
            episode = Some(
                self.apply_episode_monitoring_change(actor, &episode_id, monitored, true)
                    .await?,
            );
        }

        let episode = episode.ok_or_else(|| {
            AppError::validation_refused(crate::error_reasons::catalog::EPISODE_FIELD_REQUIRED, "at least one episode field must be provided")
        })?;

        Ok(episode)
    }
}
/// Extract the monitor type from title tags (e.g. "scryer:monitor-type:none").
/// Defaults to "allEpisodes" when no tag is present for backward compatibility.
// fork: parity net seam (tests/parity_scan/priv_scan.rs)
pub fn extract_monitor_type(tags: &[String]) -> String {
    // Tags are lowercased by normalize_tag(), so values like "futureEpisodes"
    // become "futureepisodes". We return the lowercased value.
    for tag in tags {
        if let Some(value) = tag.strip_prefix("scryer:monitor-type:") {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    "allepisodes".to_string()
}
/// The monitor type stored on a title, or `None` when it has none.
fn stored_monitor_type(tags: &[String]) -> Option<&str> {
    tags.iter()
        .filter_map(|tag| tag.strip_prefix("scryer:monitor-type:"))
        .map(str::trim)
        .find(|value| !value.is_empty())
}
/// Determine whether an individual episode should be monitored based on
/// the user's monitor type selection and the episode's air date.
///
/// NOTE: All values are lowercase because tags go through `normalize_tag`
/// which calls `.to_lowercase()`. The frontend sends camelCase values like
/// "futureEpisodes" which become "futureepisodes" after normalization.
// fork: parity net seam (tests/parity_requests/requests.rs)
pub fn should_monitor_season(
    monitor_type: &str,
    season_number: i32,
    monitor_specials: bool,
    monitor_selection: Option<&MonitorSelection>,
) -> bool {
    if monitor_type == MONITOR_TYPE_ADVANCED {
        // Everything the user did not pick is unmonitored, specials included:
        // under advanced the selection list replaces the monitor-specials rule.
        // Seasons that only appear in a later metadata refresh are absent from
        // the stored selection and are therefore created unmonitored.
        return monitor_selection.is_some_and(|selection| selection.monitors_season(season_number));
    }

    if season_number == 0 {
        return monitor_specials;
    }

    monitor_type != "none" && monitor_type != "unmonitored"
}
/// fork (P36c): under advanced, a refresh that adds non-zero seasons numbered above
/// every known season monitors them (Sonarr monitorNewItems=all, fixed per D72).
/// `None` on first hydration (`known` empty) or when nothing was added.
// fork: parity net seam (tests/parity_requests/priv_requests_config.rs)
pub fn monitor_selection_with_new_seasons(
    selection: Option<&MonitorSelection>,
    known: &std::collections::BTreeSet<i32>,
    refreshed: impl IntoIterator<Item = i32>,
) -> Option<MonitorSelection> {
    let max_known = *known.iter().next_back()?;
    let mut extended = selection.cloned().unwrap_or_default();
    let before = extended.seasons.len();
    for number in refreshed {
        if number > 0 && number > max_known && !known.contains(&number) {
            extended.seasons.push(number);
        }
    }
    (extended.seasons.len() != before).then(|| extended.normalized())
}

fn should_monitor_episode(
    monitor_type: &str,
    season_number: i32,
    air_date: Option<&str>,
    today: &str,
    monitor_specials: bool,
    monitor_selection: Option<&MonitorSelection>,
) -> bool {
    if monitor_type == MONITOR_TYPE_ADVANCED {
        // Every episode of a selected season is monitored regardless of air
        // date; filler/recap policies are applied by the caller.
        return monitor_selection.is_some_and(|selection| selection.monitors_season(season_number));
    }

    if season_number == 0 {
        return monitor_specials;
    }

    match monitor_type {
        "none" | "unmonitored" => false,
        "allepisodes" | "monitored" => true,
        "futureepisodes" => {
            // Monitor only episodes that haven't aired yet
            match air_date {
                Some(date) if !date.is_empty() => date >= today,
                _ => true, // no air date = assume future
            }
        }
        "missingandfutureepisodes" => {
            // Monitor episodes that haven't aired or are missing (not on disk).
            // At add time, no episodes are on disk yet, so all are "missing" — monitor all.
            true
        }
        _ => true,
    }
}

impl AppUseCase {
    /// Whether `title` monitors its specials: its own setting, else the
    /// anime library setting. Series specials stay unmonitored by default.
    pub(crate) async fn resolve_title_monitor_specials(&self, title: &Title) -> bool {
        if title.facet != MediaFacet::Movie
            && let Some(per_title) = extract_tag_bool(&title.tags, "scryer:monitor-specials:")
        {
            per_title
        } else if title.facet == MediaFacet::Anime {
            self.resolve_library_bool_setting(
                "anime.monitor_specials",
                Some(&title.library_id),
                Some(title.facet.as_str()),
                false,
            )
            .await
            .unwrap_or(false)
        } else {
            false
        }
    }

    /// fork (P63): the anime filler and recap skips, resolved as hydration does
    /// (collections.rs): the title's own policy, else the library setting.
    async fn resolve_title_episode_skips(&self, title: &Title) -> (bool, bool) {
        if title.facet != MediaFacet::Anime {
            return (false, false);
        }
        let mut skips = [false, false];
        for (slot, (prefix, key, skip)) in [
            ("scryer:filler-policy:", "anime.filler_policy", "skip_filler"),
            ("scryer:recap-policy:", "anime.recap_policy", "skip_recap"),
        ]
        .into_iter()
        .enumerate()
        {
            let effective = match extract_tag_string(&title.tags, prefix) {
                Some(value) => value.to_string(),
                None => self
                    .resolve_library_string_setting(
                        key,
                        Some(&title.library_id),
                        Some(title.facet.as_str()),
                        "download_all",
                    )
                    .await
                    .unwrap_or_else(|_| "download_all".to_string()),
            };
            skips[slot] = effective == skip;
        }
        (skips[0], skips[1])
    }

    /// Applies a series or anime title's monitor type to the seasons, episodes
    /// and series movies it already has, the way a new title is monitored when
    /// it is added: the same season and episode rules, the advanced selection,
    /// the specials setting and the filler and recap policies. Under missing
    /// and future episodes, an aired episode that already has a file is left
    /// unmonitored.
    ///
    /// It runs only on an explicit change: when the title's stored monitor
    /// type now differs from the one in `previous_tags` (a title that had
    /// none and now has one counts), or when the title is on
    /// advanced monitoring and the edit supplied a selection. An edit that
    /// leaves the policy alone keeps every per-episode choice.
    ///
    /// Monitoring an episode monitors its title. Changing the policy never
    /// unmonitors the title itself. A movie title has nothing to apply.
    pub async fn apply_title_monitor_type_change(
        &self,
        actor: &User,
        title_id: &str,
        previous_tags: &[String],
        selection_supplied: bool,
    ) -> AppResult<Title> {
        let title = self
            .services
            .catalog
            .titles
            .get_by_id(title_id)
            .await?
            .ok_or_else(|| {
                AppError::not_found_reason(
                    crate::error_reasons::catalog::TITLE_NOT_FOUND,
                    format!("title {title_id}"),
                )
            })?;
        self.require_library_permission(
            actor,
            &title.library_id,
            scryer_domain::LibraryPermission::ManageTitles,
        )
        .await?;
        let monitor_type = extract_monitor_type(&title.tags);
        // Compare what is stored, not the default it reads as: a title saved
        // before it carried a monitor type gets one now, and that is a change.
        let explicit_change = stored_monitor_type(&title.tags)
            != stored_monitor_type(previous_tags)
            || (monitor_type == MONITOR_TYPE_ADVANCED && selection_supplied);
        if title.facet == MediaFacet::Movie || !explicit_change {
            return Ok(title);
        }
        let _location_guard = self
            .acquire_location_title_mutation(
                &crate::location::ownership_guard::TITLE_MONITOR_TYPE_APPLY_ENTRY,
                title_id,
            )
            .await?;

        let monitor_selection = self.load_advanced_monitor_selection(&title).await?;
        let monitor_specials = self.resolve_title_monitor_specials(&title).await;
        // fork (P63): no EpisodeSkipPolicy here; resolve filler/recap skips inline.
        let (skip_filler, skip_recap) = self.resolve_title_episode_skips(&title).await;
        let shows = &self.services.catalog.shows;
        let collections = shows.list_collections_for_title(&title.id).await?;
        let episodes = shows.list_episodes_for_title(&title.id).await?;
        let today = Utc::now().format("%Y-%m-%d").to_string();
        let has_aired = |episode: &Episode| {
            episode
                .air_date
                .as_deref()
                .is_some_and(|date| !date.is_empty() && date < today.as_str())
        };

        let episode_ids_with_files: HashSet<String> =
            if monitor_type == "missingandfutureepisodes" && !episodes.is_empty() {
                let episode_ids = episodes
                    .iter()
                    .map(|episode| episode.id.clone())
                    .collect::<Vec<_>>();
                self.services
                    .library
                    .media_files
                    .list_live_media_files_for_episode_ids(&title.id, &episode_ids)
                    .await?
                    .into_iter()
                    .flat_map(|file| file.episode_ids)
                    .collect()
            } else {
                HashSet::new()
            };

        let mut seasons_with_episodes = HashSet::new();
        let mut episodes_to_enable = Vec::new();
        let mut episodes_to_disable = Vec::new();
        for episode in &episodes {
            let numbers = episode
                .season_number
                .as_deref()
                .and_then(|value| value.trim().parse::<i32>().ok())
                .zip(
                    episode
                        .episode_number
                        .as_deref()
                        .and_then(|value| value.trim().parse::<i32>().ok()),
                );
            // An episode without a season and episode number is not one any
            // monitor type names, so it keeps its own state.
            let Some((season_number, _episode_number)) = numbers else {
                continue;
            };
            seasons_with_episodes.insert(season_number);
            let desired = !((skip_filler && episode.is_filler) || (skip_recap && episode.is_recap))
                && should_monitor_episode(
                    &monitor_type,
                    season_number,
                    episode.air_date.as_deref(),
                    &today,
                    monitor_specials,
                    monitor_selection.as_ref(),
                )
                && !(monitor_type == "missingandfutureepisodes"
                    && has_aired(episode)
                    && episode_ids_with_files.contains(&episode.id));
            if episode.monitored != desired {
                if desired {
                    episodes_to_enable.push(episode);
                } else {
                    episodes_to_disable.push(episode);
                }
            }
        }

        let mut collections_to_enable = Vec::new();
        let mut collections_to_disable = Vec::new();
        for collection in &collections {
            let season_number = match collection.collection_type {
                CollectionType::Specials => 0,
                CollectionType::Season => match collection.collection_index.trim().parse::<i32>() {
                    Ok(number) => number,
                    Err(_) => continue,
                },
                _ => continue,
            };
            // As at add time, an empty specials season is never monitored.
            let desired = (season_number != 0 || seasons_with_episodes.contains(&0))
                && should_monitor_season(
                    &monitor_type,
                    season_number,
                    monitor_specials,
                    monitor_selection.as_ref(),
                );
            if collection.monitored != desired {
                if desired {
                    collections_to_enable.push(collection.id.clone());
                } else {
                    collections_to_disable.push(collection.id.clone());
                }
            }
        }

        if !collections_to_disable.is_empty() {
            shows
                .set_collections_monitored(&collections_to_disable, false)
                .await?;
        }
        if !collections_to_enable.is_empty() {
            shows
                .set_collections_monitored(&collections_to_enable, true)
                .await?;
        }
        if !episodes_to_disable.is_empty() {
            let ids = episodes_to_disable
                .iter()
                .map(|episode| episode.id.clone())
                .collect::<Vec<_>>();
            shows.set_episodes_monitored(&ids, false).await?;
            // fork (P63): as persist_episode_monitoring does per episode.
            for id in &ids {
                if let Err(err) = self
                    .services
                    .workflow
                    .acquisition_scope_states
                    .delete_acquisition_scope_states_for_episode(id)
                    .await
                {
                    warn!(
                        episode_id = id.as_str(),
                        error = %err,
                        "failed to delete wanted items after disabling episode monitoring"
                    );
                }
            }
        }
        if !episodes_to_enable.is_empty() {
            let ids = episodes_to_enable
                .iter()
                .map(|episode| episode.id.clone())
                .collect::<Vec<_>>();
            shows.set_episodes_monitored(&ids, true).await?;
        }
        let changed = !collections_to_disable.is_empty()
            || !collections_to_enable.is_empty()
            || !episodes_to_disable.is_empty()
            || !episodes_to_enable.is_empty();

        let title = if !episodes_to_enable.is_empty() && !title.monitored {
            tracing::info!(
                title_id = %title.id,
                title_name = %title.name,
                "auto-monitored title because its monitor type monitored episodes"
            );
            // Persisting the title also reconciles its series movies.
            self.persist_title_monitoring(&title.id, true).await?
        } else {
            self.reconcile_series_movie_link_monitoring_for_title(&title)
                .await?;
            if changed {
                self.runtime.acquisition.target_cache.mark_title(&title.id);
                if !collections_to_enable.is_empty() || !episodes_to_enable.is_empty() {
                    self.sync_title_for_immediate_acquisition(&title).await;
                }
            }
            title
        };
        if changed {
            self.emit_title_updated_activity(actor, &title).await;
        }
        Ok(title)
    }

    /// The stored season/series-movie picks, but only when the title actually
    /// uses the `advanced` monitor type. Every other monitor type ignores the
    /// selection entirely.
    pub(crate) async fn load_advanced_monitor_selection(
        &self,
        title: &Title,
    ) -> AppResult<Option<MonitorSelection>> {
        if extract_monitor_type(&title.tags) != MONITOR_TYPE_ADVANCED {
            return Ok(None);
        }
        self.services
            .catalog
            .titles
            .get_title_monitor_selection(&title.id)
            .await
    }

    /// Apply an advanced-monitoring selection change to an existing title.
    /// The update-title path turns options into tags rather than a
    /// `TitleOptionsPatch`, so the selection is applied here against the tags
    /// that were just stored — including the clear that a move away from
    /// `advanced` implies.
    pub async fn set_title_monitor_selection(
        &self,
        actor: &User,
        title_id: &str,
        monitor_selection: Option<Option<MonitorSelection>>,
    ) -> AppResult<()> {
        let title = self
            .services
            .catalog
            .titles
            .get_by_id(title_id)
            .await?
            .ok_or_else(|| AppError::not_found_reason(crate::error_reasons::catalog::TITLE_NOT_FOUND, format!("title {title_id}")))?;
        self.require_library_permission(
            actor,
            &title.library_id,
            scryer_domain::LibraryPermission::ManageTitles,
        )
        .await?;
        let _location_guard = self
            .acquire_location_title_mutation(
                &crate::location::ownership_guard::TITLE_MONITOR_SELECTION_ENTRY,
                title_id,
            )
            .await?;
        self.apply_title_monitor_selection_patch(
            &title,
            &TitleOptionsPatch {
                monitor_selection,
                ..TitleOptionsPatch::default()
            },
        )
        .await
    }

    /// Persist the advanced-monitoring selection carried by a title options
    /// patch. Titles that are not on the `advanced` monitor type never keep a
    /// selection, so a monitor-type change away from advanced clears it.
    pub(crate) async fn apply_title_monitor_selection_patch(
        &self,
        title: &Title,
        options_patch: &TitleOptionsPatch,
    ) -> AppResult<()> {
        if extract_monitor_type(&title.tags) != MONITOR_TYPE_ADVANCED {
            return self
                .services
                .catalog
                .titles
                .replace_title_monitor_selection(&title.id, None)
                .await;
        }
        // `None` preserves whatever is already stored.
        let Some(selection) = options_patch.monitor_selection.clone() else {
            return Ok(());
        };
        self.services
            .catalog
            .titles
            .replace_title_monitor_selection(&title.id, selection)
            .await
    }
}
