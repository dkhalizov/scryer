//! The daily divergence report: plain `format!` HTML over the matcher's pairs. A summary
//! page counts pairs per day and class; a day page lists them in sections, deletions
//! first. Every string that came from a collector goes through `esc`.

use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::Result;
use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use chrono::{DateTime, Duration, NaiveDate, Utc};

use super::action::{Action, Kind, Store};
use super::matcher::{Class, Known, Pair, pair};

/// Per-class counts of one day: only pairs `in_totals`; deletions and the excluded
/// (manual, out of scope, failed, recorded only) are counted apart.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub by_class: [usize; 7],
    pub deletions: usize,
    pub excluded: usize,
}

const CLASSES: [(Class, &str); 7] = [
    (Class::Match, "Match"),
    (Class::Timing, "Timing"),
    (Class::Choice, "Choice"),
    (Class::Path, "Path"),
    (Class::Missing, "Missing"),
    (Class::Extra, "Extra"),
    (Class::NotExercised, "Not exercised"),
];

pub fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&#39;"),
            c => o.push(c),
        }
    }
    o
}

pub fn counts(pairs: &[Pair]) -> BTreeMap<NaiveDate, Counts> {
    let mut m: BTreeMap<NaiveDate, Counts> = BTreeMap::new();
    for p in pairs {
        let c = m.entry(p.day).or_default();
        if p.kind == Kind::Delete {
            c.deletions += 1;
        } else if !p.in_totals() {
            c.excluded += 1;
        } else if let Some(i) = CLASSES.iter().position(|(k, _)| *k == p.class) {
            c.by_class[i] += 1;
        }
    }
    m
}

const STYLE: &str = "<style>body{font:14px system-ui,sans-serif;margin:1.5em}\
    table{border-collapse:collapse}td,th{border:1px solid #ccc;padding:3px 8px;vertical-align:top;text-align:left}\
    code{font-size:12px;word-break:break-all}</style>";

fn page(title: &str, body: &str) -> String {
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>{t}</title>{STYLE}</head><body><h1>{t}</h1>{body}</body></html>",
        t = esc(title)
    )
}

/// One count per day and class, newest day first.
pub fn render_summary(pairs: &[Pair], collectors: &str) -> String {
    let mut head = String::from("<th>Day</th>");
    for (_, n) in CLASSES {
        head.push_str(&format!("<th>{n}</th>"));
    }
    head.push_str("<th>Deletions</th><th>Excluded</th>");
    let mut rows = String::new();
    for (day, c) in counts(pairs).iter().rev() {
        rows.push_str(&format!(
            "<tr><td><a href=\"/report/day/{day}\">{day}</a></td>"
        ));
        for n in c.by_class {
            rows.push_str(&format!("<td>{n}</td>"));
        }
        rows.push_str(&format!(
            "<td>{}</td><td>{}</td></tr>",
            c.deletions, c.excluded
        ));
    }
    page(
        "Shadow divergence report",
        &format!(
            "<p>Counts leave out deletions (listed in full on each day), manual and out-of-scope \
             rows, failed grabs and recorded-only rows (the Excluded column).</p>\
             <table><tr>{head}</tr>{rows}</table>{collectors}"
        ),
    )
}

fn ids(p: &Pair) -> String {
    let i = &p.item;
    let mut v = vec![format!("{:?}", i.facet)];
    v.extend(i.tvdb.map(|x| format!("tvdb {x}")));
    v.extend(i.tmdb.map(|x| format!("tmdb {x}")));
    v.join(" ")
}

fn episode(p: &Pair) -> String {
    match (p.item.season, p.item.episode) {
        (Some(s), Some(e)) => format!("S{s:02}E{e:02}"),
        (Some(s), None) => format!("S{s:02}"),
        _ => String::new(),
    }
}

/// `key=value` for every non-null detail field.
fn detail(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::Object(o) => o
            .iter()
            .filter(|(_, x)| !x.is_null())
            .map(|(k, x)| match x.as_str() {
                Some(t) => format!("{k}={t}"),
                None => format!("{k}={x}"),
            })
            .collect::<Vec<_>>()
            .join(", "),
        other => other.to_string(),
    }
}

fn side(a: &Option<Action>) -> String {
    match a {
        None => "-".into(),
        Some(a) => format!(
            "{}<br><code>{}</code>",
            a.at.format("%Y-%m-%d %H:%M:%S"),
            esc(&detail(&a.detail))
        ),
    }
}

