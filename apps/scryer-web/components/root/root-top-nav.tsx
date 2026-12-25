// P93: the four places (Home, Library, Calendar, Settings) as top tabs on a
// desktop and a bottom bar on a phone. Every other view lives under Settings,
// whose full section menu is the existing sidebar.
import { useEffect, useState } from "react";
import { CalendarDays, House, Library, Moon, Plus, Settings, Sun } from "lucide-react";
import type { ContentSettingsSection, ViewId } from "@/components/root/types";
import { useTranslate } from "@/lib/context/translate-context";
import { useSearchCatalog } from "@/lib/context/search-context";
import { useGlobalStatus } from "@/lib/context/global-status-context";
import { useUiSettings } from "@/lib/context/ui-settings-context";
import { useTheme } from "next-themes";
import { getPalette } from "@/lib/palettes";
import { isDarkTheme } from "@/lib/theme";
import { cn } from "@/lib/utils";

export type TopPlace = "home" | "library" | "calendar" | "settings";

const PLACES: { id: TopPlace; view: ViewId; labelKey: string; icon: typeof House }[] = [
  { id: "home", view: "dashboard", labelKey: "topNav.home", icon: House },
  { id: "library", view: "library", labelKey: "topNav.library", icon: Library },
  { id: "calendar", view: "calendar", labelKey: "topNav.calendar", icon: CalendarDays },
  { id: "settings", view: "settings", labelKey: "topNav.settings", icon: Settings },
];

const HOME_VIEWS = new Set<ViewId>(["dashboard", "activity"]);
const LIBRARY_VIEWS = new Set<ViewId>(["library", "movies", "series", "anime", "wanted", "discovery", "requests"]);

export function topPlaceForView(view: ViewId, contentSettingsSection: ContentSettingsSection): TopPlace {
  if (HOME_VIEWS.has(view)) return "home";
  if (view === "calendar") return "calendar";
  if (LIBRARY_VIEWS.has(view)) {
    // A catalog's own settings pages belong to Settings.
    const isCatalog = view === "movies" || view === "series" || view === "anime";
    return isCatalog && contentSettingsSection !== "overview" ? "settings" : "library";
  }
  return "settings";
}

/** Views that show the full settings menu beside their content. */
export function showsSettingsMenu(view: ViewId, contentSettingsSection: ContentSettingsSection): boolean {
  if (view === "dashboard" || view === "library" || view === "calendar") return false;
  const isCatalog = view === "movies" || view === "series" || view === "anime";
  return !(isCatalog && contentSettingsSection === "overview");
}

type NavigateTo = (view: ViewId) => void;
/** The places this user may open. */
type AllowedPlaces = Record<TopPlace, boolean>;

function hrefFor(view: ViewId) {
  return view === "dashboard" ? "/dashboard" : `/${view}`;
}

export function RootTopTabs({ current, places, onNavigate }: { current: TopPlace | null; places: AllowedPlaces; onNavigate: NavigateTo }) {
  const t = useTranslate();
  return (
    <nav aria-label={t("topNav.main")} className="flex items-center gap-1">
      {PLACES.filter((place) => places[place.id]).map((place) => (
        <a
          key={place.id}
          href={hrefFor(place.view)}
          aria-current={current === place.id ? "page" : undefined}
          onClick={(event) => {
            if (event.metaKey || event.ctrlKey || event.shiftKey || event.button !== 0) return;
            event.preventDefault();
            onNavigate(place.view);
          }}
          className={cn(
            "rounded-full px-3.5 py-2 text-[15px] font-semibold text-muted-foreground no-underline transition-colors hover:bg-muted hover:text-foreground",
            current === place.id && "bg-foreground text-background hover:bg-foreground hover:text-background",
          )}
        >
          {t(place.labelKey)}
        </a>
      ))}
    </nav>
  );
}

export function RootTopActions({ canAdd }: { canAdd: boolean }) {
  const t = useTranslate();
  const { resolvedTheme } = useTheme();
  const { changeAppearance, appearanceSaving, appearanceSettings } = useUiSettings();
  const setGlobalStatus = useGlobalStatus();
  const { openGlobalSearchPanel } = useSearchCatalog();
  const [mounted, setMounted] = useState(false);
  useEffect(() => setMounted(true), []);
  const dark = mounted && isDarkTheme(resolvedTheme);
  // A named palette is always light or always dark, so there is no switch.
  const canSwitchTheme = getPalette(appearanceSettings.palette).mode === null;

  return (
    <div className="flex items-center gap-2">
      {mounted && canSwitchTheme ? (
        <button
          id="root-theme-toggle"
          type="button"
          disabled={appearanceSaving}
          onClick={async () => {
            // The theme is a saved profile setting, so it changes the way the
            // appearance settings do.
            if ((await changeAppearance({ theme: dark ? "LIGHT" : "DARK" })) === "failed") {
              setGlobalStatus(t("palette.saveFailed"), { level: "ERROR" });
            }
          }}
          aria-label={dark ? t("topNav.toLight") : t("topNav.toDark")}
          className="grid size-10 place-items-center rounded-[10px] border border-border bg-card text-foreground transition-colors hover:bg-muted focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
        >
          {dark ? <Sun className="size-[18px]" /> : <Moon className="size-[18px]" />}
        </button>
      ) : null}
      {canAdd ? <button
        id="root-add-title"
        type="button"
        onClick={() => openGlobalSearchPanel(true)}
        className="hidden h-10 items-center gap-1.5 rounded-[10px] bg-primary px-4 font-semibold text-primary-foreground transition-colors hover:bg-primary/85 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring sm:inline-flex"
      >
        <Plus className="size-4" aria-hidden="true" />
        {t("topNav.add")}
      </button> : null}
    </div>
  );
}

export function RootBottomBar({ current, places, canAdd, onNavigate }: { current: TopPlace | null; places: AllowedPlaces; canAdd: boolean; onNavigate: NavigateTo }) {
  const t = useTranslate();
  const { openGlobalSearchPanel } = useSearchCatalog();
  const [home, library, calendar, settings] = PLACES;
  const item = (place: (typeof PLACES)[number]) => places[place.id] ? (
    <a
      key={place.id}
      href={hrefFor(place.view)}
      aria-current={current === place.id ? "page" : undefined}
      onClick={(event) => {
        if (event.metaKey || event.ctrlKey || event.shiftKey || event.button !== 0) return;
        event.preventDefault();
        onNavigate(place.view);
      }}
      className={cn(
        "grid justify-items-center gap-1 px-2 py-1.5 text-xs font-semibold text-muted-foreground no-underline",
        current === place.id && "text-foreground",
      )}
    >
      <place.icon className="size-5" aria-hidden="true" />
      {t(place.labelKey)}
    </a>
  ) : null;
  return (
    <nav
      aria-label={t("topNav.main")}
      data-slot="root-bottom-bar"
      className="fixed inset-x-0 bottom-0 z-40 flex h-[var(--bottom-bar-height)] items-center justify-around border-t border-border bg-card pb-safe min-[1024px]:hidden"
    >
      {item(home)}
      {item(library)}
      {canAdd ? <button
        type="button"
        onClick={() => openGlobalSearchPanel(true)}
        aria-label={t("topNav.add")}
        className="grid size-11 place-items-center rounded-full bg-primary text-primary-foreground"
      >
        <Plus className="size-5" aria-hidden="true" />
      </button> : null}
      {item(calendar)}
      {item(settings)}
    </nav>
  );
}
