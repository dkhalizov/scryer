import type { ViewId } from "@/components/root/types";
import {
  preloadableLazy,
  preloadAhead,
  preloadOpenedPage,
} from "@/lib/utils/preloadable-lazy";

// Every page of the shell is its own chunk. Only the shell imports this list:
// the bundler then knows what a page can take from the shell, instead of
// cutting everything they share into a hundred small files.

// P93: Home, Library and the calendar list replace the dashboard, the catalog
// landing and the month grid.
export const HomeView = preloadableLazy(
  () => import("@/components/views/home/home-view"),
);
export const LibraryView = preloadableLazy(
  () => import("@/components/views/home/library-view"),
);
export const CalendarListView = preloadableLazy(
  () => import("@/components/views/home/calendar-list-view"),
);
export const MediaContentContainer = preloadableLazy(() =>
  import("@/components/containers/media-content-container").then((m) => ({
    default: m.MediaContentContainer,
  })),
);
export const RequestsContainer = preloadableLazy(() =>
  import("@/components/containers/requests-container").then((m) => ({
    default: m.RequestsContainer,
  })),
);
export const SettingsContainer = preloadableLazy(() =>
  import("@/components/containers/settings/settings-container").then((m) => ({
    default: m.SettingsContainer,
  })),
);
export const NotFoundPage = preloadableLazy(
  () => import("@/src/pages/not-found"),
);
export const ActivityContainer = preloadableLazy(() =>
  import("@/components/containers/activity-container").then((m) => ({
    default: m.ActivityContainer,
  })),
);
export const TitleHistoryContainer = preloadableLazy(() =>
  import("@/components/containers/title-history-container").then((m) => ({
    default: m.TitleHistoryContainer,
  })),
);
export const SystemContainer = preloadableLazy(() =>
  import("@/components/containers/system-container").then((m) => ({
    default: m.SystemContainer,
  })),
);
export const WantedContainer = preloadableLazy(() =>
  import("@/components/containers/wanted-container").then((m) => ({
    default: m.WantedContainer,
  })),
);
export const DiscoveryContainer = preloadableLazy(() =>
  import("@/components/containers/discovery-container").then((m) => ({
    default: m.DiscoveryContainer,
  })),
);
export const ListsContainer = preloadableLazy(() =>
  import("@/components/containers/lists-container").then((m) => ({
    default: m.ListsContainer,
  })),
);
export const PendingImportsContainer = preloadableLazy(() =>
  import("@/components/containers/pending-imports-container").then((m) => ({
    default: m.PendingImportsContainer,
  })),
);
export const ApiExplorerContainer = preloadableLazy(
  () => import("@/components/containers/api-explorer-container"),
);

const VIEW_CHUNKS: Partial<Record<ViewId, { preload(): Promise<void> }>> = {
  dashboard: HomeView,
  library: LibraryView,
  calendar: CalendarListView,
  movies: MediaContentContainer,
  series: MediaContentContainer,
  anime: MediaContentContainer,
  requests: RequestsContainer,
  settings: SettingsContainer,
  activity: ActivityContainer,
  system: SystemContainer,
  logs: SystemContainer,
  wanted: WantedContainer,
  discovery: DiscoveryContainer,
  lists: ListsContainer,
};

/** Fetches the opened page's chunks ahead of the shell showing it. */
export function preloadView(view: ViewId) {
  const chunk = VIEW_CHUNKS[view];
  if (chunk) preloadOpenedPage(chunk);
}

/** The pages one click away. */
export function preloadMainViews() {
  void preloadAhead([
    HomeView,
    LibraryView,
    CalendarListView,
    MediaContentContainer,
    WantedContainer,
    ActivityContainer,
  ]);
}