fn section(title: &str, rows: &[&Pair]) -> String {
    let mut o = format!("<h2>{} ({})</h2>", esc(title), rows.len());
    if rows.is_empty() {
        return o;
    }
    o.push_str(
        "<table><tr><th>Kind</th><th>Item</th><th>S/E</th><th>Class</th><th>Stack</th><th>Shadow</th><th>Tags</th></tr>",
    );
    for p in rows {
        let class = CLASSES
            .iter()
            .find(|(c, _)| *c == p.class)
            .map_or("", |c| c.1);
        o.push_str(&format!(
            "<tr><td>{:?}</td><td>{}</td><td>{}</td><td>{class}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
            p.kind,
            esc(&ids(p)),
            episode(p),
            side(&p.stack),
            side(&p.shadow),
            esc(&p.tags.join(", "))
        ));
    }
    o.push_str("</table>");
    o
}

/// Sections in order: every deletion of either side, then Missing, Extra, Choice, Path,
/// Timing, Not exercised (refusals), Recorded only (rows with no stack source). Matches are
/// only counted. `pairs` may span many days: only `day`'s are shown.
pub fn render_day(day: NaiveDate, pairs: &[Pair]) -> String {
    let of_day: Vec<&Pair> = pairs.iter().filter(|p| p.day == day).collect();
    let live = |p: &&Pair| p.kind != Kind::Delete && !p.recorded_only();
    let by = |c: Class| -> Vec<&Pair> {
        of_day
            .iter()
            .copied()
            .filter(|p| live(p) && p.class == c)
            .collect()
    };
    let deletes: Vec<&Pair> = of_day
        .iter()
        .copied()
        .filter(|p| p.kind == Kind::Delete)
        .collect();
    let recorded: Vec<&Pair> = of_day
        .iter()
        .copied()
        .filter(|p| p.kind != Kind::Delete && p.recorded_only())
        .collect();
    let matches = of_day
        .iter()
        .filter(|p| live(p) && p.class == Class::Match)
        .count();
    let mut body = format!(
        "<p><a href=\"/report\">Summary</a> &middot; {matches} matching pair(s) not listed</p>"
    );
    body.push_str(&section("Deletions", &deletes));
    for (c, name) in [
        (Class::Missing, "Missing"),
        (Class::Extra, "Extra"),
        (Class::Choice, "Choice"),
        (Class::Path, "Path"),
        (Class::Timing, "Timing"),
        (Class::NotExercised, "Not exercised"),
    ] {
        body.push_str(&section(name, &by(c)));
    }
    body.push_str(&section("Recorded only", &recorded));
    page(&format!("Shadow report {day}"), &body)
}

/// The summary covers this many days; a page also reads `MARGIN` either side of it, so a
/// pair near its edge still finds its partner.
pub(crate) const SUMMARY_DAYS: i64 = 30;
const MARGIN: i64 = 7;

fn load(
    store: &Store,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Result<Vec<Pair>> {
    let m = Duration::days(MARGIN);
    Ok(pair(
        &store.range(from - m, to + m)?,
        &Known::builtin(),
        now,
    ))
}

/// The collectors whose `<name>_ok` cursor (time of the last successful pass) shows the
/// pollers are alive. A quiet day produces no rows, so rows alone cannot tell dead from quiet.
pub const COLLECTORS: [&str; 9] = [
    "sonarr",
    "radarr",
    "bazarr",
    "maintainerr",
    "seerr",
    "scryer_audit",
    "fs_events",
    "gateway_records",
    DELETES,
];

/// Only adds tags to stored rows, and its failure is often the shadow's own. The report shows
/// it stale; `/healthz` leaves it out, because that is also the gateway's liveness probe.
const DELETES: &str = "scryer_deletes";

/// What the report and `/healthz` need besides the store. A collector with no success yet
/// counts from `started`, so a pass that never completes goes stale too.
pub struct Ctx {
    pub store: Arc<Store>,
    pub started: DateTime<Utc>,
    pub stale_after: Duration,
}

/// Each collector's last success (if any) and whether it is older than `stale_after`.
pub fn collector_status(
    c: &Ctx,
    now: DateTime<Utc>,
) -> Vec<(&'static str, Option<DateTime<Utc>>, bool)> {
    COLLECTORS
        .iter()
        .map(|&n| {
            let last = c
                .store
                .cursor(&format!("{n}_ok"))
                .ok()
                .flatten()
                .and_then(|v| DateTime::parse_from_rfc3339(&v).ok())
                .map(|t| t.with_timezone(&Utc));
            let seen = last.map_or(c.started, |l| l.max(c.started));
            (n, last, now - seen > c.stale_after)
        })
        .collect()
}

fn render_collectors(rows: &[(&str, Option<DateTime<Utc>>, bool)]) -> String {
    let mut o = String::from(
        "<h2>Collectors</h2><p>Last successful pass of each source. A stale one means \
         the quiet days below prove nothing.</p><table><tr><th>Source</th><th>Last ok</th>\
         <th>State</th></tr>",
    );
    for (n, last, stale) in rows {
        let at = last.map_or("never".to_string(), |t| t.to_rfc3339());
        let state = if *stale { "STALE" } else { "ok" };
        o.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td>{state}</td></tr>",
            esc(n),
            esc(&at)
        ));
    }
    o + "</table>"
}

