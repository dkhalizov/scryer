import { useMemo } from "react";
import { useQuery } from "urql";
import { calendarEpisodesQuery } from "@/lib/graphql/queries";
import { useTranslate } from "@/lib/context/translate-context";
import { NextPoster } from "./poster";
import "./home.css";

export type CalendarEpisode = {
  id: string;
  titleId: string;
  titleName: string;
  titleFacet: string | null;
  seasonNumber: number | null;
  episodeNumber: number | null;
  episodeTitle: string | null;
  imageUrl: string | null;
  airDate: string | null;
  monitored: boolean;
  mediaAvailability: { state: string; primaryQualityLabel: string | null } | null;
};

export function isoDate(date: Date) {
  const y = date.getFullYear();
  const m = String(date.getMonth() + 1).padStart(2, "0");
  const d = String(date.getDate()).padStart(2, "0");
  return `${y}-${m}-${d}`;
}

export function upcomingWindow(now: Date, days: number) {
  const start = new Date(now.getFullYear(), now.getMonth(), now.getDate());
  const end = new Date(start);
  end.setDate(end.getDate() + days);
  return { start, end };
}

/** "Sun 20 Dec"; air dates are date-only, so parse them as local days. */
export function dayLabel(airDate: string) {
  const [y, m, d] = airDate.slice(0, 10).split("-").map(Number);
  const date = new Date(y, m - 1, d);
  return date.toLocaleDateString(undefined, { weekday: "short", day: "numeric", month: "short" });
}

function availability(episode: CalendarEpisode, today: string) {
  const state = episode.mediaAvailability?.state;
  if (state === "AVAILABLE") return ["calendarList.arrived", "var(--arrived)"] as const;
  if (!episode.monitored || state === "UNMONITORED") return ["calendarList.notWatching", "var(--muted)"] as const;
  if ((episode.airDate ?? "").slice(0, 10) < today) return ["calendarList.notFound", "var(--problem-fg)"] as const;
  return ["calendarList.coming", "var(--muted)"] as const;
}

export default function CalendarListView() {
  const t = useTranslate();
  const now = useMemo(() => new Date(), []);
  const range = useMemo(() => {
    const start = new Date(now.getFullYear(), now.getMonth(), now.getDate() - 7);
    const end = new Date(now.getFullYear(), now.getMonth(), now.getDate() + 21);
    return { start, end };
  }, [now]);
  const [{ data, fetching, error }] = useQuery<{ calendarEpisodes: CalendarEpisode[] }>({
    query: calendarEpisodesQuery,
    variables: { startDate: isoDate(range.start), endDate: isoDate(range.end) },
    // Cached days show at once when Calendar is opened again, then refresh.
    requestPolicy: "cache-and-network",
  });

  const days = useMemo(() => {
    const byDay = new Map<string, CalendarEpisode[]>();
    for (const episode of data?.calendarEpisodes ?? []) {
      if (!episode.airDate) continue;
      const key = episode.airDate.slice(0, 10);
      byDay.set(key, [...(byDay.get(key) ?? []), episode]);
    }
    return [...byDay.entries()].sort(([a], [b]) => a.localeCompare(b));
  }, [data]);
  const today = isoDate(now);

  return (
    <div className="nx nx-page">
      <h1>{t("calendarList.title")}</h1>
      <p style={{ color: "var(--muted)", marginTop: 8 }}>{t("calendarList.subtitle")}</p>
      {error ? <p className="nx-empty">{t("home.loadFailed", { message: error.message })}</p> : null}
      {fetching && !data ? <p className="nx-empty">{t("calendarList.loading")}</p> : null}
      {data && days.length === 0 ? <p className="nx-empty">{t("calendarList.empty")}</p> : null}
      <div style={{ marginTop: 24, maxWidth: 980 }}>
        {days.map(([day, episodes]) => (
          <section key={day} className="nx-section" style={{ marginTop: 24 }}>
            <h2>
              {day === today ? t("calendarList.today") : dayLabel(day)}
              {day < today ? <span>{t("calendarList.aired")}</span> : null}
            </h2>
            <ul className="nx-list">
              {episodes.map((episode) => {
                const [label, color] = availability(episode, today);
                return (
                  <li key={episode.id} style={{ display: "grid", gridTemplateColumns: "40px minmax(0,1fr) auto", gap: 16, alignItems: "center" }}>
                    <NextPoster name={episode.titleName} facet={episode.titleFacet} small />
                    <span>
                      <b style={{ color: "var(--ink)", fontWeight: 600 }}>{episode.titleName}</b>{" "}
                      <span className="num">
                        S{episode.seasonNumber} E{episode.episodeNumber}
                      </span>
                      {episode.episodeTitle ? <span style={{ color: "var(--muted)" }}> · {episode.episodeTitle}</span> : null}
                    </span>
                    <span style={{ color, fontWeight: 600, fontSize: 14 }}>{t(label)}</span>
                  </li>
                );
              })}
            </ul>
          </section>
        ))}
      </div>
    </div>
  );
}
