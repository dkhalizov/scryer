// fork (P133): the System > k3s page.
impl AppUseCase {
    async fn saved_runtime_tuning(&self) -> AppResult<crate::runtime_tuning::SavedTuning> {
        Ok(self
            .read_setting_json_value::<Option<_>>(crate::runtime_tuning::RUNTIME_TUNING_KEY, None)
            .await?
            .flatten()
            .unwrap_or_default())
    }

    pub async fn runtime_tuning(
        &self,
        actor: &User,
    ) -> AppResult<crate::runtime_tuning::RuntimeTuningSettings> {
        self.require_app_permission(actor, scryer_domain::AppPermission::ManageSystemSettings)
            .await?;
        Ok(crate::runtime_tuning::settings_from(
            &self.saved_runtime_tuning().await?,
        ))
    }

    /// Saves the named settings for the next start; `None` resets one.
    pub async fn update_runtime_tuning(
        &self,
        actor: &User,
        changes: Vec<(String, Option<i64>)>,
    ) -> AppResult<crate::runtime_tuning::RuntimeTuningSettings> {
        use crate::runtime_tuning::{RUNTIME_TUNING_KEY, apply_changes, process_environment};
        self.require_app_permission(actor, scryer_domain::AppPermission::ManageSystemSettings)
            .await?;
        let _guard = self.runtime.security.service_settings_lock.lock().await;
        let saved = self.saved_runtime_tuning().await?;
        let next = apply_changes(saved.clone(), changes, process_environment)?;
        if next != saved {
            self.upsert_system_setting_json(RUNTIME_TUNING_KEY, &next, Some(actor.id.clone()))
                .await?;
            self.emit_settings_saved(
                actor,
                "runtime_tuning",
                None,
                vec![RUNTIME_TUNING_KEY.to_string()],
            )
            .await;
        }
        Ok(crate::runtime_tuning::settings_from(&next))
    }

    /// Restarts Scryer so the saved settings take effect.
    pub async fn restart_scryer(&self, actor: &User) -> AppResult<()> {
        self.require_app_permission(actor, scryer_domain::AppPermission::ManageSystemSettings)
            .await?;
        crate::runtime_tuning::restart_process()
    }
}
