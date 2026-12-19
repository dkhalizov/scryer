import { useMemo } from "react";
import { useQuery } from "urql";
import { calendarEpisodesQuery } from "@/lib/graphql/queries";
import { NextPoster } from "./poster";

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
  if (state === "AVAILABLE") return ["Arrived", "var(--arrived)"] as const;
  if (!episode.monitored || state === "UNMONITORED") return ["Not watching", "var(--muted)"] as const;
  if ((episode.airDate ?? "") < today) return ["Not found yet", "var(--problem-fg)"] as const;
  return ["Coming", "var(--muted)"] as const;
}

export function NextCalendar() {
  const now = useMemo(() => new Date(), []);
  const range = useMemo(() => {
    const start = new Date(now.getFullYear(), now.getMonth(), now.getDate() - 7);
    const end = new Date(now.getFullYear(), now.getMonth(), now.getDate() + 21);
    return { start, end };
  }, [now]);
  const [{ data, fetching, error }] = useQuery<{ calendarEpisodes: CalendarEpisode[] }>({
    query: calendarEpisodesQuery,
    variables: { startDate: isoDate(range.start), endDate: isoDate(range.end) },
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
    <main className="nx-page">
      <h1>Calendar</h1>
      <p style={{ color: "var(--muted)", marginTop: 8 }}>Last week, and the next three weeks of episodes.</p>
      {error ? <p className="nx-empty">Could not load: {error.message}</p> : null}
      {fetching && !data ? <p className="nx-empty">Loading…</p> : null}
      {data && days.length === 0 ? <p className="nx-empty">Nothing airs in these four weeks.</p> : null}
      <div style={{ marginTop: 24, maxWidth: 980 }}>
        {days.map(([day, episodes]) => (
          <section key={day} className="nx-section" style={{ marginTop: 24 }}>
            <h2>
              {day === today ? "Today" : dayLabel(day)}
              {day < today ? <span>aired</span> : null}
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
                    <span style={{ color, fontWeight: 600, fontSize: 14 }}>{label}</span>
                  </li>
                );
              })}
            </ul>
          </section>
        ))}
      </div>
    </main>
  );
}
