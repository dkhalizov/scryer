import { userFacingGraphQlErrorMessage } from "../../lib/graphql/error-message.ts";
import { useCallback, useEffect, useRef, useState } from "react";
import { useNavigate, useSearchParams } from "react-router";
import { toast } from "sonner";
import { useClient } from "urql";

import {
  browsePathQuery,
  librariesQuery,
  qualityProfilesInitQuery,
  setupStatusQuery,
  setupWizardProviderTypesInitQuery,
} from "@/lib/graphql/queries";
import {
  saveQualityProfileSettingsMutation,
  updateLibraryMutation,
  completeSetupMutation,
} from "@/lib/graphql/mutations";
import {
  buildDownloadClientTypeOptions,
  isHostlessDownloadClientType,
} from "@/lib/utils/download-clients";
import { useDownloadClientSetup } from "@/lib/hooks/use-download-client-setup";
import {
  useIndexerSetup,
  type SetupIndexerProviderOption,
} from "@/lib/hooks/use-indexer-setup";
import { dispatchNavigationBadgesRefresh } from "@/lib/events/navigation-badges";
import { usePluginManagement } from "@/lib/hooks/use-plugin-management";
import { useSetupRulePacks } from "@/lib/hooks/use-setup-rule-packs";
import { localPathStyleFromRuntimeValue } from "@/lib/utils/local-path-style";
import {
  addSetupRoot,
  bootstrapSetupMediaRoots,
  plannedSetupRootSaves,
  removeSetupRoot,
  replaceSetupRoot,
  runAdvisorySetupMediaPathSave,
  SETUP_MEDIA_PATH_LABEL_KEYS,
  setDefaultSetupRoot,
  setupMediaLibraries,
  setupMediaRootsFromLibraries,
  setupRootsNeedStoredRoots,
  type SetupMediaLibraries,
  type SetupMediaPathField,
  type SetupMediaRoots,
  type SetupRoot,
} from "@/lib/utils/setup-media-paths";
import {
  qualityProfileSettingsToEntries,
  qualityProfileEntryToMutationInput,
} from "@/lib/utils/quality-profiles";
import {
  buildSetupQualityProfile,
  setupFacetPrefsFromSettings,
  setupQualityProfileId,
} from "@/lib/utils/setup-quality-prefs";
import type {
  FacetQualityPrefs,
  QualityProfileSettingsPayload,
  QualityTargetId,
  ViewCategoryId,
} from "@/lib/types/quality-profiles";
import type { ProviderTypeInfo } from "@/lib/types";

import { ConfirmDialog } from "@/components/common/confirm-dialog";
import ScryerLogo from "@/components/scryer-logo";
import { cn } from "@/lib/utils";
import { SetupProgressBar } from "./setup-progress-bar";
import { SetupWelcomeView } from "./setup-welcome-view";
import { SetupPersonaView } from "./setup-persona-view";
import { SetupMediaPathsView } from "./setup-media-paths-view";
import { SetupDownloadClientView } from "./setup-download-client-view";
import { SetupIndexerView } from "./setup-indexer-view";
import { SetupSummaryView } from "./setup-summary-view";
import SetupImportWizard from "./setup-import-wizard";
import { SetupPluginsView } from "./setup-plugins-view";
import { SetupRestoreView } from "./setup-restore-view";
import { useSetupIntroTarget } from "./setup-intro";

const FALLBACK_PROVIDER_OPTIONS: SetupIndexerProviderOption[] = [];

interface SetupWizardContainerProps {
  t: (
    key: string,
    values?: Record<string, string | number | boolean | null | undefined>,
  ) => string;
  isReentry?: boolean;
}

function formatQualityTarget(target: QualityTargetId): string {
  switch (target) {
    case "8k":
      return "8K";
    case "4k":
      return "4K";
    case "1080p":
      return "1080P";
  }
  return target;
}

