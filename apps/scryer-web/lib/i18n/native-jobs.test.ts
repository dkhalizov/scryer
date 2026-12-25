import assert from "node:assert/strict";
import test from "node:test";
import {
  jobDescription,
  jobDisplayName,
  jobScheduleDescription,
  jobRunDisplayName,
} from "./native-jobs.ts";
import ru from "./locales/ru.ts";
import { interpolate } from "./types.ts";
const t = (
  key: string,
  values?: Record<string, string | number | boolean | null | undefined>,
) => interpolate(ru[key] ?? key, values);

function job(
  key: string,
  displayName: string,
  description = "",
  schedule = "",
) {
  return { key, displayName, description, schedule: { description: schedule } };
}

test("job-run notification names use the selected locale and preserve user names", () => {
  for (const [jobKey, displayName, expected] of [
    ["ACQUISITION_SEARCH", "Acquisition Search", "Поиск для загрузки"],
    ["RSS_SYNC", "RSS Sync", ru["jobs.builtin.RssSync.name"]],
    ["CUSTOM_JOB", "Acquisition Search", "Acquisition Search"],
    ["NEW_UPSTREAM_JOB", "My new job", "My new job"],
  ]) {
    assert.equal(jobRunDisplayName({ jobKey, displayName }, t), expected);
  }
});

test("built-in job names follow the job key, not the backend's wording", () => {
  assert.equal(
    jobDisplayName(job("ARTWORK_ENCODING", "Artwork Encoding"), t),
    "Кодирование изображений",
  );
  assert.equal(
    jobDisplayName(
      job("LIBRARY_SCAN_MOVIES", "Movie library scan (renamed)"),
      t,
    ),
    ru["jobs.builtin.LibraryScanMovies.name"],
  );
  assert.equal(
    jobDescription(job("RSS_SYNC", "RSS Sync", "Reworded upstream."), t),
    ru["jobs.builtin.RssSync.description"],
  );
});

test("artwork window labels localize without losing the host clock or timezone", () => {
  assert.equal(
    jobScheduleDescription(
      job(
        "ARTWORK_ENCODING",
        "Artwork Encoding",
        "",
        "Daily 03:00–09:00 host local time; host now 2026-10-31 08:31 (UTC+00:00)",
      ),
      t,
    ),
    "Ежедневно с 03:00 до 09:00 по местному времени сервера; сейчас на сервере 2026-10-31 08:31 (UTC+00:00)",
  );
});

test("nightly artwork wait states keep their meaning in Russian", () => {
  for (const [reason, expected] of [
    ["Waiting for the nightly window", "Ожидание ночного окна."],
    [
      "Waiting for library scans",
      "Ожидание завершения сканирования библиотек.",
    ],
  ]) {
    const output = jobDescription(
      job(
        "ARTWORK_ENCODING",
        "Artwork Encoding",
        `Encode pending artwork. Run now overrides the nightly window. ${reason}.`,
      ),
      t,
    );
    assert.ok(output.endsWith(expected), output);
  }
});

test("user-defined jobs and unknown jobs keep the text they were sent", () => {
  const script = job(
    "CUSTOM_JOB",
    "Artwork Encoding",
    "Housekeeping",
    "Manual only",
  );
  assert.equal(jobDisplayName(script, t), "Artwork Encoding");
  assert.equal(jobDescription(script, t), "Housekeeping");
  assert.equal(jobScheduleDescription(script, t), "Manual only");

  const unknown = job(
    "NEW_UPSTREAM_JOB",
    "New upstream job",
    "unrecognized producer message",
    "At a new upstream time",
  );
  assert.equal(jobDisplayName(unknown, t), "New upstream job");
  assert.equal(jobDescription(unknown, t), "unrecognized producer message");
  assert.equal(jobScheduleDescription(unknown, t), "At a new upstream time");
});

test("changeable intervals are translated with their number", () => {
  const schedule = (key: string, text: string) =>
    jobScheduleDescription(job(key, "", "", text), t);
  assert.equal(schedule("PROWLARR_SYNC", "Every 5 minutes"), "Каждые 5 минут");
  assert.equal(schedule("LIST_SYNC", "Every 7 hours"), "Каждые 7 часов");
  assert.equal(
    schedule("BACKGROUND_LIBRARY_REFRESH_MOVIES", "Every 7 days"),
    "Каждые 7 дней",
  );
  assert.equal(
    schedule("RSS_SYNC", "Scheduler-paced per indexer (20-minute target)"),
    "По расписанию каждого индексатора (цель: раз в 20 мин)",
  );
  assert.equal(
    schedule("PENDING_RELEASE_PROCESSING", "Re-evaluated during RSS sync"),
    "Каждую минуту",
  );
});
