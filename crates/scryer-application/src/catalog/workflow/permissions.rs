impl AppUseCase {
    pub(crate) async fn require_title_permission(
        &self,
        actor: &User,
        title_id: &str,
        permission: scryer_domain::LibraryPermission,
    ) -> AppResult<Title> {
        let title = self
            .services
            .catalog
            .titles
            .get_by_id(title_id)
            .await?
            .ok_or_else(|| AppError::not_found_reason(crate::error_reasons::catalog::TITLE_NOT_FOUND, format!("title {title_id}")))?;
        self.require_library_permission(actor, &title.library_id, permission)
            .await?;
        Ok(title)
    }
}
/// fork (P141): the titles one request found its actor may view.
///
/// The loaders behind a page of titles each ask about the same titles, and
/// every one of them read the libraries and the title rows again for it.
pub(crate) struct ViewableTitles {
    actor: User,
    title_ids: tokio::sync::Mutex<HashSet<String>>,
}

impl AppUseCase {
    /// A handle for the loaders of one request made by `actor`. It checks
    /// `View` on a title once, so it must not outlive the request.
    pub fn for_request_loaders(&self, actor: &User) -> Self {
        Self {
            viewable_titles: Some(Arc::new(ViewableTitles {
                actor: actor.clone(),
                title_ids: Default::default(),
            })),
            ..self.clone()
        }
    }

    /// The titles of `title_ids` on whose library the actor holds
    /// `permission`, in the given order.
    pub(crate) async fn filter_title_ids_for_permission(
        &self,
        actor: &User,
        title_ids: &[String],
        permission: scryer_domain::LibraryPermission,
    ) -> AppResult<Vec<String>> {
        let viewable = self.viewable_titles.as_ref().filter(|viewable| {
            permission == scryer_domain::LibraryPermission::View && viewable.actor == *actor
        });
        let Some(viewable) = viewable else {
            return self
                .read_title_ids_with_permission(actor, title_ids, permission)
                .await;
        };
        // Held over the read: loaders that start together wait for the first.
        let mut known = viewable.title_ids.lock().await;
        let unknown = title_ids
            .iter()
            .filter(|title_id| !known.contains(*title_id))
            .cloned()
            .collect::<Vec<_>>();
        if !unknown.is_empty() {
            known.extend(
                self.read_title_ids_with_permission(actor, &unknown, permission)
                    .await?,
            );
        }
        Ok(title_ids
            .iter()
            .filter(|title_id| known.contains(*title_id))
            .cloned()
            .collect())
    }

    async fn read_title_ids_with_permission(
        &self,
        actor: &User,
        title_ids: &[String],
        permission: scryer_domain::LibraryPermission,
    ) -> AppResult<Vec<String>> {
        let allowed_library_ids = self
            .authorized_library_ids(actor, None, permission)
            .await?
            .into_iter()
            .collect::<HashSet<_>>();
        if allowed_library_ids.is_empty() {
            return Ok(Vec::new());
        }

        let library_by_title = self
            .services
            .catalog
            .titles
            .list_library_ids_for_titles(title_ids)
            .await?
            .into_iter()
            .collect::<HashMap<_, _>>();

        let mut visible = Vec::with_capacity(title_ids.len());
        for title_id in title_ids {
            if let Some(library_id) = library_by_title.get(title_id)
                && allowed_library_ids.contains(library_id)
            {
                visible.push(title_id.clone());
            }
        }
        Ok(visible)
    }
}
impl AppUseCase {
    async fn require_collection_permission(
        &self,
        actor: &User,
        collection_id: &str,
        permission: scryer_domain::LibraryPermission,
    ) -> AppResult<Collection> {
        let collection = self
            .services
            .catalog
            .shows
            .get_collection_by_id(collection_id)
            .await?
            .ok_or_else(|| AppError::not_found_reason(crate::error_reasons::catalog::COLLECTION_NOT_FOUND, format!("collection {collection_id}")))?;
        self.require_title_permission(actor, &collection.title_id, permission)
            .await?;
        Ok(collection)
    }
}
impl AppUseCase {
    async fn require_episode_permission(
        &self,
        actor: &User,
        episode_id: &str,
        permission: scryer_domain::LibraryPermission,
    ) -> AppResult<Episode> {
        let episode = self
            .services
            .catalog
            .shows
            .get_episode_by_id(episode_id)
            .await?
            .ok_or_else(|| AppError::not_found_reason(crate::error_reasons::catalog::EPISODE_NOT_FOUND, format!("episode {episode_id}")))?;
        self.require_title_permission(actor, &episode.title_id, permission)
            .await?;
        Ok(episode)
    }
}