export function SetupWizardContainer({
  t,
  isReentry,
}: SetupWizardContainerProps) {
  const client = useClient();
  const navigate = useNavigate();

  const tImport = useCallback(
    (key: string, values?: Record<string, unknown>) =>
      t(
        key,
        values as
          | Record<string, string | number | boolean | null | undefined>
          | undefined,
      ),
    [t],
  );

  // ── Wizard path + step (URL-driven for browser back/forward) ──────
  const [searchParams, setSearchParams] = useSearchParams();
  const wizardPath: "fresh" | "import" | "restore" =
    searchParams.get("path") === "import"
      ? "import"
      : searchParams.get("path") === "restore"
        ? "restore"
        : "fresh";
  const currentStep = parseInt(searchParams.get("step") || "0", 10);
  const [canRestoreSetup, setCanRestoreSetup] = useState(false);

  const [restoreAvailabilityChecked, setRestoreAvailabilityChecked] =
    useState(false);
  const headerLogoRef = useSetupIntroTarget<HTMLDivElement>(
    restoreAvailabilityChecked,
  );

  const goToStep = useCallback(
    (step: number, path?: "fresh" | "import" | "restore") => {
      const p = path ?? wizardPath;
      if (step === 0) {
        setSearchParams({});
      } else {
        setSearchParams({ path: p, step: String(step) });
      }
    },
    [wizardPath, setSearchParams],
  );

  // Widened adapter so the import wizard's `(step, path?: string)` signature
  // satisfies the container's narrower path union (it only ever passes
  // "import" or undefined).
  const goToImportStep = useCallback(
    (step: number, path?: string) =>
      goToStep(step, path as "fresh" | "import" | "restore" | undefined),
    [goToStep],
  );

  useEffect(() => {
    let cancelled = false;
    setCanRestoreSetup(false);
    setRestoreAvailabilityChecked(false);

    client
      .query(setupStatusQuery, {}, { requestPolicy: "network-only" })
      .toPromise()
      .then(({ data }) => {
        if (cancelled) return;
        setCanRestoreSetup(data?.setupStatus?.setupComplete === false);
      })
      .catch(() => {
        if (cancelled) return;
        setCanRestoreSetup(false);
      })
      .finally(() => {
        if (cancelled) return;
        setRestoreAvailabilityChecked(true);
      });

    return () => {
      cancelled = true;
    };
  }, [client]);

  useEffect(() => {
    if (
      wizardPath !== "restore" ||
      !restoreAvailabilityChecked ||
      canRestoreSetup
    ) {
      return;
    }

    const nextSearchParams = new URLSearchParams();
    if (isReentry) {
      nextSearchParams.set("reentry", "1");
    }
    setSearchParams(nextSearchParams, { replace: true });
  }, [
    canRestoreSetup,
    isReentry,
    restoreAvailabilityChecked,
    setSearchParams,
    wizardPath,
  ]);

  // ── Step 1 (fresh) / Step 3 (import): Quality Preferences ─────────
  const [savedFacetPrefs, setSavedFacetPrefs] = useState<
    Record<ViewCategoryId, FacetQualityPrefs>
  >({
    MOVIE: { quality: "1080p", persona: "BALANCED" },
    SERIES: { quality: "1080p", persona: "BALANCED" },
    ANIME: { quality: "1080p", persona: "BALANCED" },
  });
  // Only what was changed here, so a re-run never replaces a choice nobody
  // touched.
  const [facetEdits, setFacetEdits] = useState<
    Partial<Record<ViewCategoryId, Partial<FacetQualityPrefs>>>
  >({});
  const facetPrefs: Record<ViewCategoryId, FacetQualityPrefs> = {
    MOVIE: { ...savedFacetPrefs.MOVIE, ...facetEdits.MOVIE },
    SERIES: { ...savedFacetPrefs.SERIES, ...facetEdits.SERIES },
    ANIME: { ...savedFacetPrefs.ANIME, ...facetEdits.ANIME },
  };
  const [personaSaving, setPersonaSaving] = useState(false);
  const [personaError, setPersonaError] = useState<string | null>(null);

  const loadQualitySettings =
    useCallback(async (): Promise<QualityProfileSettingsPayload> => {
      const { data, error } = await client
        .query(qualityProfilesInitQuery, {}, { requestPolicy: "network-only" })
        .toPromise();
      if (error) throw error;
      return data.qualityProfileSettings;
    }, [client]);

  useEffect(() => {
    if (wizardPath !== "fresh") return;
    let cancelled = false;
    loadQualitySettings()
      .then((settings) => {
        if (!cancelled)
          setSavedFacetPrefs(setupFacetPrefsFromSettings(settings));
      })
      // Saving loads them again and says so when it cannot.
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [loadQualitySettings, wizardPath]);

  // ── Step 2 (fresh): Media Paths ─────────────────────────────────────
  const [mediaRoots, setMediaRoots] = useState<SetupMediaRoots>(
    bootstrapSetupMediaRoots,
  );
  const [mediaPathsSaving, setMediaPathsSaving] = useState(false);
  const [mediaPathsError, setMediaPathsError] = useState<string | null>(null);
  const [invalidMediaPaths, setInvalidMediaPaths] = useState<string[]>([]);
  const [mediaPathValidationUnavailable, setMediaPathValidationUnavailable] =
    useState(false);
  // Each facet's default library as saved, so a re-run shows every root it
  // already has and saves only the libraries that were changed.
  const mediaLibraries = useRef<Promise<SetupMediaLibraries> | null>(null);
  const mediaRootsEdited = useRef(false);
  // Whether the rows show the stored roots. Until they do, they are the
  // bootstrap folders, and saving them would replace the stored roots.
  const mediaRootsSeeded = useRef(false);

  const loadMediaLibraries = useCallback(() => {
    mediaLibraries.current ??= client
      .query(librariesQuery, {}, { requestPolicy: "network-only" })
      .toPromise()
      .then(({ data, error }) => {
        if (error) throw error;
        return setupMediaLibraries(data?.libraries ?? []);
      })
      .catch((error: unknown) => {
        mediaLibraries.current = null;
        throw error;
      });
    return mediaLibraries.current;
  }, [client]);

  useEffect(() => {
    if (wizardPath !== "fresh") return;
    let cancelled = false;
    loadMediaLibraries()
      .then((libraries) => {
        if (cancelled || mediaRootsEdited.current) return;
        setMediaRoots(setupMediaRootsFromLibraries(libraries));
        mediaRootsSeeded.current = true;
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [loadMediaLibraries, wizardPath]);

  // ── Step 4 (fresh): Download Client ─────────────────────────────────
  const {
    dcDraft,
    dcLocalPathStyle,
    setDcLocalPathStyle,
    setDcTypeOptions,
    availableDcTypeOptions,
    selectedDcConfigFields,
    dcTesting,
    dcTestResult,
    dcSaving,
    dcSaved,
    dcError,
    dcStoredSecretKeys,
    dcReplaceTarget,
    confirmDcReplace,
    cancelDcReplace,
    handleDcDraftChange,
    testDownloadClient,
    handleDcTestAndSave,
  } = useDownloadClientSetup({ client, t });

  // ── Step 5 (fresh): Indexer ─────────────────────────────────────────
  const {
    idxName,
    idxProviderType,
    idxConfigValues,
    idxProviderOptions,
    setIdxProviderOptions,
    idxTesting,
    idxTestResult,
    idxSaving,
    idxSaved,
    idxError,
    handleIdxNameChange,
    handleIdxProviderTypeChange,
    handleIdxConfigValueChange,
    testIndexer,
    handleIdxTestAndSave,
  } = useIndexerSetup({ client, t });

  // ── Summary / Finish (fresh path) ───────────────────────────────────
  const [finishingAction, setFinishingAction] = useState<"finish" | null>(null);
  const finishing = finishingAction !== null;

  const refreshProviderOptions = useCallback(async () => {
    try {
      const { data, error } = await client
        .query(setupWizardProviderTypesInitQuery, {})
        .toPromise();
      if (
        error &&
        !data?.downloadClientProviderTypes &&
        !data?.indexerProviderTypes
      )
        throw error;

      setDcLocalPathStyle(
        localPathStyleFromRuntimeValue(data?.runtimeInfo?.runtimePathStyle),
      );
      // The wizard's form is a server address; hostless clients are set
      // up from settings.
      setDcTypeOptions(
        buildDownloadClientTypeOptions(
          (data?.downloadClientProviderTypes as
            ProviderTypeInfo[] | undefined) ?? [],
        ).filter((option) => !isHostlessDownloadClientType(option.value)),
      );

      if (data?.indexerProviderTypes?.length) {
        setIdxProviderOptions(
          data.indexerProviderTypes.map((provider: ProviderTypeInfo) => ({
            value: provider.providerType,
            label: provider.name,
            defaultBaseUrl: provider.defaultBaseUrl || undefined,
            configFields: provider.configFields ?? [],
          })),
        );
      } else {
        setIdxProviderOptions(FALLBACK_PROVIDER_OPTIONS);
      }
    } catch {
      setDcTypeOptions(
        buildDownloadClientTypeOptions([]).filter(
          (option) => !isHostlessDownloadClientType(option.value),
        ),
      );
      setIdxProviderOptions(FALLBACK_PROVIDER_OPTIONS);
    }
  }, [client, setDcLocalPathStyle, setDcTypeOptions, setIdxProviderOptions]);

  const {
    plugins,
    pluginsLoading,
    pluginsRefreshing,
    mutatingPluginIds,
    pluginProgress,
    pluginErrors,
    pluginsError,
    refreshPluginsRegistry,
    installPlugin,
    uninstallPlugin,
  } = usePluginManagement({ client, t, refreshProviderOptions });
  const {
    rulePacks,
    rulePacksLoading,
    rulePackCatalogFailed,
    reloadRulePackCatalog,
    setRulePackEnabled,
  } = useSetupRulePacks({
    client,
    active: wizardPath === "fresh" && currentStep === 3,
    t,
  });

  const refreshPluginStep = async () => {
    const [refreshed] = await Promise.all([
      refreshPluginsRegistry(),
      reloadRulePackCatalog(),
    ]);
    if (refreshed) toast.success(t("setup.pluginCatalogRefreshed"));
  };

  // ── Step labels per path ────────────────────────────────────────────
  const stepLabels =
    wizardPath === "import"
      ? [
          t("setup.stepConnect"),
          t("setup.stepLibraries"),
          t("setup.stepQuality"),
          t("setup.stepSources"),
          t("setup.stepSummary"),
        ]
      : wizardPath === "restore"
        ? [t("setup.stepRestore")]
        : [
            t("setup.stepPersona"),
            t("setup.stepMediaPaths"),
            t("setup.stepPlugins"),
            t("setup.stepDownloadClient"),
            t("setup.stepIndexer"),
            t("setup.stepSummary"),
          ];

  // ── Quality preferences save (per-facet) ────────────────────────────
  const saveFacetQualityPrefs = useCallback(
    async (nextStep: number) => {
      setPersonaSaving(true);
      setPersonaError(null);
      try {
        const settings = await loadQualitySettings();
        const existingProfiles = qualityProfileSettingsToEntries(settings);
        const saved = setupFacetPrefsFromSettings(settings);

        const WIZARD_FACETS: { facet: ViewCategoryId; name: string }[] = [
          { facet: "MOVIE", name: "Movies" },
          { facet: "SERIES", name: "Series" },
          { facet: "ANIME", name: "Anime" },
        ];
        const qualityChanges = WIZARD_FACETS.flatMap(({ facet, name }) => {
          const quality = facetEdits[facet]?.quality;
          return quality && quality !== saved[facet].quality
            ? [{ facet, name, quality }]
            : [];
        });
        const personaChanges = WIZARD_FACETS.flatMap(({ facet }) => {
          const persona = facetEdits[facet]?.persona;
          return persona && persona !== saved[facet].persona
            ? [{ facet, persona }]
            : [];
        });

        if (qualityChanges.length > 0 || personaChanges.length > 0) {
          const { data, error } = await client
            .mutation(saveQualityProfileSettingsMutation, {
              input: {
                profiles: qualityChanges.map(({ facet, name, quality }) =>
                  qualityProfileEntryToMutationInput(
                    buildSetupQualityProfile(
                      existingProfiles,
                      facet,
                      quality,
                      `${name} (${formatQualityTarget(quality)})`,
                    ),
                  ),
                ),
                globalProfileId: null,
                globalScoringPersona: null,
                categorySelections: qualityChanges.map(({ facet }) => ({
                  scope: facet,
                  profileId: setupQualityProfileId(facet),
                  inheritGlobal: false,
                })),
                categoryPersonaSelections: personaChanges.map(
                  ({ facet, persona }) => ({
                    scope: facet,
                    persona,
                    inheritGlobal: false,
                  }),
                ),
                replaceExisting: false,
              },
            })
            .toPromise();
          if (error) throw error;
          setSavedFacetPrefs(
            setupFacetPrefsFromSettings(data.saveQualityProfileSettings),
          );
        } else {
          setSavedFacetPrefs(saved);
        }
        setFacetEdits({});
        goToStep(nextStep);
      } catch (err) {
        setPersonaError(
          userFacingGraphQlErrorMessage(
            err,
            t("error.fallback.failedToSave"),
            t,
          ),
        );
      } finally {
        setPersonaSaving(false);
      }
    },
    [client, facetEdits, goToStep, loadQualitySettings, t],
  );

  // ── Media paths save ────────────────────────────────────────────────
  const editMediaRoots = useCallback(
    (field: SetupMediaPathField, edit: (roots: SetupRoot[]) => SetupRoot[]) => {
      mediaRootsEdited.current = true;
      setMediaPathValidationUnavailable(false);
      setMediaRoots((current) => ({
        ...current,
        [field]: edit(current[field]),
      }));
    },
    [],
  );

  // Thrown by the save when it had to show the stored roots instead; compared
  // by identity, never by message.
  const storedRootsShownInstead = useRef(new Error("stored roots shown"));

  const saveMediaPaths = useCallback(async () => {
    setMediaPathsSaving(true);
    setMediaPathsError(null);
    let savingField: SetupMediaPathField | null = null;
    try {
      await runAdvisorySetupMediaPathSave({
        roots: mediaRoots,
        validatePath: async (path) => {
          const { error } = await client
            .query(browsePathQuery, { path }, { requestPolicy: "network-only" })
            .toPromise();
          return error;
        },
        onValidation: ({ invalidPaths, unavailable }) => {
          setInvalidMediaPaths(invalidPaths);
          setMediaPathValidationUnavailable(unavailable);
        },
        save: async () => {
          const libraries = await loadMediaLibraries();
          if (setupRootsNeedStoredRoots(mediaRootsSeeded.current, libraries)) {
            // The rows were edited before the stored roots loaded. Show the
            // stored roots for review rather than saving over them.
            setMediaRoots(setupMediaRootsFromLibraries(libraries));
            mediaRootsSeeded.current = true;
            throw storedRootsShownInstead.current;
          }
          for (const save of plannedSetupRootSaves(mediaRoots, libraries)) {
            savingField = save.field;
            const { data, error } = await client
              .mutation(updateLibraryMutation, {
                input: {
                  libraryId: save.libraryId,
                  roots: save.roots,
                  ...(save.removedRootIds.length > 0
                    ? { removedRootIds: save.removedRootIds }
                    : {}),
                },
              })
              .toPromise();
            if (error) throw error;
            // A retired root takes its pending imports off the badge.
            dispatchNavigationBadgesRefresh();
            // Saved, so going back and pressing Next again changes nothing.
            libraries[save.field] = setupMediaLibraries(
              data?.updateLibrary ? [data.updateLibrary] : [],
            )[save.field] ?? { id: save.libraryId, roots: save.roots };
          }
          savingField = null;
        },
        onSaved: ({ invalidPaths, unavailable }) => {
          if (invalidPaths.length > 0) {
            toast.warning(t("setup.mediaPathsNotReachableWarning"));
          } else if (unavailable) {
            toast.warning(t("setup.mediaPathsVerificationUnavailable"));
          }
          goToStep(3);
        },
      });
    } catch (err) {
      if (err === storedRootsShownInstead.current) {
        setMediaPathsError(t("setup.mediaPathsStoredRootsLoaded"));
        return;
      }
      const message = userFacingGraphQlErrorMessage(
        err,
        t("error.fallback.failedToSave"),
        t,
      );
      setMediaPathsError(
        savingField
          ? `${t(SETUP_MEDIA_PATH_LABEL_KEYS[savingField])}: ${message}`
          : message,
      );
    } finally {
      setMediaPathsSaving(false);
    }
  }, [client, goToStep, loadMediaLibraries, mediaRoots, t]);

  // ── Complete setup ──────────────────────────────────────────────────
  const navigateAfterSetup = useCallback(() => {
    navigate(isReentry ? "/settings" : "/movies", { replace: true });
  }, [isReentry, navigate]);

  const finishSetup = useCallback(async () => {
    setFinishingAction("finish");
    try {
      const { data, error } = await client
        .mutation(completeSetupMutation, {})
        .toPromise();
      if (error) {
        throw error;
      }
      if (!data?.completeSetup?.completed) {
        throw new Error(t("setup.connectError"));
      }
      navigateAfterSetup();
    } catch {
      navigateAfterSetup();
    } finally {
      setFinishingAction(null);
    }
  }, [client, navigateAfterSetup, t]);

  // ── Render ──────────────────────────────────────────────────────────

  // Step mapping for progress bar (step 0 = welcome, not shown in bar)
  const progressStep = currentStep > 0 ? currentStep - 1 : -1;
  const isWideImportStep =
    currentStep === 0 ||
    (wizardPath === "import" && (currentStep === 1 || currentStep === 2));
  // Quality (3) and Sources (4) are dense, multi-column tables — the narrow
  // shell crushes the library identity column. Give them a comfortable
  // mid-width so names and facet pills aren't truncated.
  const isMediumImportStep =
    wizardPath === "import" && (currentStep === 3 || currentStep === 4);
  const isPersonaStep = wizardPath === "fresh" && currentStep === 1;
  const isPluginsStep = wizardPath === "fresh" && currentStep === 3;
  const shellMaxWidth = isWideImportStep
    ? "max-w-6xl"
    : isMediumImportStep
      ? "max-w-4xl"
      : isPluginsStep
        ? "max-w-6xl"
        : isPersonaStep
          ? "max-w-3xl"
          : "max-w-2xl";

  return (
    <div
      className={cn(
        "mx-auto flex min-h-screen w-full flex-col items-center justify-center px-4 py-10",
        shellMaxWidth,
      )}
    >
      {wizardPath !== "import" ? (
        <div className="setup-intro-header mb-8 flex items-center">
          <div ref={headerLogoRef} className="setup-intro-logo">
            <ScryerLogo className="h-20 w-20" />
          </div>
        </div>
      ) : null}

      {currentStep > 0 && (
        <div className="mb-8 w-full">
          <SetupProgressBar
            currentStep={progressStep}
            stepLabels={stepLabels}
            onStepClick={(i) => goToStep(i + 1, wizardPath)}
          />
        </div>
      )}

      {/* ── Step 0: Welcome (shared) ─────────────────────────────────── */}
      {currentStep === 0 && (
        <SetupWelcomeView
          t={t}
          onFreshSetup={() => goToStep(1, "fresh")}
          onImportSetup={() => goToStep(1, "import")}
          onRestoreSetup={() => goToStep(1, "restore")}
          onSkip={finishSetup}
          skipping={finishing}
          canRestoreSetup={canRestoreSetup}
        />
      )}

      {/* ════════════════════════════════════════════════════════════════ */}
      {/* FRESH PATH                                                      */}
      {/* ════════════════════════════════════════════════════════════════ */}

      {currentStep === 1 && wizardPath === "fresh" && (
        <SetupPersonaView
          t={t}
          facetPrefs={facetPrefs}
          onFacetPrefsChange={(facet, change) =>
            setFacetEdits((prev) => ({
              ...prev,
              [facet]: { ...prev[facet], ...change },
            }))
          }
          onNext={() => saveFacetQualityPrefs(2)}
          onBack={() => goToStep(0)}
          onSkip={() => goToStep(2)}
          saving={personaSaving}
          error={personaError}
        />
      )}

      {currentStep === 2 && wizardPath === "fresh" && (
        <SetupMediaPathsView
          t={t}
          roots={mediaRoots}
          onAddRoot={(field, path) =>
            editMediaRoots(field, (roots) => addSetupRoot(roots, path))
          }
          onReplaceRoot={(field, index, path) =>
            editMediaRoots(field, (roots) =>
              replaceSetupRoot(roots, index, path),
            )
          }
          onRemoveRoot={(field, index) =>
            editMediaRoots(field, (roots) => removeSetupRoot(roots, index))
          }
          onSetDefaultRoot={(field, index) =>
            editMediaRoots(field, (roots) => setDefaultSetupRoot(roots, index))
          }
          onNext={saveMediaPaths}
          onBack={() => goToStep(1)}
          onSkip={() => goToStep(3)}
          saving={mediaPathsSaving}
          error={mediaPathsError}
          invalidPaths={invalidMediaPaths}
          validationUnavailable={mediaPathValidationUnavailable}
        />
      )}

      {currentStep === 3 && wizardPath === "fresh" && (
        <SetupPluginsView
          t={t}
          plugins={plugins}
          loading={pluginsLoading}
          refreshing={pluginsRefreshing}
          mutatingPluginIds={mutatingPluginIds}
          pluginProgress={pluginProgress}
          pluginErrors={pluginErrors}
          error={
            pluginsError ??
            (rulePackCatalogFailed ? t("setup.pluginCatalogUnreachable") : null)
          }
          rulePacks={rulePacks}
          rulePacksLoading={rulePacksLoading}
          onRefreshRegistry={() => void refreshPluginStep()}
          onInstallPlugin={installPlugin}
          onUninstallPlugin={uninstallPlugin}
          onSetRulePackEnabled={(packId, enabled) =>
            void setRulePackEnabled(packId, enabled)
          }
          onNext={() => goToStep(4)}
          onBack={() => goToStep(2)}
        />
      )}

      {currentStep === 4 && wizardPath === "fresh" && (
        <SetupDownloadClientView
          t={t}
          draft={dcDraft}
          downloadClientTypeOptions={availableDcTypeOptions}
          configFields={selectedDcConfigFields}
          localPathStyle={dcLocalPathStyle}
          onDraftChange={handleDcDraftChange}
          onTestConnection={dcSaved ? testDownloadClient : handleDcTestAndSave}
          onNext={() => goToStep(5)}
          onBack={() => goToStep(3)}
          onSkip={() => goToStep(5)}
          testing={dcTesting}
          testResult={dcTestResult}
          saving={dcSaving}
          saved={dcSaved}
          error={dcError}
          storedSecretKeys={dcStoredSecretKeys}
        />
      )}
      <ConfirmDialog
        open={dcReplaceTarget !== null}
        title={t("setup.downloadClientReplaceTitle", {
          name: dcReplaceTarget?.name,
        })}
        description={t("setup.downloadClientReplaceDescription", {
          name: dcReplaceTarget?.name,
        })}
        confirmLabel={t("setup.downloadClientReplaceConfirm")}
        cancelLabel={t("label.cancel")}
        isBusy={dcSaving}
        onConfirm={confirmDcReplace}
        onCancel={cancelDcReplace}
      />

      {currentStep === 5 && wizardPath === "fresh" && (
        <SetupIndexerView
          t={t}
          name={idxName}
          providerType={idxProviderType}
          configValues={idxConfigValues}
          providerOptions={idxProviderOptions}
          onNameChange={handleIdxNameChange}
          onProviderTypeChange={handleIdxProviderTypeChange}
          onConfigValueChange={handleIdxConfigValueChange}
          onTestConnection={idxSaved ? testIndexer : handleIdxTestAndSave}
          onNext={() => goToStep(6)}
          onBack={() => goToStep(4)}
          onSkip={() => goToStep(6)}
          testing={idxTesting}
          testResult={idxTestResult}
          saving={idxSaving}
          saved={idxSaved}
          error={idxError}
        />
      )}

      {currentStep === 6 && wizardPath === "fresh" && (
        <SetupSummaryView
          t={t}
          facetPrefs={facetPrefs}
          moviesPaths={mediaRoots.movies.map((root) => root.path)}
          seriesPaths={mediaRoots.series.map((root) => root.path)}
          animePaths={mediaRoots.anime.map((root) => root.path)}
          downloadClientName={dcDraft.name || dcDraft.clientType}
          indexerName={idxName || idxProviderType}
          onFinish={finishSetup}
          onBack={() => goToStep(5)}
          finishing={finishing}
          finishingAction={finishingAction}
        />
      )}

      {/* ════════════════════════════════════════════════════════════════ */}
      {/* IMPORT PATH                                                     */}
      {/* ════════════════════════════════════════════════════════════════ */}

      {currentStep === 1 && wizardPath === "restore" && canRestoreSetup && (
        <SetupRestoreView t={t} onBack={() => goToStep(0)} />
      )}

      {wizardPath === "import" && currentStep >= 1 && (
        <SetupImportWizard
          client={client}
          t={tImport}
          currentStep={currentStep}
          goToStep={goToImportStep}
          onExit={navigateAfterSetup}
        />
      )}
    </div>
  );
}
