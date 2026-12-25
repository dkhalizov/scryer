// fork (P104): the plugins we run ship inside the binary and are seeded at
// startup as Official catalog-style installs, so a fresh instance never takes
// whatever the catalog publishes that day (D152).
const VENDORED_PLUGIN_PUBLISHER: &str = "scryer-media";
const VENDORED_PLUGIN_SOURCE_PREFIX: &str = "vendored:";
const VENDORED_PLUGIN_SOURCE_REPO: &str = "https://github.com/scryer-media/scryer-plugins";

impl AppUseCase {
    /// Seeds each vendored artifact (zstd WASM, description) unless an
    /// installed first-party row already holds exactly that WASM and its
    /// payload. A different version or artifact is replaced in place, so the
    /// row keeps its id, enabled flag and settings. Runs before the boot load,
    /// which puts the rows into service.
    ///
    /// One artifact that fails to seed is logged and the rest still seed.
    pub async fn seed_vendored_plugins(&self, artifacts: &[(&[u8], &str)]) -> AppResult<()> {
        for (wasm_zstd, description) in artifacts {
            if let Err(error) = self.seed_vendored_plugin(wasm_zstd, description).await {
                tracing::error!(%error, "failed to seed a vendored plugin");
            }
        }
        Ok(())
    }

    async fn seed_vendored_plugin(&self, wasm_zstd: &[u8], description: &str) -> AppResult<()> {
        let repo = &self.services.customization.plugin_installations;
        let wasm = decompress_zstd(
            wasm_zstd.to_vec(),
            MANUAL_PLUGIN_WASM_OUTPUT_LIMIT,
            "vendored plugin WASM",
        )
        .await?;
        let (wasm_digest_algo, wasm_digest) = parse_digest_string(&blake3_digest(&wasm))?;
        for installation in repo.list_plugin_installations().await? {
            if installation.wasm_digest.as_deref() == Some(wasm_digest.as_str())
                && installation_is_first_party(&installation)
                && repo
                    .get_plugin_installation_wasm_payload(&installation.plugin_id)
                    .await?
                    .is_some()
            {
                return Ok(());
            }
        }

        let descriptor_loader = self.services.customization.plugin_descriptor_loader.clone();
        let (wasm, descriptor) = tokio::task::spawn_blocking(move || {
            let descriptor = descriptor_loader.load_descriptor_from_wasm_bytes(&wasm)?;
            Ok::<_, AppError>((wasm, descriptor))
        })
        .await
        .map_err(|error| {
            AppError::Repository(format!("plugin descriptor loading task failed: {error}"))
        })??;
        let plugin_id = descriptor.id.clone();
        let version = descriptor.version.clone();
        let source_url = format!("{VENDORED_PLUGIN_SOURCE_PREFIX}{plugin_id}@{version}");
        let prepared = PreparedCatalogPluginInstall {
            plugin_id: plugin_id.clone(),
            expected_plugin_type: descriptor.plugin_type().to_string(),
            expected_provider_type: descriptor.provider_type().to_string(),
            release: DownloadedPluginReleaseContract {
                version: version.clone(),
                sdk_version: None,
                sdk_constraint: plugin_descriptor_sdk_constraint(&descriptor),
                scryer_constraint: None,
            },
            scryer_constraint: None,
            source_kind: PluginSourceKind::Downloaded,
            support_tier: PluginSupportTier::Official,
            persisted_wasm_bytes: wasm_zstd.to_vec(),
            runtime_wasm_bytes: wasm,
            runtime_first_party: true,
            wasm_encoding: PluginWasmEncoding::Zstd,
            wasm_digest_algo,
            source_url: source_url.clone(),
            publisher: VENDORED_PLUGIN_PUBLISHER.to_string(),
            docs_url: String::new(),
            source_repo: VENDORED_PLUGIN_SOURCE_REPO.to_string(),
            manifest_url: source_url,
            wasm_digest,
            artifact_digest: blake3_digest(wasm_zstd),
            description: description.trim().to_string(),
        };
        let validated = self
            .validate_prepared_catalog_plugin_install(prepared)
            .await?;
        let persisted_wasm_bytes = validated.persisted_wasm_bytes.clone();
        match repo.get_plugin_installation(&plugin_id).await? {
            Some(existing) => {
                let (updated, _) = validated.into_updated_installation(existing)?;
                repo.update_plugin_installation(&updated, Some(persisted_wasm_bytes.as_slice()))
                    .await?;
            }
            None => {
                let (created, _) = validated.into_new_installation(plugin_id.clone())?;
                repo.create_plugin_installation(&created, Some(persisted_wasm_bytes.as_slice()))
                    .await?;
            }
        }
        tracing::info!(
            plugin_id = plugin_id.as_str(),
            version = version.as_str(),
            "seeded vendored plugin"
        );
        Ok(())
    }
}

impl AppUseCase {
    /// Catalog refresh no-ops, catalog install and upgrade are refused,
    /// restore recovery fetches nothing and auto-update stays off. Always on
    /// outside unit tests: no startup step runs before it (fail-closed).
    #[cfg(not(test))]
    pub(crate) fn plugins_vendored(&self) -> bool {
        true
    }

    #[cfg(test)]
    pub(crate) fn plugins_vendored(&self) -> bool {
        self.runtime
            .plugins
            .plugins_vendored
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    pub(crate) fn refuse_when_plugins_vendored(&self) -> AppResult<()> {
        if self.plugins_vendored() {
            return Err(AppError::validation_refused(
                crate::error_reasons::plugins::VENDORED,
                // fork (P108): no ledger id in user-facing text.
                "Plugins are bundled with this Scryer build.",
            ));
        }
        Ok(())
    }
}
