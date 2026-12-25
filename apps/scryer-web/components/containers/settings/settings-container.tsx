import { userFacingGraphQlErrorMessage } from "../../../lib/graphql/error-message.ts";

import {
  memo,
  Suspense,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { Link, useLocation } from "react-router";
import { useClient } from "urql";
import {
  Archive,
  Bell,
  Captions,
  ChevronRight,
  Container,
  Database,
  Download,
  FolderCog,
  History,
  Inbox,
  ListChecks,
  Puzzle,
  Rss,
  Server,
  Settings2,
  ShieldCheck,
  Network,
  SlidersHorizontal,
  SquareTerminal,
  Tag,
  Timer,
  User,
  Users,
  Wrench,
} from "lucide-react";
import type { LucideIcon } from "lucide-react";
import { INDEXER_SETTINGS_TAB_ITEMS } from "@/components/views/settings/indexer-settings-tabs";
import { Button } from "@/components/ui/button";
import {
  GutterPanel,
  GutterPanelButton,
} from "@/components/common/gutter-panel";
import { GutterPanelContext } from "@/lib/context/gutter-panel-context";
import type {
  IndexerSettingsTab,
  MaintenanceRulesSection,
  RulesSection,
  SettingsSection,
} from "@/components/root/types";
import type { LocaleCode, LanguageOption } from "@/lib/i18n";
import { useTranslate } from "@/lib/context/translate-context";
import { useExperimentalFeaturesEnabled } from "@/lib/context/instance-features-context";
import {
  type GutterPanelSize,
  useGutterPanel,
} from "@/lib/hooks/use-gutter-panel";
import { cn } from "@/lib/utils";
import { selectorId } from "@/lib/utils/dom-ids";
import {
  buildIndexerSettingsPath,
  buildRulesPath,
  indexerSettingsTabFromPath,
  INDEXER_SETTINGS_TABS,
  maintenanceRulesSectionFromPath,
  rulesSectionFromPath,
  rulesSectionsFor,
} from "@/lib/utils/routing";
import {
  type ProviderCatalogFamily,
  useProviderCatalogSubscription,
} from "@/lib/hooks/use-provider-catalog-subscription";
import { indexerDownloadClientMappingCatalogQuery } from "@/lib/graphql/queries";
import type {
  IndexerDownloadClientMappingCatalog,
  IndexerDownloadClientMappingCatalogResource,
} from "@/lib/types";
import {
  beginIndexerDownloadClientCatalogRequest,
  completeIndexerDownloadClientCatalogRequest,
  failIndexerDownloadClientCatalogRequest,
  isLatestIndexerDownloadClientCatalogRequest,
  normalizeIndexerDownloadClientMappingCatalog,
} from "@/lib/utils/indexer-download-client-mapping";
import { preloadableLazy, preloadAhead } from "@/lib/utils/preloadable-lazy";

const SettingsOverviewContainer = preloadableLazy(async () => ({
  default: (
    await import("@/components/containers/settings/settings-overview-container")
  ).SettingsOverviewContainer,
}));
const SettingsSecurityContainer = preloadableLazy(async () => ({
  default: (
    await import("@/components/containers/settings/settings-security-container")
  ).SettingsSecurityContainer,
}));
const SettingsK3sContainer = preloadableLazy(async () => ({
  default: (
    await import("@/components/containers/settings/settings-k3s-container")
  ).SettingsK3sContainer,
}));
const SettingsUsersContainer = preloadableLazy(async () => ({
  default: (
    await import("@/components/containers/settings/settings-users-container")
  ).SettingsUsersContainer,
}));
const SettingsIndexersContainer = preloadableLazy(async () => ({
  default: (
    await import("@/components/containers/settings/settings-indexers-container")
  ).SettingsIndexersContainer,
}));
const SettingsIndexerSearchContainer = preloadableLazy(async () => ({
  default: (
    await import("@/components/containers/settings/settings-indexer-search-container")
  ).SettingsIndexerSearchContainer,
}));
const SettingsIndexerClientsContainer = preloadableLazy(async () => ({
  default: (
    await import("@/components/containers/settings/settings-indexer-clients-container")
  ).SettingsIndexerClientsContainer,
}));
const SettingsMediaServersContainer = preloadableLazy(async () => ({
  default: (
    await import("@/components/containers/settings/settings-media-servers-container")
  ).SettingsMediaServersContainer,
}));
const SettingsDownloadClientsContainer = preloadableLazy(async () => ({
  default: (
    await import("@/components/containers/settings/settings-download-clients-container")
  ).SettingsDownloadClientsContainer,
}));
const SettingsAcquisitionContainer = preloadableLazy(async () => ({
  default: (
    await import("@/components/containers/settings/settings-acquisition-container")
  ).SettingsAcquisitionContainer,
}));
const SettingsDelayProfilesContainer = preloadableLazy(async () => ({
  default: (
    await import("@/components/containers/settings/settings-delay-profiles-container")
  ).SettingsDelayProfilesContainer,
}));
const SettingsTitleTagsContainer = preloadableLazy(async () => ({
  default: (
    await import("@/components/containers/settings/settings-title-tags-container")
  ).SettingsTitleTagsContainer,
}));
const SettingsSeedingProfilesContainer = preloadableLazy(async () => ({
  default: (
    await import("@/components/containers/settings/settings-seeding-profiles-container")
  ).SettingsSeedingProfilesContainer,
}));
const SettingsQualityProfilesContainer = preloadableLazy(async () => ({
  default: (
    await import("@/components/containers/settings/settings-quality-profiles-container")
  ).SettingsQualityProfilesContainer,
}));
const SettingsProfileContainer = preloadableLazy(async () => ({
  default: (
    await import("@/components/containers/settings/settings-profile-container")
  ).SettingsProfileContainer,
}));
const SettingsRulesContainer = preloadableLazy(async () => ({
  default: (
    await import("@/components/containers/settings/settings-rules-container")
  ).SettingsRulesContainer,
}));
const SettingsMaintenanceRulesContainer = preloadableLazy(async () => ({
  default: (
    await import("@/components/containers/settings/settings-maintenance-rules-container")
  ).SettingsMaintenanceRulesContainer,
}));
const SettingsRequestRulesContainer = preloadableLazy(async () => ({
  default: (
    await import("@/components/containers/settings/settings-request-rules-container")
  ).SettingsRequestRulesContainer,
}));
const SettingsPluginsContainer = preloadableLazy(async () => ({
  default: (
    await import("@/components/containers/settings/settings-plugins-container")
  ).SettingsPluginsContainer,
}));
const SettingsScriptsContainer = preloadableLazy(async () => ({
  default: (
    await import("@/components/containers/settings/settings-scripts-container")
  ).SettingsScriptsContainer,
}));
const SettingsNotificationsContainer = preloadableLazy(async () => ({
  default: (
    await import("@/components/containers/settings/settings-notifications-container")
  ).SettingsNotificationsContainer,
}));
const SettingsProxiesContainer = preloadableLazy(async () => ({
  default: (
    await import("@/components/containers/settings/settings-proxies-container")
  ).SettingsProxiesContainer,
}));
const SettingsPostProcessingContainer = preloadableLazy(async () => ({
  default: (
    await import("@/components/containers/settings/settings-post-processing-container")
  ).SettingsPostProcessingContainer,
}));
const SettingsSubtitlesContainer = preloadableLazy(async () => ({
  default: (
    await import("@/components/containers/settings/settings-subtitles-container")
  ).SettingsSubtitlesContainer,
}));
const SettingsBackupsContainer = preloadableLazy(async () => ({
  default: (
    await import("@/components/containers/settings/settings-backups-container")
  ).SettingsBackupsContainer,
}));

const SECTION_CHUNKS = [
  SettingsOverviewContainer,
  SettingsSecurityContainer,
  SettingsK3sContainer,
  SettingsUsersContainer,
  SettingsIndexersContainer,
  SettingsIndexerSearchContainer,
  SettingsIndexerClientsContainer,
  SettingsMediaServersContainer,
  SettingsDownloadClientsContainer,
  SettingsAcquisitionContainer,
  SettingsDelayProfilesContainer,
  SettingsTitleTagsContainer,
  SettingsSeedingProfilesContainer,
  SettingsQualityProfilesContainer,
  SettingsProfileContainer,
  SettingsRulesContainer,
  SettingsMaintenanceRulesContainer,
  SettingsRequestRulesContainer,
  SettingsPluginsContainer,
  SettingsScriptsContainer,
  SettingsNotificationsContainer,
  SettingsProxiesContainer,
  SettingsPostProcessingContainer,
  SettingsSubtitlesContainer,
  SettingsBackupsContainer,
];
/** Late enough that the opened section has its own chunk and reads done. */
const PRELOAD_SECTIONS_DELAY_MS = 2_000;

/** DOM id of the right reference rail. Inline plugin managers are portaled here
 * so they anchor to the top of the pane. */
export const SETTINGS_REFERENCE_SLOT_ID = "settings-content-reference";
export const SETTINGS_HEADER_ACTIONS_SLOT_ID = "settings-header-actions";
const SETTINGS_PLUGINS_PANEL_ID = "settings-plugins-panel";

/**
 * The plugins panel is pinned to the right edge beside the centered settings
 * pane. The pane keeps its content width (padding included) whether the panel
 * is open or not, so the panel never narrows or shifts the content; it closes
 * behind its edge tab once the gutter cannot hold it. The pane's own right
 * padding separates the panel from the content, so the panel needs no gap of
 * its own.
 */
const SETTINGS_PLUGINS_PANEL_SIZE: GutterPanelSize = { width: 320, gap: 0 };
const STANDARD_FILTERED_PLUGIN_CONTENT_WIDTH = 1280;
const INDEXERS_FILTERED_PLUGIN_CONTENT_WIDTH = 1460;
// The Search pane carries its own refine rail beside the results table, so it
// keeps the wider pane it had before it carried the plugins rail.
const INDEXER_SEARCH_FILTERED_PLUGIN_CONTENT_WIDTH = 1640;

/// Pane tabs for the Indexers page. An indexer and the seeding profile it
/// applies are two views of the same subject, so they share a page instead of
/// scattering across the settings nav. Same shape as the Lists page's tabs.
function IndexerSettingsTabs({
  activeTab,
  t,
}: {
  activeTab: IndexerSettingsTab;
  t: ReturnType<typeof useTranslate>;
}) {
  const rowRef = useRef<HTMLDivElement>(null);
  // The row scrolls sideways on a phone: centre the open tab in it. Not
  // scrollIntoView: that can move the page as well.
  useLayoutEffect(() => {
    const row = rowRef.current;
    const tab = row?.querySelector('[aria-selected="true"]');
    if (!row || !tab) {
      return;
    }
    const rowBox = row.getBoundingClientRect();
    const tabBox = tab.getBoundingClientRect();
    row.scrollLeft +=
      tabBox.left + tabBox.width / 2 - (rowBox.left + rowBox.width / 2);
  }, [activeTab]);

  return (
    <div className="mb-6">
      {/* Route links in the look of TabsList/TabsTrigger. */}
      <div
        ref={rowRef}
        id="settings-indexers-subnav"
        role="tablist"
        aria-label={t("settings.indexers")}
        className="flex w-fit max-w-full items-center gap-1 overflow-x-auto rounded-full bg-[var(--scry-inset)] p-1 [scrollbar-width:none]"
      >
        {INDEXER_SETTINGS_TABS.map((tab) => {
          const item = INDEXER_SETTINGS_TAB_ITEMS[tab];
          const selected = activeTab === tab;
          const label = t(item.labelKey);
          const badge = item.beta ? t("settings.pluginBeta") : undefined;
          return (
            <Link
              key={tab}
              id={selectorId("settings-indexers-subnav", tab)}
              to={buildIndexerSettingsPath(tab)}
              role="tab"
              aria-selected={selected}
              aria-current={selected ? "page" : undefined}
              aria-label={badge ? `${label} (${badge})` : undefined}
              className={cn(
                "inline-flex shrink-0 items-center gap-2 rounded-full px-3.5 py-1.5 text-[13px] font-semibold transition-colors",
                "focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[var(--scry-accent-ring)]",
                selected
                  ? "bg-[var(--scry-ink)] text-[var(--scry-bg)]"
                  : "text-muted-foreground hover:text-[var(--scry-ink2)]",
              )}
            >
              <item.icon className="h-4 w-4 shrink-0" />
              <span className="whitespace-nowrap">{label}</span>
              {badge ? (
                <span className="rounded-full bg-[var(--scry-chip)] px-1.5 py-0.5 text-[11px] font-semibold leading-none text-[var(--scry-muted2)]">
                  {badge}
                </span>
              ) : null}
            </Link>
          );
        })}
      </div>
    </div>
  );
}

const RULES_SECTION_ITEMS: Record<
  RulesSection,
  { labelKey: string; icon: LucideIcon }
> = {
  scoring: { labelKey: "settings.rulesScoring", icon: SlidersHorizontal },
  maintenance: { labelKey: "settings.maintenanceRules", icon: Wrench },
  request: { labelKey: "settings.requestRules", icon: Inbox },
};

const MAINTENANCE_RULES_SECTIONS: {
  section: MaintenanceRulesSection;
  labelKey: string;
  icon: LucideIcon;
}[] = [
  { section: "rules", labelKey: "settings.maintenanceNavRules", icon: Wrench },
  {
    section: "candidates",
    labelKey: "settings.maintenanceCandidatesTitle",
    icon: ListChecks,
  },
  {
    section: "history",
    labelKey: "settings.maintenanceNavHistory",
    icon: History,
  },
];

/// Kind switcher for the Rules page. Scoring and maintenance rules are two
/// kinds of the same subject, so they share a page instead of taking a sidebar
/// entry each. Same shape as the Wanted view's section rail.
function RulesSubnav({
  activeSection,
  maintenanceRulesSection,
  sections,
  t,
}: {
  activeSection: RulesSection;
  maintenanceRulesSection: MaintenanceRulesSection;
  sections: RulesSection[];
  t: ReturnType<typeof useTranslate>;
}) {
  const navRef = useRef<HTMLElement>(null);
  // On a phone the row scrolls sideways; bring the open page's link into view.
  useEffect(() => {
    const links = navRef.current?.querySelectorAll('[aria-current="page"]');
    links?.[links.length - 1]?.scrollIntoView({
      block: "nearest",
      inline: "center",
    });
  }, [activeSection, maintenanceRulesSection]);
  // With only one kind on offer there is nothing to switch between, so the rail
  // is a column of dead space rather than navigation.
  if (sections.length < 2) {
    return null;
  }
  return (
    <aside className="w-full shrink-0 border-b border-[var(--scry-border3)] bg-[var(--scry-surfF)] p-3 2xl:h-full 2xl:w-[218px] 2xl:overflow-y-auto 2xl:border-b-0 2xl:border-r 2xl:p-[22px_14px]">
      <nav
        ref={navRef}
        id="settings-rules-subnav"
        className="flex gap-2 overflow-x-auto pb-1 2xl:flex-col 2xl:overflow-visible 2xl:pb-0"
        aria-label={t("nav.rules")}
      >
        {sections.map((section) => {
          const item = RULES_SECTION_ITEMS[section];
          const Icon = item.icon;
          const active = activeSection === section;
          return (
            <div key={section} className="contents">
              <Link
                id={selectorId("settings-rules-subnav", section)}
                to={buildRulesPath(section)}
                aria-current={active ? "page" : undefined}
                className={cn(
                  "flex h-9 shrink-0 items-center gap-2 rounded-[9px] px-3 text-[13px] font-medium text-[var(--scry-muted)] transition hover:bg-[var(--scry-hover)] hover:text-[var(--scry-ink2)] 2xl:w-full",
                  active &&
                    "bg-[var(--scry-nav-active-bg)] font-semibold text-[var(--scry-ink2)]",
                )}
              >
                <Icon
                  className={cn(
                    "h-[17px] w-[17px] text-[var(--scry-muted2)]",
                    active && "text-[var(--scry-accent-text)]",
                  )}
                />
                <span className="whitespace-nowrap">{t(item.labelKey)}</span>
              </Link>
              {section === "maintenance" && active ? (
                <div className="flex shrink-0 gap-2 2xl:ml-3 2xl:flex-col 2xl:border-l 2xl:border-[var(--scry-border3)] 2xl:pl-3">
                  {MAINTENANCE_RULES_SECTIONS.map((maintenanceItem) => {
                    const MaintenanceIcon = maintenanceItem.icon;
                    const maintenanceActive =
                      maintenanceRulesSection === maintenanceItem.section;
                    return (
                      <Link
                        key={maintenanceItem.section}
                        id={selectorId(
                          "settings-maintenance-rules-subnav",
                          maintenanceItem.section,
                        )}
                        to={buildRulesPath(
                          "maintenance",
                          maintenanceItem.section,
                        )}
                        aria-current={maintenanceActive ? "page" : undefined}
                        className={cn(
                          "flex h-9 shrink-0 items-center gap-2 rounded-[9px] px-3 text-[13px] font-medium text-[var(--scry-muted)] transition hover:bg-[var(--scry-hover)] hover:text-[var(--scry-ink2)] 2xl:w-full",
                          maintenanceActive &&
                            "bg-[var(--scry-nav-active-bg)] font-semibold text-[var(--scry-ink2)]",
                        )}
                      >
                        <MaintenanceIcon
                          className={cn(
                            "h-[17px] w-[17px] text-[var(--scry-muted2)]",
                            maintenanceActive &&
                              "text-[var(--scry-accent-text)]",
                          )}
                        />
                        <span className="whitespace-nowrap">
                          {t(maintenanceItem.labelKey)}
                        </span>
                      </Link>
                    );
                  })}
                </div>
              ) : null}
            </div>
          );
        })}
      </nav>
    </aside>
  );
}

type SettingsContainerProps = {
  settingsSection: SettingsSection;
  userId?: string;
  username?: string;
  canManageSystemSettings: boolean;
  canManageCatalogSettings: boolean;
  availableLanguages: LanguageOption[];
  selectedLanguage: LanguageOption | null;
  uiLanguage: LocaleCode;
  onSelectLanguage: (code: string) => void;
  pluginUpdateCount: number;
  pluginBlockedCount: number;
};

export const SettingsContainer = memo(function SettingsContainer({
  settingsSection,
  userId,
  username,
  canManageSystemSettings,
  canManageCatalogSettings,
  availableLanguages,
  selectedLanguage,
  uiLanguage,
  onSelectLanguage,
}: SettingsContainerProps) {
  const t = useTranslate();
  const client = useClient();
  // The Indexers page's pane lives in the path rather than in state so a pane
  // can be linked to and reloaded into.
  const pathname = useLocation().pathname;
  const indexerSettingsTab = indexerSettingsTabFromPath(pathname);
  // Same for the Rules page's two levels of pane. The kind is derivable from
  // the settings section, but the maintenance pane exists only in the path.
  const rulesSection = rulesSectionFromPath(pathname);
  const maintenanceRulesSection = maintenanceRulesSectionFromPath(pathname);
  // Maintenance rules are still being finished. With the switch off the Rules
  // page keeps only its scoring kind, and a held maintenance link resolves to
  // scoring rather than 404ing or bouncing.
  const experimentalFeaturesEnabled = useExperimentalFeaturesEnabled();
  const rulesSections = rulesSectionsFor(experimentalFeaturesEnabled);
  const maintenanceRulesHidden =
    settingsSection === "maintenanceRules" && !experimentalFeaturesEnabled;
  const requestRulesHidden =
    settingsSection === "requestRules" && !experimentalFeaturesEnabled;
  const effectiveRulesSection =
    maintenanceRulesHidden || requestRulesHidden ? "scoring" : rulesSection;
  const [
    indexerDownloadClientMappingCatalogResource,
    setIndexerDownloadClientMappingCatalogResource,
  ] = useState<IndexerDownloadClientMappingCatalogResource>({
    catalog: null,
    status: "idle",
    error: null,
  });
  const indexerMappingCatalogRequestRef = useRef(0);
  const updateIndexerDownloadClientMappingCatalog = useCallback(
    (
      updater: (
        catalog: IndexerDownloadClientMappingCatalog,
      ) => IndexerDownloadClientMappingCatalog,
    ) => {
      setIndexerDownloadClientMappingCatalogResource((previous) =>
        previous.catalog
          ? { ...previous, catalog: updater(previous.catalog) }
          : previous,
      );
    },
    [],
  );
  const refreshIndexerDownloadClientMappingCatalog = useCallback(async () => {
    const requestSequence = indexerMappingCatalogRequestRef.current + 1;
    indexerMappingCatalogRequestRef.current = requestSequence;
    setIndexerDownloadClientMappingCatalogResource((previous) =>
      previous.status === "ready"
        ? previous
        : beginIndexerDownloadClientCatalogRequest(previous),
    );
    try {
      const { data, error } = await client
        .query(
          indexerDownloadClientMappingCatalogQuery,
          {},
          { requestPolicy: "network-only" },
        )
        .toPromise();
      if (error) throw error;
      if (
        !isLatestIndexerDownloadClientCatalogRequest(
          requestSequence,
          indexerMappingCatalogRequestRef.current,
        )
      )
        return;
      const next = completeIndexerDownloadClientCatalogRequest(
        normalizeIndexerDownloadClientMappingCatalog(
          data?.indexerDownloadClientMappingCatalog,
        ),
      );
      // Both reach every indexer row, so an unchanged answer keeps the object.
      setIndexerDownloadClientMappingCatalogResource((previous) =>
        JSON.stringify(previous) === JSON.stringify(next) ? previous : next,
      );
    } catch (error) {
      if (
        !isLatestIndexerDownloadClientCatalogRequest(
          requestSequence,
          indexerMappingCatalogRequestRef.current,
        )
      )
        return;
      setIndexerDownloadClientMappingCatalogResource((previous) =>
        failIndexerDownloadClientCatalogRequest(
          previous,
          userFacingGraphQlErrorMessage(error, t("status.failedToLoad"), t),
        ),
      );
    }
  }, [client, t]);
  const [providerCatalogVersions, setProviderCatalogVersions] = useState<
    Record<ProviderCatalogFamily, number>
  >({
    SUBTITLE: 0,
    NOTIFICATION: 0,
    INDEXER: 0,
    DOWNLOAD_CLIENT: 0,
    ARCHIVE_EXTRACTOR: 0,
  });
  useEffect(() => {
    const timer = setTimeout(() => {
      void preloadAhead(SECTION_CHUNKS);
    }, PRELOAD_SECTIONS_DELAY_MS);
    return () => clearTimeout(timer);
  }, []);

  useEffect(() => {
    if (settingsSection === "indexers") {
      void refreshIndexerDownloadClientMappingCatalog();
    }
  }, [refreshIndexerDownloadClientMappingCatalog, settingsSection]);
  const showPluginsLink =
    settingsSection === "downloadClients" ||
    settingsSection === "indexers" ||
    settingsSection === "notifications" ||
    settingsSection === "subtitles";
  const subscribeToProviderCatalog = showPluginsLink;
  // Surfaces that embed the FilteredPluginList manage plugins inline, so they
  // don't need the shortcut to the standalone Plugins page.
  const showPluginsShortcut =
    showPluginsLink &&
    settingsSection !== "indexers" &&
    settingsSection !== "downloadClients" &&
    settingsSection !== "notifications" &&
    settingsSection !== "subtitles";
  // Pages that render an inline plugins rail anchored to the top of the content
  // pane.
  const showReferenceRail =
    settingsSection === "indexers" ||
    settingsSection === "downloadClients" ||
    settingsSection === "notifications" ||
    settingsSection === "subtitles";
  const referenceContentWidth = showReferenceRail
    ? settingsSection === "indexers"
      ? indexerSettingsTab === "search"
        ? INDEXER_SEARCH_FILTERED_PLUGIN_CONTENT_WIDTH
        : INDEXERS_FILTERED_PLUGIN_CONTENT_WIDTH
      : STANDARD_FILTERED_PLUGIN_CONTENT_WIDTH
    : null;
  const settingsContentRef = useRef<HTMLElement | null>(null);
  const settingsPaneRef = useRef<HTMLDivElement | null>(null);
  const referencePanel = useGutterPanel(
    settingsContentRef,
    settingsPaneRef,
    showReferenceRail ? SETTINGS_PLUGINS_PANEL_SIZE : null,
    settingsSection,
  );
  const setReferencePanelOpen = referencePanel.setOpen;
  // The plugin lists are portaled into the panel from the section containers,
  // so the panel's context has to wrap the content they render from.
  const referencePanelContext = useMemo(
    () => ({ close: () => setReferencePanelOpen(false) }),
    [setReferencePanelOpen],
  );

  const settingsSectionLabel =
    settingsSection === "profile"
      ? t("settings.profile")
      : settingsSection === "general"
        ? t("settings.general")
        : settingsSection === "backups"
          ? t("settings.backups")
          : settingsSection === "security"
            ? t("nav.securityAccess")
            : settingsSection === "users"
              ? t("settings.users")
              : settingsSection === "mediaServers"
                ? t("settings.mediaServers")
                : settingsSection === "indexers"
                  ? t("settings.indexers")
                  : settingsSection === "downloadClients"
                    ? t("settings.downloadClients")
                    : settingsSection === "proxies"
                      ? t("settings.proxies")
                      : settingsSection === "rules"
                        ? t("settings.rulesScoring")
                        : settingsSection === "maintenanceRules"
                          ? maintenanceRulesHidden
                            ? t("settings.rulesScoring")
                            : t("settings.maintenanceRules")
                          : settingsSection === "requestRules"
                            ? requestRulesHidden
                              ? t("settings.rulesScoring")
                              : t("settings.requestRules")
                            : settingsSection === "plugins"
                              ? t("settings.plugins")
                              : settingsSection === "scripts"
                                ? t("settings.scripts")
                                : settingsSection === "notifications"
                                  ? t("settings.notifications")
                                  : settingsSection === "post-processing"
                                    ? t("settings.postProcessing")
                                    : settingsSection === "subtitles"
                                      ? t("settings.subtitles")
                                      : settingsSection === "delayProfiles"
                                        ? t("settings.delayProfiles")
                                        : settingsSection === "titleTags"
                                          ? t("settings.titleTags")
                                          : settingsSection === "acquisition"
                                            ? t("settings.acquisition")
                                            : settingsSection === "k3s"
                                              ? t("settings.k3s.title")
                                              : t("settings.qualityProfiles");
  const primarySettingsNav = [
    {
      section: "profile" as const,
      label: t("settings.profile"),
      icon: User,
      visible: true,
    },
    {
      section: "general" as const,
      label: t("settings.general"),
      icon: Settings2,
      visible: canManageSystemSettings,
    },
    {
      section: "qualityProfiles" as const,
      label: t("settings.qualityProfiles"),
      icon: SlidersHorizontal,
      visible: canManageCatalogSettings,
    },
    {
      section: "delayProfiles" as const,
      label: t("settings.delayProfiles"),
      icon: Timer,
      visible: canManageCatalogSettings,
    },
    {
      section: "titleTags" as const,
      label: t("settings.titleTags"),
      icon: Tag,
      visible: canManageCatalogSettings,
    },
    {
      section: "plugins" as const,
      label: t("settings.plugins"),
      icon: Puzzle,
      visible: canManageSystemSettings,
    },
    {
      section: "scripts" as const,
      label: t("settings.scripts"),
      icon: SquareTerminal,
      visible: canManageSystemSettings,
    },
  ].filter((item) => item.visible);
  // Both kinds of rule are panes of one page, so both carry its gutter.
  const isRulesSection =
    settingsSection === "rules" ||
    settingsSection === "maintenanceRules" ||
    settingsSection === "requestRules";
  const usesAutomationHeader =
    isRulesSection ||
    settingsSection === "subtitles" ||
    settingsSection === "post-processing" ||
    settingsSection === "acquisition";
  const usesIntegrationsHeader =
    settingsSection === "downloadClients" ||
    settingsSection === "indexers" ||
    settingsSection === "proxies" ||
    settingsSection === "mediaServers" ||
    settingsSection === "notifications";
  const usesAccessHeader =
    settingsSection === "security" || settingsSection === "users";
  const usesSystemHeader =
    usesAccessHeader ||
    settingsSection === "backups" ||
    settingsSection === "k3s";
  const SettingsSectionIcon = (() => {
    switch (settingsSection) {
      case "rules":
        return SlidersHorizontal;
      case "maintenanceRules":
        return maintenanceRulesHidden ? SlidersHorizontal : Wrench;
      case "requestRules":
        return requestRulesHidden ? SlidersHorizontal : Inbox;
      case "post-processing":
        return FolderCog;
      case "subtitles":
        return Captions;
      case "acquisition":
        return Rss;
      case "indexers":
        return Database;
      case "downloadClients":
        return Download;
      case "proxies":
        return Network;
      case "mediaServers":
        return Server;
      case "notifications":
        return Bell;
      case "security":
        return ShieldCheck;
      case "users":
        return Users;
      case "backups":
        return Archive;
      case "k3s":
        return Container;
      default:
        return (
          primarySettingsNav.find((item) => item.section === settingsSection)
            ?.icon ?? Settings2
        );
    }
  })();
  // The Maintenance Rules panes are pages in their own right, so the header
  // and the breadcrumb name the pane rather than the section that hosts it.
  // The rule list is the page itself rather than a pane of it, so it adds no
  // crumb and keeps the page's icon.
  const activeMaintenancePane =
    settingsSection === "maintenanceRules" &&
    !maintenanceRulesHidden &&
    maintenanceRulesSection !== "rules"
      ? MAINTENANCE_RULES_SECTIONS.find(
          (item) => item.section === maintenanceRulesSection,
        )
      : undefined;
  const activePane = activeMaintenancePane;
  const pageLabel = activePane ? t(activePane.labelKey) : settingsSectionLabel;
  const PageIcon = activePane ? activePane.icon : SettingsSectionIcon;
  const breadcrumbRootLabel = usesAutomationHeader
    ? t("nav.group.automation")
    : usesIntegrationsHeader
      ? t("nav.group.integrations")
      : usesSystemHeader
        ? t("nav.group.system")
        : t("nav.settings");

  useProviderCatalogSubscription(
    useCallback((families: ProviderCatalogFamily[]) => {
      setProviderCatalogVersions((previous) => {
        const uniqueFamilies = [...new Set(families)];
        if (uniqueFamilies.length === 0) {
          return previous;
        }

        const next = { ...previous };
        for (const family of uniqueFamilies) {
          next[family] += 1;
        }
        return next;
      });
    }, []),
    subscribeToProviderCatalog,
  );

  // The Rules rail only becomes a side column at 2xl; below that it is a
  // full-width strip, so the row has to stack or the strip takes the whole
  // row and leaves the page content zero wide.
  const showSectionSubnav = isRulesSection && rulesSections.length >= 2;

  return (
    <div
      className={cn(
        "flex min-h-0 w-full flex-1 flex-col overflow-visible bg-transparent min-[1280px]:overflow-hidden",
        showSectionSubnav ? "2xl:flex-row" : "md:flex-row",
      )}
    >
      {isRulesSection ? (
        <RulesSubnav
          activeSection={effectiveRulesSection}
          maintenanceRulesSection={maintenanceRulesSection}
          sections={rulesSections}
          t={t}
        />
      ) : null}
      <main
        ref={settingsContentRef}
        data-slot="settings-main-scroll"
        className={cn(
          "min-w-0 flex-1 overflow-visible bg-transparent min-[1280px]:overflow-y-auto",
          showReferenceRail && "[scrollbar-gutter:stable]",
        )}
      >
        <div
          ref={settingsPaneRef}
          style={
            referenceContentWidth
              ? { maxWidth: referenceContentWidth }
              : undefined
          }
          className={cn(
            "mx-auto w-full px-4 py-5 pb-[calc(env(safe-area-inset-bottom)+5rem)] sm:px-6 md:px-[30px] md:py-[26px] md:pb-[60px]",
            showReferenceRail
              ? null
              : settingsSection === "rules" ||
                  settingsSection === "maintenanceRules" ||
                  settingsSection === "requestRules" ||
                  settingsSection === "post-processing"
                ? "max-w-none"
                : settingsSection === "users"
                  ? "max-w-[1620px]"
                  : "max-w-[1280px]",
          )}
        >
          <div className="contents">
            <div className={showReferenceRail ? "min-w-0" : "contents"}>
              <div
                className={cn(
                  "mb-4 flex items-center gap-1.5 text-[12.5px] text-[var(--scry-faint)]",
                  // The bar above says it there, except for the way back up.
                  !activePane && "max-xl:hidden",
                )}
              >
                <span>{breadcrumbRootLabel}</span>
                <ChevronRight className="h-3.5 w-3.5" />
                {activePane ? (
                  <>
                    <Link
                      to={buildRulesPath("maintenance")}
                      className="transition hover:text-[var(--scry-ink2)]"
                    >
                      {settingsSectionLabel}
                    </Link>
                    <ChevronRight className="h-3.5 w-3.5" />
                  </>
                ) : null}
                <span className="font-semibold text-[var(--scry-accent-text)]">
                  {pageLabel}
                </span>
              </div>
              <div
                className={cn(
                  "mb-6 flex gap-3",
                  // The plugins button is small enough to share the title's row
                  // on any screen; other header actions stack below it on phones.
                  showReferenceRail
                    ? "flex-row items-center justify-between"
                    : "flex-col sm:flex-row sm:items-center sm:justify-between",
                )}
              >
                <div className="flex min-w-0 items-center gap-4">
                  <div className="flex shrink-0 items-center text-[var(--scry-muted)]">
                    <PageIcon className="h-[23px] w-[23px]" />
                  </div>
                  <div className="min-w-0">
                    <h1 className="flex flex-wrap items-center gap-2.5 text-[25px] font-bold tracking-normal text-[var(--scry-ink2)]">
                      {pageLabel}
                    </h1>
                    {!usesAutomationHeader &&
                    !usesIntegrationsHeader &&
                    !usesSystemHeader &&
                    settingsSection !== "profile" &&
                    settingsSection !== "general" &&
                    settingsSection !== "qualityProfiles" &&
                    settingsSection !== "delayProfiles" &&
                    settingsSection !== "titleTags" &&
                    settingsSection !== "plugins" &&
                    settingsSection !== "scripts" ? (
                      <p className="mt-1 max-w-[640px] text-[13.5px] text-[var(--scry-muted)]">
                        {t("settings.sectionTitle", {
                          section: settingsSectionLabel,
                        })}
                      </p>
                    ) : null}
                  </div>
                </div>
                {showReferenceRail ? (
                  <GutterPanelButton
                    panelId={SETTINGS_PLUGINS_PANEL_ID}
                    label={t("settings.plugins")}
                    icon={<Puzzle className="h-4 w-4" />}
                    open={referencePanel.open}
                    onOpenChange={setReferencePanelOpen}
                  />
                ) : settingsSection === "plugins" ? (
                  <div
                    id={SETTINGS_HEADER_ACTIONS_SLOT_ID}
                    className="flex min-h-10 shrink-0 flex-wrap items-center justify-end gap-2 sm:min-w-[29rem]"
                  />
                ) : showPluginsShortcut ? (
                  <Button
                    asChild
                    variant="secondary"
                    className="h-10 shrink-0 rounded-[10px] px-3 text-[13px]"
                  >
                    <Link to="/settings/plugins">{t("settings.plugins")}</Link>
                  </Button>
                ) : null}
              </div>
              {settingsSection === "indexers" ? (
                <IndexerSettingsTabs activeTab={indexerSettingsTab} t={t} />
              ) : null}
              <GutterPanelContext.Provider
                value={showReferenceRail ? referencePanelContext : null}
              >
                <Suspense
                  fallback={
                    <div className="py-6 text-sm text-[var(--scry-muted3)]">
                      {t("label.loading")}
                    </div>
                  }
                >
                  {settingsSection === "profile" ? (
                    <SettingsProfileContainer
                      userId={userId}
                      username={username}
                    />
                  ) : settingsSection === "general" ? (
                    <SettingsOverviewContainer
                      availableLanguages={availableLanguages}
                      selectedLanguage={selectedLanguage}
                      uiLanguage={uiLanguage}
                      onSelectLanguage={onSelectLanguage}
                    />
                  ) : settingsSection === "backups" ? (
                    <SettingsBackupsContainer />
                  ) : settingsSection === "k3s" ? (
                    <SettingsK3sContainer uiLanguage={uiLanguage} />
                  ) : settingsSection === "security" ? (
                    <SettingsSecurityContainer />
                  ) : settingsSection === "users" ? (
                    <SettingsUsersContainer />
                  ) : settingsSection === "mediaServers" ? (
                    <SettingsMediaServersContainer />
                  ) : settingsSection === "indexers" ? (
                    <>
                      {indexerSettingsTab === "seedingProfiles" ? (
                        <SettingsSeedingProfilesContainer />
                      ) : indexerSettingsTab === "search" ? (
                        <SettingsIndexerSearchContainer />
                      ) : indexerSettingsTab === "clients" ? (
                        <SettingsIndexerClientsContainer />
                      ) : (
                        <SettingsIndexersContainer
                          indexerSettingsTab={indexerSettingsTab}
                          providerCatalogVersion={
                            providerCatalogVersions.INDEXER
                          }
                          indexerDownloadClientMappingCatalogResource={
                            indexerDownloadClientMappingCatalogResource
                          }
                          updateIndexerDownloadClientMappingCatalog={
                            updateIndexerDownloadClientMappingCatalog
                          }
                          refreshIndexerDownloadClientMappingCatalog={
                            refreshIndexerDownloadClientMappingCatalog
                          }
                        />
                      )}
                    </>
                  ) : settingsSection === "downloadClients" ? (
                    <SettingsDownloadClientsContainer
                      providerCatalogVersion={
                        providerCatalogVersions.DOWNLOAD_CLIENT +
                        providerCatalogVersions.ARCHIVE_EXTRACTOR
                      }
                      onDownloadClientsChanged={
                        refreshIndexerDownloadClientMappingCatalog
                      }
                    />
                  ) : settingsSection === "rules" ? (
                    <SettingsRulesContainer
                      canManageCatalogSettings={canManageCatalogSettings}
                      canManageSystemSettings={canManageSystemSettings}
                    />
                  ) : maintenanceRulesHidden || requestRulesHidden ? (
                    <>
                      <p
                        id="settings-rules-experimental-hint"
                        className="mb-4 rounded border border-[var(--scry-info-border)] bg-[var(--scry-info-bg)] px-3 py-2 text-sm text-[var(--scry-info-text)]"
                      >
                        {t("settings.rulesExperimentalOff")}
                      </p>
                      <SettingsRulesContainer
                        canManageCatalogSettings={canManageCatalogSettings}
                        canManageSystemSettings={canManageSystemSettings}
                      />
                    </>
                  ) : settingsSection === "maintenanceRules" ? (
                    <SettingsMaintenanceRulesContainer
                      section={maintenanceRulesSection}
                    />
                  ) : settingsSection === "requestRules" ? (
                    <SettingsRequestRulesContainer />
                  ) : settingsSection === "plugins" ? (
                    <SettingsPluginsContainer />
                  ) : settingsSection === "scripts" ? (
                    <SettingsScriptsContainer />
                  ) : settingsSection === "proxies" ? (
                    <SettingsProxiesContainer />
                  ) : settingsSection === "notifications" ? (
                    <SettingsNotificationsContainer
                      providerCatalogVersion={
                        providerCatalogVersions.NOTIFICATION
                      }
                    />
                  ) : settingsSection === "post-processing" ? (
                    <SettingsPostProcessingContainer />
                  ) : settingsSection === "subtitles" ? (
                    <SettingsSubtitlesContainer
                      providerCatalogVersion={providerCatalogVersions.SUBTITLE}
                    />
                  ) : settingsSection === "delayProfiles" ? (
                    <SettingsDelayProfilesContainer />
                  ) : settingsSection === "titleTags" ? (
                    <SettingsTitleTagsContainer
                      canManageCatalogSettings={canManageCatalogSettings}
                    />
                  ) : settingsSection === "acquisition" ? (
                    <SettingsAcquisitionContainer />
                  ) : (
                    <SettingsQualityProfilesContainer />
                  )}
                </Suspense>
              </GutterPanelContext.Provider>
            </div>
            {showReferenceRail ? (
              <GutterPanel
                id={SETTINGS_PLUGINS_PANEL_ID}
                label={t("settings.plugins")}
                frame={referencePanel.frame}
                open={referencePanel.open}
                onOpenChange={setReferencePanelOpen}
              >
                <div
                  id={SETTINGS_REFERENCE_SLOT_ID}
                  data-slot="settings-reference"
                  className="min-w-0"
                />
              </GutterPanel>
            ) : null}
          </div>
        </div>
      </main>
    </div>
  );
});
