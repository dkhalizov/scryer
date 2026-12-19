// Redesigned UI (P92), mounted at /next beside the current UI. Demo phase:
// it reads live data and changes nothing; every action button says so.
import { createContext, useCallback, useContext, useEffect, useState, type FormEvent } from "react";
import { Link, NavLink, Navigate, Route, Routes, useNavigate } from "react-router";
import { CalendarDays, House, Library as LibraryIcon, Moon, Search, Settings, Sun } from "lucide-react";
import { useAuth } from "@/lib/hooks/use-auth";
import "@fontsource-variable/bricolage-grotesque/standard.css";
import "./next.css";
import { NextHome } from "./home";
import { NextLibrary } from "./library";
import { NextCalendar } from "./calendar";
import { NextSettings } from "./settings";

type Mode = "bright" | "evening";
const MODE_KEY = "scryer-next-mode";

const DemoContext = createContext<(action: string) => void>(() => {});
/** Action buttons call this instead of a mutation while the redesign is a demo. */
export function useDemoAction() {
  return useContext(DemoContext);
}

function initialMode(): Mode {
  const stored = window.localStorage.getItem(MODE_KEY);
  if (stored === "bright" || stored === "evening") return stored;
  return window.matchMedia("(prefers-color-scheme: dark)").matches ? "evening" : "bright";
}

const PLACES = [
  { to: "/next", label: "Home", icon: House, end: true },
  { to: "/next/library", label: "Library", icon: LibraryIcon, end: false },
  { to: "/next/calendar", label: "Calendar", icon: CalendarDays, end: false },
  { to: "/next/settings", label: "Settings", icon: Settings, end: false },
];

export default function NextApp() {
  const { user, loading, effectiveFormLoginEnabled } = useAuth();
  const navigate = useNavigate();
  const [mode, setMode] = useState<Mode>(initialMode);
  const [notice, setNotice] = useState<string | null>(null);
  const [query, setQuery] = useState("");

  useEffect(() => {
    window.localStorage.setItem(MODE_KEY, mode);
  }, [mode]);

  useEffect(() => {
    if (!notice) return;
    const timer = window.setTimeout(() => setNotice(null), 2600);
    return () => window.clearTimeout(timer);
  }, [notice]);

  const demoAction = useCallback((action: string) => {
    setNotice(`${action}: not sent. The demo only reads your data.`);
  }, []);

  if (!loading && !user && effectiveFormLoginEnabled === true) {
    return <Navigate to="/login" replace />;
  }

  const submitSearch = (event: FormEvent) => {
    event.preventDefault();
    navigate(`/next/library?q=${encodeURIComponent(query.trim())}`);
  };

  return (
    <DemoContext.Provider value={demoAction}>
      <div className="nx" data-mode={mode}>
        <header className="nx-top">
          <Link to="/next" className="nx-brand">
            <i aria-hidden="true" />
            Scryer
          </Link>
          <nav className="nx-tabs" aria-label="Main">
            {PLACES.map((place) => (
              <NavLink key={place.to} to={place.to} end={place.end}>
                {place.label}
              </NavLink>
            ))}
          </nav>
          <form className="nx-search" role="search" onSubmit={submitSearch}>
            <Search size={18} aria-hidden="true" />
            <input
              value={query}
              onChange={(event) => setQuery(event.target.value)}
              placeholder="Search your library"
              aria-label="Search your library"
            />
          </form>
          <span className="nx-demo" title="This preview reads live data and changes nothing">
            Preview, read-only
          </span>
          <button
            type="button"
            className="nx-icon-btn"
            onClick={() => setMode(mode === "bright" ? "evening" : "bright")}
            aria-label={mode === "bright" ? "Switch to dark" : "Switch to light"}
          >
            {mode === "bright" ? <Moon size={18} /> : <Sun size={18} />}
          </button>
          <button type="button" className="nx-btn" onClick={() => demoAction("Add")}>
            + Add
          </button>
        </header>

        <Routes>
          <Route index element={<NextHome />} />
          <Route path="library" element={<NextLibrary />} />
          <Route path="calendar" element={<NextCalendar />} />
          <Route path="settings" element={<NextSettings />} />
          <Route path="*" element={<Navigate to="/next" replace />} />
        </Routes>

        <nav className="nx-bottom" aria-label="Main">
          {PLACES.map((place) => (
            <NavLink key={place.to} to={place.to} end={place.end}>
              <place.icon size={20} aria-hidden="true" />
              {place.label}
            </NavLink>
          ))}
        </nav>

        {notice ? (
          <div className="nx-toast" role="status">
            {notice}
          </div>
        ) : null}
      </div>
    </DemoContext.Provider>
  );
}