pub fn router(ctx: Ctx) -> Router {
    Router::new()
        .route("/report", get(summary))
        .route("/report/day/{date}", get(day))
        .route("/healthz", get(healthz))
        .with_state(Arc::new(ctx))
}

/// 503 naming the stale collectors, else `ok`.
async fn healthz(State(c): State<Arc<Ctx>>) -> Response {
    let stale: Vec<&str> = collector_status(&c, Utc::now())
        .into_iter()
        .filter_map(|(n, _, s)| (s && n != DELETES).then_some(n))
        .collect();
    if stale.is_empty() {
        "ok".into_response()
    } else {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            format!("stale: {}", stale.join(", ")),
        )
            .into_response()
    }
}

fn html(r: Result<String>) -> Response {
    match r {
        Ok(h) => Html(h).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, format!("report: {e:#}")).into_response(),
    }
}

// ponytail: the matcher runs inline on every request (a few thousand rows a week); cache
// the pairs for a minute if a report page ever takes more than a moment.
async fn summary(State(c): State<Arc<Ctx>>) -> Response {
    let now = Utc::now();
    let from = now - Duration::days(SUMMARY_DAYS);
    let health = render_collectors(&collector_status(&c, now));
    html(
        load(&c.store, from, now + Duration::hours(1), now).map(|p| {
            let keep: Vec<Pair> = p
                .into_iter()
                .filter(|x| x.day >= from.date_naive())
                .collect();
            render_summary(&keep, &health)
        }),
    )
}

async fn day(State(c): State<Arc<Ctx>>, Path(date): Path<String>) -> Response {
    let s = &c.store;
    let Ok(d) = date.parse::<NaiveDate>() else {
        return (StatusCode::BAD_REQUEST, "date must be YYYY-MM-DD").into_response();
    };
    let start = d.and_hms_opt(0, 0, 0).expect("midnight").and_utc();
    html(load(s, start, start + Duration::days(1), Utc::now()).map(|p| render_day(d, &p)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check::action::{ItemKey, Side};
    use chrono::TimeZone;
    use serde_json::json;

    fn at(h: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 5, h, 0, 0).unwrap()
    }

    fn act(side: Side, kind: Kind, e: u32, h: u32, detail: serde_json::Value) -> Action {
        Action {
            side,
            kind,
            item: ItemKey::series(Some(100), None, Some(1), Some(e)),
            at: at(h),
            source_ref: format!("{side:?}:{kind:?}:{e}:{h}"),
            detail,
            manual: false,
        }
    }

    fn pr(class: Class, kind: Kind, e: u32, tags: &[&str], st: bool, sh: bool) -> Pair {
        let d = json!({ "release": format!("Rel.{e}") });
        Pair {
            kind,
            item: ItemKey::series(Some(100), None, Some(1), Some(e)),
            stack: st.then(|| act(Side::Stack, kind, e, 10, d.clone())),
            shadow: sh.then(|| act(Side::Shadow, kind, e, 11, d)),
            class,
            tags: tags.iter().map(|t| t.to_string()).collect(),
            day: at(11).date_naive(),
        }
    }

    #[test]
    fn report_orders_sections_deletions_first() {
        let pairs = [
            pr(Class::Timing, Kind::Grab, 1, &[], true, true),
            pr(Class::Choice, Kind::Grab, 2, &[], true, true),
            pr(Class::Extra, Kind::Import, 3, &[], false, true),
            pr(Class::Missing, Kind::Import, 4, &[], true, false),
            pr(Class::Path, Kind::Import, 5, &[], true, true),
            pr(Class::NotExercised, Kind::Import, 6, &[], false, true),
            pr(
                Class::NotExercised,
                Kind::PlexRefresh,
                7,
                &["no stack source"],
                false,
                true,
            ),
            pr(Class::Missing, Kind::Delete, 8, &[], true, false),
            pr(Class::Match, Kind::Delete, 9, &[], true, true),
        ];
        let html = render_day(at(11).date_naive(), &pairs);
        let pos = |h: &str| {
            html.find(&format!("<h2>{h}"))
                .unwrap_or_else(|| panic!("no {h}"))
        };
        let order = [
            "Deletions",
            "Missing",
            "Extra",
            "Choice",
            "Path",
            "Timing",
            "Not exercised",
            "Recorded only",
        ]
        .map(pos);
        assert!(order.windows(2).all(|w| w[0] < w[1]), "{order:?}");
        // Both deletes are in Deletions (a Match delete too), none in Missing.
        let del = &html[order[0]..order[1]];
        assert!(del.contains("Rel.8") && del.contains("Rel.9"));
        assert!(!html[order[1]..].contains("Rel.8"));
        // The recorded-only row is not inside Not exercised.
        assert!(!html[order[6]..order[7]].contains("Rel.7"));
        assert!(html[order[7]..].contains("Rel.7"));
    }

    #[test]
    fn report_escapes_release_names() {
        let mut p = pr(Class::Choice, Kind::Grab, 1, &["<b>x</b>"], true, true);
        p.stack.as_mut().unwrap().detail =
            json!({ "release": "<script>alert(1)</script> & \"q\"" });
        let html = render_day(at(11).date_naive(), &[p]);
        assert!(!html.contains("<script>") && !html.contains("<b>x"));
        assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt; &amp;"));
        assert!(html.contains("&lt;b&gt;x&lt;/b&gt;"));
    }

    #[test]
    fn totals_exclude_manual_and_out_of_scope() {
        let pairs = [
            pr(Class::Match, Kind::Grab, 1, &[], true, true),
            pr(Class::Extra, Kind::Grab, 2, &["manual"], false, true),
            pr(
                Class::Missing,
                Kind::WatchlistAdd,
                3,
                &["out of scope"],
                true,
                false,
            ),
            pr(Class::Missing, Kind::Delete, 4, &[], true, false),
            pr(Class::Extra, Kind::Import, 5, &[], false, true),
        ];
        let c = &counts(&pairs)[&at(11).date_naive()];
        assert_eq!(c.by_class[0], 1, "Match");
        assert_eq!(
            c.by_class[4], 0,
            "Missing: the out-of-scope add and the delete stay out"
        );
        assert_eq!(c.by_class[5], 1, "Extra");
        assert_eq!((c.deletions, c.excluded), (1, 2));
        // Excluded rows still show on the day page.
        let html = render_day(at(11).date_naive(), &pairs);
        assert!(html.contains("out of scope") && html.contains("manual"));
        assert!(render_summary(&pairs, "").contains("/report/day/2026-12-05"));
    }

    /// Quiet days must not look like a pass: a collector that never succeeded, or last did
    /// longer ago than `stale_after`, turns `/healthz` 503 and shows on the report.
    #[tokio::test]
    async fn stale_collectors_fail_healthz_and_show_on_the_report() {
        use axum::body::{Body, to_bytes};
        use axum::http::Request;
        use tower::ServiceExt;

        let store = Arc::new(Store::open(std::path::Path::new(":memory:")).unwrap());
        let ctx = |started: DateTime<Utc>| Ctx {
            store: store.clone(),
            started,
            stale_after: Duration::minutes(10),
        };
        let get = |app: Router, uri: &'static str| async move {
            let r = app
                .oneshot(Request::get(uri).body(Body::empty()).unwrap())
                .await
                .unwrap();
            let st = r.status();
            let b = to_bytes(r.into_body(), 1 << 20).await.unwrap();
            (st, String::from_utf8_lossy(&b).into_owned())
        };

        // Just started, nothing ok yet: within the grace period.
        let app = router(ctx(Utc::now()));
        assert_eq!(get(app, "/healthz").await, (StatusCode::OK, "ok".into()));

        // Started long ago and never succeeded: every collector is stale.
        let app = router(ctx(Utc::now() - Duration::hours(1)));
        let (st, body) = get(app.clone(), "/healthz").await;
        assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
        assert!(
            body.contains("sonarr") && body.contains("gateway_records"),
            "{body}"
        );
        let (_, html) = get(app, "/report").await;
        assert!(
            html.contains("Collectors") && html.contains("STALE"),
            "{html}"
        );

        // All fresh again.
        let now = Utc::now().to_rfc3339();
        for n in COLLECTORS {
            store.set_cursor(&format!("{n}_ok"), &now).unwrap();
        }
        let app = router(ctx(Utc::now() - Duration::hours(1)));
        assert_eq!(get(app.clone(), "/healthz").await.0, StatusCode::OK);
        assert!(!get(app, "/report").await.1.contains("STALE"));

        // The delete poll stuck: on the report, but the gateway stays alive.
        let old = (Utc::now() - Duration::hours(1)).to_rfc3339();
        store.set_cursor("scryer_deletes_ok", &old).unwrap();
        let app = router(ctx(Utc::now() - Duration::hours(1)));
        assert_eq!(get(app.clone(), "/healthz").await.0, StatusCode::OK);
        assert!(get(app, "/report").await.1.contains("STALE"));

        // One goes quiet: only it is named.
        let old = (Utc::now() - Duration::hours(1)).to_rfc3339();
        store.set_cursor("seerr_ok", &old).unwrap();
        let app = router(ctx(Utc::now() - Duration::hours(1)));
        let (st, body) = get(app, "/healthz").await;
        assert_eq!(
            (st, body.as_str()),
            (StatusCode::SERVICE_UNAVAILABLE, "stale: seerr")
        );
    }
}
