//! Parity net, area `requests`, stream `lifecycle` (P54).
//!
//! The request lifecycle through the real `AppUseCase` on the unit tests'
//! media-request fixtures (`parity_support::requests`): an in-memory request
//! store that follows the SQL store's contract (one row per submission, no
//! uniqueness on the subject, resolves guarded by the pending status), the
//! default movie and series libraries, the 1080p and 4k request profiles.
//!
//! Suites and mapped IDs:
//! - `ser_requests_duplicates`: SER-REQUESTS-0002, 0003, 0004, 0005
//!   (MediaRequest.json, `request.create`). Scryer: `submit_media_request`,
//!   once or twice (`tokio::join!` for the concurrent cases).
//! - `ser_requests_delete`: SER-REQUESTS-0007..0012 (request_route.json,
//!   `request.delete`). Scryer: `cancel_my_media_request` (the owner's path),
//!   and when that refuses (other than not found), `dismiss_media_request`
//!   (the manager's path). Seerr has one delete route; Scryer has these two.
//! - `ser_requests_edit`: SER-REQUESTS-0013..0019, 0022 (request_route.json,
//!   `request.edit`). Scryer: `update_my_media_request`, twice at once
//!   (`tokio::join!`) for 0016. P118 fixed 0015..0018: an added season is
//!   dropped when another pending request or the library holds it.
//! - `ser_requests_set_status`: SER-REQUESTS-0023, 0024, 0026, 0027
//!   (request_route.json, `request.set_status`). Scryer:
//!   `approve_media_request` (approve), `dismiss_media_request` (decline).
//! - `ser_requests_season_exclusion`: SER-REQUESTS-0075, 0076 (source.json).
//!   Scryer: `submit_media_request` over earlier requests / a library title.
//! - `ser_requests_watchlist_gate`: SER-REQUESTS-0079, 0080 (source.json,
//!   `watchlist.sync`). Scryer: `lists::sync::sync_due_subscriptions` (the
//!   gate) and `AppListActions::submit_request` (the request it builds).
//! - `ser_requests_plex_sign_in`: SER-REQUESTS-0081 (source.json,
//!   `auth.plex_sign_in`). Scryer: the 5001 path
//!   (`normalize_default_library_grants`, `build_user_authorization`).
//!
//! Translation table, Seerr -> Scryer:
//!
//! | Seerr | Scryer |
//! |---|---|
//! | user (name, permissions) | a `User` with the root's `authorization` grants; one `User` per name within a case. A requester is always built with Request only (an ADMIN's or AUTO_APPROVE user's request would auto-approve in Scryer, and the cases need a pending row) |
//! | pending / approved / declined request | a stored request filed through `submit_media_request`, then set to Pending / Approved / Rejected without creating a title (approval would add the title and block a second request) |
//! | movie / tv request | `MediaFacet::Movie` / `Series`, the default library of that facet; subject number = tmdb id mod 100 |
//! | Seerr profile 7 | request profile "4k" (the rows start on "1080p") |
//! | seasons [n..] | monitor type "advanced" with `MonitorSelection { seasons }` |
//! | seasons "all" | no requested monitor type (default monitoring) or "allepisodes" |
//! | HTTP 200 / 204 | the call succeeded and changed a row |
//! | HTTP 202 (0018) | the call succeeded and wrote nothing (`updated_at` stands still) |
//! | HTTP 404 | `AppError::NotFound` |
//! | HTTP 401 / 403 / 409 | the call was refused (any other error, or it changed no row) |
//! | status DECLINED | `MediaRequestStatus::Rejected` |
//! | modified_by | the request's `resolved_by_user_id` |
//! | updated_at advances | `updated_at` after the call is later than before (rows start 10 minutes old) |
//! | message_matches /pending/i | the refusal's message contains "pending" |
//! | request removed | a request no longer pending (Scryer keeps the row as history) |
//! | media season AVAILABLE / PARTIALLY_AVAILABLE | (P69) the series is in the library and the season's episode has a file |
//! | media season PENDING / PROCESSING, or an APPROVED request's season | the series is in the library and the season is monitored (approval monitors it; Scryer keeps no season status) |
//! | media season UNKNOWN / DELETED, or a season only a request names | the series lists the season, unmonitored, nothing on disk |
//! | Plex user without AUTO_REQUEST(_MOVIE/_TV) | a member whose list policy is None (personal lists sync nothing); with it and AUTO_APPROVE, Auto; with it alone, Approval. Both are per-user settings |
//! | Seerr default permissions (bitmask) | the 5001 default library grants; bits decoded: 2 ADMIN, 16 MANAGE_REQUESTS, 32 REQUEST, 128 AUTO_APPROVE, 8388608 AUTO_REQUEST |
//!
//! Ignored keys: `is4k` and the 4K-only fields, `movie_quota_limit`,
//! `media_status` (availability, no Scryer counterpart), `serverId`,
//! `rootFolder` and `tags` (no per-request server, root or tags),
//! the TMDB-fetch counts, `user_created` and `userType` (0081: the
//! user row is created in async security/external_accounts.rs, no pure
//! step), `user.permissions` and `mediaId` (0080), `modified_by` null checks.
//!
//! Expected reds (verified by the later Verify step, not asserted here):
//! none; 0075 was flipped green at the D116 checkpoint. P59 fixed 0002..0005 (a manual request is refused while a
//! pending one holds the movie, a series request drops held seasons),
//! 0013/0014 (a manager edits a pending request), and mapped 0012 (the race
//! loser sees the row no longer pending: Seerr's removed row), 0022 and 0079
//! (Seerr's AUTO_REQUEST is the member's list policy). P69 fixes 0075: a
//! request for a series already in the library keeps the seasons neither
//! monitored nor on disk (media_requests/season_top_up.rs), so its APPROVED
//! request and AVAILABLE season, title-level facts in Scryer, now narrow it.
//!
//! Unmapped (tests: []), with reasons:
//! - SER-REQUESTS-0021: waived (D155), as 0013's server, root folder and tag
//!   halves and 0019's server have no Scryer counterpart.
//! - SER-REQUESTS-0025, 0028: waived (D155): unknown or removed action strings
//!   are HTTP route parsing; Scryer has typed mutations.

use std::collections::BTreeMap;

use scryer_application::parity_seams::{
    build_user_authorization, normalize_default_library_grants,
};
use scryer_application::parity_support::requests::{
    Fixture, LibrarySeason, fixture, is_personal_list_origin, watchlist_sync,
};
use scryer_application::{AppError, AppUseCase, UpdateMediaRequestInput};
use scryer_domain::{
    ActorCapabilityMask, AppPermissionMask, LibraryGrant, ListPolicy, MediaFacet,
    MediaRequestStatus, MediaServerDefaultLibraryGrant, User, UserAccountKind, UserAuthorization,
};
use scryer_parity::{Suite, corpus};
use serde_json::{Value, json};

type Check = fn(&str) -> Result<(Value, Value), String>;

fn run(name: &str, table: &[(&str, Check)]) {
    let Some(mut suite) = Suite::open(name) else {
        return;
    };
    for &(id, check) in table {
        if !suite.wants(id) {
            continue;
        }
        match check(id) {
            Ok((expected, actual)) => suite.check(id, expected, actual),
            Err(e) => suite.record(id, false, e),
        }
    }
    suite.finish();
}

thread_local! {
    // One runtime per test thread: a fixture built in one `block` keeps working in the next.
    static RUNTIME: tokio::runtime::Runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
}

fn block<F: std::future::Future>(f: F) -> F::Output {
    RUNTIME.with(|rt| rt.block_on(f))
}

/// A user holding `authorization`, with the capability every signed-in member has.
fn member(name: String, authorization: UserAuthorization) -> User {
    let mut user = User::new_admin(name);
    user.authorization = authorization;
    user.authorization.actor_capabilities = ActorCapabilityMask::MANAGE_OWN_ACCOUNT;
    user
}

/// The corpus case `id` of `rel` (a request_route.json, MediaRequest.json or source.json).
fn case(rel: &str, id: &str) -> Result<Value, String> {
    let cases: Vec<Value> = corpus(&format!("corpus/reference/seerr/requests/{rel}"));
    cases
        .into_iter()
        .find(|c| c["id"].as_str() == Some(id))
        .ok_or_else(|| format!("{id} is not in {rel}"))
}

fn perms(by: &Value) -> Vec<String> {
    super::strings(&by["permissions"])
}

fn name(by: &Value) -> Result<String, String> {
    by["name"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| "user without a name".to_string())
}

/// A requester: Request only, so the row stays pending (table above).
fn requester(by: &Value) -> Result<User, String> {
    Ok(member(
        name(by)?,
        super::authorization(&["REQUEST".to_string()])?,
    ))
}

/// The acting user: the requester itself when the case names the same user.
fn actor(by: &Value, requester_by: Option<(&Value, &User)>) -> Result<User, String> {
    if let Some((requester_by, requester)) = requester_by
        && name(by)? == name(requester_by)?
        && perms(by) == perms(requester_by)
    {
        return Ok(requester.clone());
    }
    Ok(member(name(by)?, super::authorization(&perms(by))?))
}

fn subject(tmdb_id: i64) -> i64 {
    tmdb_id % 100
}

fn seerr_status(status: &str) -> Result<Option<MediaRequestStatus>, String> {
    match status {
        "PENDING" => Ok(None),
        "APPROVED" => Ok(Some(MediaRequestStatus::Approved)),
        "DECLINED" => Ok(Some(MediaRequestStatus::Rejected)),
        other => Err(format!("no translation for request status {other}")),
    }
}

fn scryer_status(status: MediaRequestStatus) -> &'static str {
    match status {
        MediaRequestStatus::Pending => "PENDING",
        MediaRequestStatus::Approved => "APPROVED",
        MediaRequestStatus::Rejected => "DECLINED",
        MediaRequestStatus::Canceled => "CANCELED",
    }
}

/// Files a request from the case's `request` object as `requester`, aged.
async fn seed(fx: &Fixture, request: &Value, requester: &User) -> Result<String, String> {
    let facet = super::facet(
        request["media_type"]
            .as_str()
            .ok_or("request without a media type")?,
    );
    let id = fx
        .submit(
            requester,
            facet,
            subject(request["tmdb_id"].as_i64().unwrap_or(1)),
            None,
        )
        .await;
    if let Some(status) = seerr_status(request["status"].as_str().unwrap_or("PENDING"))? {
        fx.force_status(&id, status).await;
    }
    fx.age(&id).await;
    Ok(id)
}

/// The class of an outcome, the same words as the Seerr statuses map to.
fn class(result: &Result<u64, AppError>) -> &'static str {
    match result {
        Ok(0) => "refused",
        Ok(_) => "ok",
        Err(AppError::NotFound(_) | AppError::NotFoundReason { .. }) => "not_found",
        Err(_) => "refused",
    }
}

fn http_class(status: i64) -> Result<&'static str, String> {
    match status {
        200 | 204 => Ok("ok"),
        404 => Ok("not_found"),
        400 | 401 | 403 | 409 => Ok("refused"),
        other => Err(format!("no translation for HTTP status {other}")),
    }
}

/// `/pending/i` -> a case-insensitive literal; anything richer is untranslated.
fn matches_literal(pattern: &str, message: &str) -> Result<bool, String> {
    let body = pattern
        .strip_prefix('/')
        .and_then(|p| p.strip_suffix("/i"))
        .ok_or_else(|| format!("only /literal/i patterns are translated, got {pattern}"))?;
    if body.chars().any(|c| !c.is_ascii_alphanumeric() && c != ' ') {
        return Err(format!("pattern {pattern} is not a literal"));
    }
    Ok(message
        .to_ascii_lowercase()
        .contains(&body.to_ascii_lowercase()))
}

fn error_message(result: &Result<u64, AppError>) -> String {
    match result {
        Ok(_) => String::new(),
        Err(e) => e.to_string(),
    }
}

// ---- duplicates and concurrent submissions (MediaRequest.json) ----

fn is_duplicate_rejection(error: &AppError) -> bool {
    let message = error.to_string().to_ascii_lowercase();
    message.contains("duplicate") || message.contains("already requested")
}

fn duplicates(id: &str) -> Result<(Value, Value), String> {
    let c = case("MediaRequest.json", id)?;
    let given = &c["input"]["given"];
    let requests = given["requests"].as_array().ok_or("no requests")?;
    let mut users: BTreeMap<String, User> = BTreeMap::new();
    let mut inputs = Vec::new();
    let fx = block(fixture());
    for r in requests {
        let by = &r["by"];
        let user = match users.get(&name(by)?) {
            Some(user) => user.clone(),
            None => {
                let user = requester(by)?;
                users.insert(name(by)?, user.clone());
                user
            }
        };
        let facet = super::facet(r["media_type"].as_str().ok_or("no media type")?);
        let seasons = r["seasons"].as_array().map(|s| {
            s.iter()
                .map(|n| n.as_i64().unwrap_or_default() as i32)
                .collect::<Vec<_>>()
        });
        inputs.push((
            user,
            fx.input(
                facet,
                subject(r["tmdb_id"].as_i64().ok_or("no tmdb id")?),
                seasons,
            ),
        ));
    }
    let results: Vec<Result<_, AppError>> = block(async {
        if given["concurrent"].as_bool() == Some(true) {
            let mut it = inputs.into_iter();
            let (u1, i1) = it.next().ok_or("no first request")?;
            let (u2, i2) = it.next().ok_or("no second request")?;
            let (a, b) = tokio::join!(
                fx.app.submit_media_request(&u1, i1),
                fx.app.submit_media_request(&u2, i2)
            );
            Ok::<_, String>(vec![a, b])
        } else {
            let mut out = Vec::new();
            for (user, input) in inputs {
                out.push(fx.app.submit_media_request(&user, input).await);
            }
            Ok(out)
        }
    })?;
    let stored = block(fx.requests());
    let rejected = results.iter().filter(|r| r.is_err()).count();
    let labels: Vec<String> = results
        .iter()
        .map(|r| match r {
            Ok(_) => "created".to_string(),
            Err(e) if is_duplicate_rejection(e) => "DuplicateMediaRequestError".to_string(),
            Err(e) => format!("error: {e}"),
        })
        .collect();
    let held_by_season = |season: i32| {
        stored
            .iter()
            .filter(|r| {
                r.requested_monitor_selection
                    .as_ref()
                    .is_some_and(|s| s.seasons.contains(&season))
            })
            .count()
    };
    let season_total: usize = stored
        .iter()
        .map(|r| {
            r.requested_monitor_selection
                .as_ref()
                .map_or(0, |s| s.seasons.len())
        })
        .sum();
    let expect = &c["expect"];
    let mut expected = serde_json::Map::new();
    let mut actual = serde_json::Map::new();
    if expect.get("rejected").is_some() {
        expected.insert("rejected".into(), expect["rejected"].clone());
        actual.insert("rejected".into(), json!(rejected));
    }
    if expect.get("results").is_some() {
        expected.insert("results".into(), expect["results"].clone());
        actual.insert("results".into(), json!(labels));
    }
    if let Some(rejection) = expect.get("rejection") {
        // Only the rejected side is named: a created request has no rejection.
        expected.insert("rejection".into(), rejection.clone());
        let named = results.iter().find_map(|r| r.as_ref().err()).map(|e| {
            if is_duplicate_rejection(e) {
                "DuplicateMediaRequestError".to_string()
            } else {
                format!("error: {e}")
            }
        });
        actual.insert("rejection".into(), json!(named));
    }
    if expect.get("requests_saved").is_some() {
        expected.insert("requests_saved".into(), expect["requests_saved"].clone());
        actual.insert("requests_saved".into(), json!(stored.len()));
    }
    if expect.get("season_requests_for_season_2").is_some() {
        expected.insert(
            "season_requests_for_season_2".into(),
            expect["season_requests_for_season_2"].clone(),
        );
        actual.insert(
            "season_requests_for_season_2".into(),
            json!(held_by_season(2)),
        );
    }
    if expect.get("season_requests").is_some() {
        // Seerr counts one season request per held season.
        expected.insert("season_requests".into(), expect["season_requests"].clone());
        actual.insert("season_requests".into(), json!(season_total));
    }
    Ok((Value::Object(expected), Value::Object(actual)))
}

#[test]
fn ser_requests_duplicates() {
    run(
        "scryer-application::parity_requests::ser_requests_duplicates",
        &[
            ("SER-REQUESTS-0002", duplicates),
            ("SER-REQUESTS-0003", duplicates),
            ("SER-REQUESTS-0004", duplicates),
            ("SER-REQUESTS-0005", duplicates),
        ],
    );
}

// ---- delete (request_route.json) ----

/// Seerr's one delete route: the owner's path, else the manager's.
async fn delete(app: &AppUseCase, actor: &User, request_id: &str) -> Result<u64, AppError> {
    match app.cancel_my_media_request(actor, request_id).await {
        Err(e @ (AppError::NotFound(_) | AppError::NotFoundReason { .. })) => Err(e),
        Err(_) => app.dismiss_media_request(actor, request_id).await,
        ok => ok,
    }
}

fn delete_case(id: &str) -> Result<(Value, Value), String> {
    let c = case("request_route.json", id)?;
    let given = &c["input"]["given"];
    let fx = block(fixture());
    let (request_id, requester_user, requester_by) = match given["request"].as_object() {
        Some(_) => {
            let by = &given["request"]["requested_by"];
            let user = requester(by)?;
            (
                block(seed(&fx, &given["request"], &user))?,
                Some(user),
                Some(by),
            )
        }
        None => ("missing-request".to_string(), None, None),
    };
    let acting = actor(&given["actor"], requester_by.zip(requester_user.as_ref()))?;
    let deletes = given["concurrent_deletes"].as_u64().unwrap_or(1);
    let results: Vec<Result<u64, AppError>> = block(async {
        if deletes == 2 {
            let (a, b) = tokio::join!(
                delete(&fx.app, &acting, &request_id),
                delete(&fx.app, &acting, &request_id)
            );
            vec![a, b]
        } else {
            vec![delete(&fx.app, &acting, &request_id).await]
        }
    });
    let expect = &c["expect"];
    if deletes == 2 {
        let mut want: Vec<&str> = expect["http_statuses_sorted"]
            .as_array()
            .ok_or("no sorted statuses")?
            .iter()
            .map(|s| http_class(s.as_i64().unwrap_or_default()))
            .collect::<Result<_, _>>()?;
        want.sort();
        // The losing delete finds the request already resolved. Seerr removed
        // the row (404); Scryer keeps it as history and the loser sees it no
        // longer pending or resolves no row (table: request removed). Only a
        // row that really left the queue counts as gone.
        let removed = block(fx.request(&request_id)).is_some_and(|r| {
            matches!(
                r.status,
                MediaRequestStatus::Rejected | MediaRequestStatus::Canceled
            )
        });
        let mut got: Vec<&str> = results
            .iter()
            .map(|r| match r {
                Ok(0) if removed => "not_found",
                Err(e)
                    if removed
                        && e.reason()
                            == Some(
                                scryer_application::error_reasons::media_requests::NO_LONGER_PENDING,
                            ) =>
                {
                    "not_found"
                }
                other => class(other),
            })
            .collect();
        got.sort();
        let pending = block(fx.requests())
            .iter()
            .filter(|r| r.status == MediaRequestStatus::Pending)
            .count();
        return Ok((
            json!({ "classes": want, "remaining": expect["request_remaining"] }),
            json!({ "classes": got, "remaining": pending }),
        ));
    }
    let want = http_class(expect["http_status"].as_i64().ok_or("no http status")?)?;
    Ok((json!(want), json!(class(&results[0]))))
}

#[test]
fn ser_requests_delete() {
    run(
        "scryer-application::parity_requests::ser_requests_delete",
        &[
            ("SER-REQUESTS-0007", delete_case),
            ("SER-REQUESTS-0008", delete_case),
            ("SER-REQUESTS-0009", delete_case),
            ("SER-REQUESTS-0010", delete_case),
            ("SER-REQUESTS-0011", delete_case),
            ("SER-REQUESTS-0012", delete_case),
        ],
    );
}

// ---- edit (request_route.json) ----

fn edit_case(id: &str) -> Result<(Value, Value), String> {
    let c = case("request_route.json", id)?;
    let given = &c["input"]["given"];
    let (request, edit_actor_by, body) = match id {
        // 0022: the edit is an entry of `edits`, the request an entry of `requests`.
        "SER-REQUESTS-0022" => (
            &given["requests"][0],
            &given["edits"][0]["actor"],
            &given["edits"][0]["body"],
        ),
        _ => (&given["request"], &given["actor"], &given["body"]),
    };
    let requester_by = &request["requested_by"];
    let owner = requester(requester_by)?;
    let fx = block(fixture());
    let request_id = block(seed(&fx, request, &owner))?;
    let acting = actor(edit_actor_by, Some((requester_by, &owner)))?;
    let request_facet = super::facet(request["media_type"].as_str().ok_or("no media type")?);
    let expect = &c["expect"];
    let profile = match body["profileId"].as_i64() {
        Some(7) => "4k".to_string(),
        // 0022: Seerr refuses before it reads the profile and the case reads
        // no saved profile back; an allowed profile keeps Scryer's refusal on
        // the type change, not on the request-profile allowlist.
        Some(_) if expect["saved"]["profileId"].is_null() => "1080p".to_string(),
        Some(other) => return Err(format!("no translation for profile {other}")),
        None => "1080p".to_string(),
    };
    // A body of the other media type is the request turning into a series (or
    // movie): the closest Scryer input is series monitoring on a movie request.
    let type_change = body["mediaType"]
        .as_str()
        .is_some_and(|t| t != request["media_type"].as_str().unwrap_or(""));
    let (monitor_type, selection) = if type_change {
        let seasons: Vec<i32> = body["seasons"]
            .as_array()
            .ok_or("a type change without seasons")?
            .iter()
            .map(|n| n.as_i64().unwrap_or_default() as i32)
            .collect();
        (
            Some("advanced".to_string()),
            Some(scryer_domain::MonitorSelection {
                seasons,
                series_movies: vec![],
            }),
        )
    } else {
        (None, None)
    };
    let result: Result<u64, AppError> = block(fx.app.update_my_media_request(
        &acting,
        UpdateMediaRequestInput {
            request_id: request_id.clone(),
            requested_quality_profile_id: profile.clone(),
            requested_monitor_type: monitor_type,
            requested_monitor_selection: selection,
            requested_lease_days: None,
        },
    ))
    .map(|_| 1);
    let stored = block(fx.request(&request_id)).ok_or("the request vanished")?;
    let mut expected = serde_json::Map::new();
    let mut actual = serde_json::Map::new();
    // 0022 lists one status per edit; it has one edit.
    let status = expect["http_status"]
        .as_i64()
        .or_else(|| expect["http_statuses"][0].as_i64())
        .ok_or("no http status")?;
    expected.insert("class".into(), json!(http_class(status)?));
    actual.insert("class".into(), json!(class(&result)));
    if let Some(pattern) = expect["message_matches"].as_str() {
        expected.insert("message_matches".into(), json!(true));
        actual.insert(
            "message_matches".into(),
            json!(matches_literal(pattern, &error_message(&result))?),
        );
    }
    // The stored profile: the case's saved profile, else unchanged ("1080p").
    let saved_profile = if expect["saved"]["profileId"].as_i64().is_some() {
        profile
    } else {
        "1080p".to_string()
    };
    expected.insert("profile".into(), json!(saved_profile));
    actual.insert("profile".into(), json!(stored.requested_quality_profile_id));
    expected.insert("facet".into(), json!(format!("{request_facet:?}")));
    actual.insert("facet".into(), json!(format!("{:?}", stored.facet)));
    Ok((Value::Object(expected), Value::Object(actual)))
}

/// 0015..0019: season edits next to other pending requests and the library's
/// seasons. The library series is added after the requests are filed, as the
/// seasons they hold were still requestable then.
fn season_edits(id: &str) -> Result<(Value, Value), String> {
    let c = case("request_route.json", id)?;
    let given = &c["input"]["given"];
    let requests = given["requests"].as_array().ok_or("no requests")?;
    let edits = given["edits"].as_array().ok_or("no edits")?;
    let expect = &c["expect"];
    let mut fx = block(fixture());
    let mut owners = Vec::new();
    let mut ids = Vec::new();
    for request in requests {
        let owner = requester(&request["requested_by"])?;
        let request_id = block(fx.submit(
            &owner,
            MediaFacet::Series,
            subject(request["tmdb_id"].as_i64().ok_or("no tmdb id")?),
            Some(seasons_of(&request["seasons"])),
        ));
        block(fx.age(&request_id));
        owners.push(owner);
        ids.push(request_id);
    }
    if let Some(media_seasons) = given["media_seasons"].as_array() {
        // Every season named starts missing (Seerr UNKNOWN).
        let mut library: BTreeMap<i32, LibrarySeason> = requests
            .iter()
            .map(|request| &request["seasons"])
            .chain(edits.iter().map(|edit| &edit["body"]["seasons"]))
            .flat_map(seasons_of)
            .map(|season| (season, LibrarySeason::Missing))
            .collect();
        for season in media_seasons {
            let number = season["seasonNumber"]
                .as_i64()
                .ok_or("a media season without a number")? as i32;
            let status = season["status"]
                .as_str()
                .ok_or("a media season without a status")?;
            library.insert(number, library_season(status)?);
        }
        block(fx.add_library_series(
            subject(requests[0]["tmdb_id"].as_i64().ok_or("no tmdb id")?),
            &library.into_iter().collect::<Vec<_>>(),
        ));
    }
    let mut inputs = Vec::new();
    for edit in edits {
        let n = edit["request"].as_u64().ok_or("an edit of no request")? as usize;
        let by = &requests[n]["requested_by"];
        inputs.push((
            n,
            actor(&edit["actor"], Some((by, &owners[n])))?,
            UpdateMediaRequestInput {
                request_id: ids[n].clone(),
                requested_quality_profile_id: "1080p".to_string(),
                requested_monitor_type: Some("advanced".to_string()),
                requested_monitor_selection: Some(scryer_domain::MonitorSelection {
                    seasons: seasons_of(&edit["body"]["seasons"]),
                    series_movies: vec![],
                }),
                requested_lease_days: None,
            },
        ));
    }
    let before = block(fx.requests());
    let edited: Vec<usize> = inputs.iter().map(|(n, ..)| *n).collect();
    let results: Vec<Result<_, AppError>> = block(async {
        let mut results = Vec::new();
        if given["concurrent"].as_bool() == Some(true) {
            let [(_, a1, i1), (_, a2, i2)] = &inputs[..] else {
                return Err("two concurrent edits expected");
            };
            let (first, second) = tokio::join!(
                fx.app.update_my_media_request(a1, i1.clone()),
                fx.app.update_my_media_request(a2, i2.clone())
            );
            results.extend([first, second]);
        } else {
            for (_, acting, input) in inputs {
                results.push(fx.app.update_my_media_request(&acting, input).await);
            }
        }
        Ok(results)
    })?;
    let after = block(fx.requests());
    let row = |rows: &[scryer_domain::MediaRequest], n: usize| {
        rows.iter()
            .find(|request| request.id == ids[n])
            .cloned()
            .ok_or("the request vanished")
    };
    let mut classes = Vec::new();
    for (n, result) in edited.into_iter().zip(results) {
        classes.push(match result.map(|_| 1) {
            Ok(_) if row(&before, n)?.updated_at == row(&after, n)?.updated_at => "unchanged",
            result => class(&result),
        });
    }
    let mut stored: Vec<Vec<i32>> = Vec::new();
    for n in 0..ids.len() {
        let mut seasons = row(&after, n)?
            .requested_monitor_selection
            .map(|selection| selection.seasons)
            .unwrap_or_default();
        seasons.sort();
        stored.push(seasons);
    }

    let mut want_classes = Vec::new();
    for status in expect["http_statuses"].as_array().ok_or("no statuses")? {
        want_classes.push(match status.as_i64().ok_or("no status")? {
            202 => "unchanged",
            status => http_class(status)?,
        });
    }
    let mut expected = serde_json::Map::new();
    let mut actual = serde_json::Map::new();
    expected.insert("classes".into(), json!(want_classes));
    actual.insert("classes".into(), json!(classes));
    if !expect["seasons"].is_null() {
        expected.insert("seasons".into(), expect["seasons"].clone());
        actual.insert("seasons".into(), json!(stored));
    }
    if !expect["holders_of_season_2"].is_null() {
        expected.insert("holders_of_2".into(), expect["holders_of_season_2"].clone());
        let holders = stored.iter().filter(|seasons| seasons.contains(&2)).count();
        actual.insert("holders_of_2".into(), json!(holders));
        expected.insert("all_seasons".into(), expect["all_seasons_sorted"].clone());
        let mut all = stored.concat();
        all.sort();
        actual.insert("all_seasons".into(), json!(all));
    }
    Ok((Value::Object(expected), Value::Object(actual)))
}

#[test]
fn ser_requests_edit() {
    run(
        "scryer-application::parity_requests::ser_requests_edit",
        &[
            ("SER-REQUESTS-0013", edit_case),
            ("SER-REQUESTS-0014", edit_case),
            ("SER-REQUESTS-0015", season_edits),
            ("SER-REQUESTS-0016", season_edits),
            ("SER-REQUESTS-0017", season_edits),
            ("SER-REQUESTS-0018", season_edits),
            ("SER-REQUESTS-0019", season_edits),
            ("SER-REQUESTS-0022", edit_case),
        ],
    );
}

// ---- approve and decline (request_route.json) ----

async fn act(
    app: &AppUseCase,
    actor: &User,
    request_id: &str,
    action: &str,
) -> Result<u64, AppError> {
    match action {
        "approve" => app
            .approve_media_request(actor, request_id, "1080p", None, None, None, None)
            .await
            .map(|_| 1),
        _ => app.dismiss_media_request(actor, request_id).await,
    }
}

fn set_status_case(id: &str) -> Result<(Value, Value), String> {
    let c = case("request_route.json", id)?;
    let given = &c["input"]["given"];
    let by = &given["request"]["requested_by"];
    let owner = requester(by)?;
    let fx = block(fixture());
    let request_id = block(seed(&fx, &given["request"], &owner))?;
    let acting = actor(&given["actor"], Some((by, &owner)))?;
    let before = block(fx.request(&request_id)).ok_or("seed vanished")?;
    let expect = &c["expect"];

    if let Some(actions) = given["concurrent_actions"].as_array() {
        let actions: Vec<&str> = actions.iter().filter_map(|a| a.as_str()).collect();
        let [first, second] = actions[..] else {
            return Err("two concurrent actions expected".into());
        };
        let (a, b) = block(async {
            tokio::join!(
                act(&fx.app, &acting, &request_id, first),
                act(&fx.app, &acting, &request_id, second)
            )
        });
        let mut want: Vec<&str> = expect["http_statuses_sorted"]
            .as_array()
            .ok_or("no sorted statuses")?
            .iter()
            .map(|s| http_class(s.as_i64().unwrap_or_default()))
            .collect::<Result<_, _>>()?;
        want.sort();
        let mut got = vec![class(&a), class(&b)];
        got.sort();
        let status = block(fx.request(&request_id))
            .ok_or("request vanished")?
            .status;
        // The request ends in the status of the action that applied.
        let winner = if class(&a) == "ok" { first } else { second };
        let winner_status = expect[format!(
            "status_if_{}_won",
            if winner == "approve" {
                "approve"
            } else {
                "decline"
            }
        )]
        .as_str()
        .ok_or("no winner status")?;
        return Ok((
            json!({ "classes": want, "status": winner_status }),
            json!({ "classes": got, "status": scryer_status(status) }),
        ));
    }

    let action = given["action"].as_str().ok_or("no action")?;
    let result = block(act(&fx.app, &acting, &request_id, action));
    let after = block(fx.request(&request_id)).ok_or("request vanished")?;
    let mut expected = serde_json::Map::new();
    let mut actual = serde_json::Map::new();
    expected.insert(
        "class".into(),
        json!(http_class(
            expect["http_status"].as_i64().ok_or("no http status")?
        )?),
    );
    actual.insert("class".into(), json!(class(&result)));
    expected.insert("status".into(), expect["status"].clone());
    actual.insert("status".into(), json!(scryer_status(after.status)));
    if let Some(pattern) = expect["message_matches"].as_str() {
        expected.insert("message_matches".into(), json!(true));
        actual.insert(
            "message_matches".into(),
            json!(matches_literal(pattern, &error_message(&result))?),
        );
    }
    if expect.get("modified_by").is_some() {
        expected.insert("modified_by".into(), expect["modified_by"].clone());
        let resolver_name = after.resolved_by_user_id.as_deref().map(|resolver| {
            if resolver == acting.id {
                acting.username.clone()
            } else {
                resolver.to_string()
            }
        });
        actual.insert("modified_by".into(), json!(resolver_name));
    }
    if expect["updated_at_advances"].as_bool() == Some(true) {
        expected.insert("updated_at_advances".into(), json!(true));
        actual.insert(
            "updated_at_advances".into(),
            json!(after.updated_at > before.updated_at),
        );
    }
    Ok((Value::Object(expected), Value::Object(actual)))
}

#[test]
fn ser_requests_set_status() {
    run(
        "scryer-application::parity_requests::ser_requests_set_status",
        &[
            ("SER-REQUESTS-0023", set_status_case),
            ("SER-REQUESTS-0024", set_status_case),
            ("SER-REQUESTS-0026", set_status_case),
            ("SER-REQUESTS-0027", set_status_case),
        ],
    );
}

// ---- season exclusion on a new series request (source.json) ----

fn seasons_of(value: &Value) -> Vec<i32> {
    let mut seasons: Vec<i32> = value
        .as_array()
        .map(|a| {
            a.iter()
                .map(|n| n.as_i64().unwrap_or_default() as i32)
                .collect()
        })
        .unwrap_or_default();
    seasons.sort();
    seasons
}

/// fork (P69): the library season a Seerr season status stands for (table
/// above).
fn library_season(status: &str) -> Result<LibrarySeason, String> {
    match status {
        "AVAILABLE" | "PARTIALLY_AVAILABLE" => Ok(LibrarySeason::Files),
        "PENDING" | "PROCESSING" => Ok(LibrarySeason::Monitored),
        "UNKNOWN" | "DELETED" => Ok(LibrarySeason::Missing),
        other => Err(format!("no translation for season status {other}")),
    }
}

/// 0075: the new request's stored seasons after other requests and the
/// library's seasons hold some.
fn remaining_seasons(id: &str) -> Result<(Value, Value), String> {
    let c = case("source.json", id)?;
    let given = &c["input"]["given"];
    let others = given["other_requests"]
        .as_array()
        .ok_or("no other requests")?;
    // Every season named starts missing (Seerr UNKNOWN); the media row's
    // statuses and an approved request's seasons say otherwise.
    let mut library: BTreeMap<i32, LibrarySeason> = seasons_of(&given["seasons"])
        .into_iter()
        .map(|season| (season, LibrarySeason::Missing))
        .collect();
    let mut in_library = false;
    for season in given["media_seasons"]
        .as_array()
        .ok_or("no media seasons")?
    {
        let number = season["seasonNumber"]
            .as_i64()
            .ok_or("a media season without a number")? as i32;
        let status = season["status"]
            .as_str()
            .ok_or("a media season without a status")?;
        library.insert(number, library_season(status)?);
        in_library = true;
    }
    for approved in others
        .iter()
        .filter(|other| other["status"].as_str() == Some("APPROVED"))
    {
        for season in seasons_of(&approved["seasons"]) {
            let state = library.entry(season).or_insert(LibrarySeason::Monitored);
            if *state == LibrarySeason::Missing {
                *state = LibrarySeason::Monitored;
            }
        }
        in_library = true;
    }
    let mut fx = block(fixture());
    block(async {
        if in_library {
            fx.add_library_series(75, &library.into_iter().collect::<Vec<_>>())
                .await;
        }
        for (n, other) in others
            .iter()
            .enumerate()
            .filter(|(_, other)| other["status"].as_str() != Some("APPROVED"))
        {
            let user = requester(&json!({ "name": format!("other-{n}") }))?;
            let rid = fx
                .submit(
                    &user,
                    MediaFacet::Series,
                    75,
                    Some(seasons_of(&other["seasons"])),
                )
                .await;
            if let Some(status) = seerr_status(other["status"].as_str().ok_or("no status")?)? {
                fx.force_status(&rid, status).await;
            }
        }
        let new_user = requester(&json!({ "name": "new-requester" }))?;
        let rid = fx
            .submit(
                &new_user,
                MediaFacet::Series,
                75,
                Some(seasons_of(&given["seasons"])),
            )
            .await;
        let stored = fx.request(&rid).await.ok_or("the new request vanished")?;
        let mut got = stored
            .requested_monitor_selection
            .map(|s| s.seasons)
            .unwrap_or_default();
        got.sort();
        Ok((
            json!(seasons_of(&c["expect"]["requested_seasons"])),
            json!(got),
        ))
    })
}

/// 0076: a series whose requested seasons are all available is refused.
fn no_seasons_available(id: &str) -> Result<(Value, Value), String> {
    let c = case("source.json", id)?;
    let given = &c["input"]["given"];
    let requested = seasons_of(&given["body"]["seasons"]);
    let available: Vec<i32> = given["media_seasons"]
        .as_array()
        .ok_or("no media seasons")?
        .iter()
        .filter(|s| s["status"].as_str() == Some("AVAILABLE"))
        .map(|s| s["seasonNumber"].as_i64().unwrap_or_default() as i32)
        .collect();
    if !requested.iter().all(|s| available.contains(s)) {
        return Err(
            "the request names a season that is not available: no title-level translation".into(),
        );
    }
    let mut fx = block(fixture());
    let user = requester(&json!({ "name": "demo" }))?;
    let result = block(async {
        // Every requested season available: the series is in the library
        // with those seasons on disk.
        let seasons: Vec<(i32, LibrarySeason)> = requested
            .iter()
            .map(|season| (*season, LibrarySeason::Files))
            .collect();
        fx.add_library_series(76, &seasons).await;
        fx.app
            .submit_media_request(&user, fx.input(MediaFacet::Series, 76, Some(requested)))
            .await
    });
    let expected = c["expect"]["error"].as_str().ok_or("no expected error")?;
    // Any refusal stands for the named error; a created request does not.
    Ok((
        json!(expected),
        json!(if result.is_err() { expected } else { "created" }),
    ))
}

#[test]
fn ser_requests_season_exclusion() {
    run(
        "scryer-application::parity_requests::ser_requests_season_exclusion",
        &[
            ("SER-REQUESTS-0075", remaining_seasons),
            ("SER-REQUESTS-0076", no_seasons_available),
        ],
    );
}

// ---- watchlist sync (source.json) ----

/// 0079: the items a member's sync files a request for.
fn watchlist_gate(id: &str) -> Result<(Value, Value), String> {
    let c = case("source.json", id)?;
    let given = &c["input"]["given"];
    let keys: Vec<String> = given["watchlist"]
        .as_array()
        .ok_or("no watchlist")?
        .iter()
        .map(|i| {
            i["tmdbId"]
                .as_i64()
                .map(|n| n.to_string())
                .ok_or("an item without a tmdb id")
        })
        .collect::<Result<_, _>>()?;
    let key_refs: Vec<&str> = keys.iter().map(String::as_str).collect();
    // Seerr's per-user auto-request permission is Scryer's per-member list
    // policy (table above).
    let permissions = super::strings(&given["user"]["permissions"]);
    let auto_request = permissions.iter().any(|p| {
        matches!(
            p.as_str(),
            "AUTO_REQUEST" | "AUTO_REQUEST_MOVIE" | "AUTO_REQUEST_TV"
        )
    });
    let policy = match (
        auto_request,
        permissions.iter().any(|p| p == "AUTO_APPROVE"),
    ) {
        (false, _) => ListPolicy::None,
        (true, true) => ListPolicy::Auto,
        (true, false) => ListPolicy::Approval,
    };
    let requested: Vec<String> = block(watchlist_sync(Some(policy), &key_refs))
        .into_iter()
        .map(|(k, _)| k)
        .collect();
    let expected: Vec<String> = c["expect"]["requested"]
        .as_array()
        .ok_or("no expected requests")?
        .iter()
        .map(|i| {
            i["tmdbId"]
                .as_i64()
                .map(|n| n.to_string())
                .unwrap_or_else(|| i.to_string())
        })
        .collect();
    // The synced key is the item's own key (its tmdb id here).
    Ok((json!(expected), json!(requested)))
}

/// 0080: the request a watchlist item becomes.
fn watchlist_request(id: &str) -> Result<(Value, Value), String> {
    let c = case("source.json", id)?;
    let item = &c["input"]["given"]["watchlist"][0];
    let facet = match item["type"].as_str() {
        Some("show") => MediaFacet::Series,
        Some("movie") => MediaFacet::Movie,
        other => return Err(format!("no translation for watchlist type {other:?}")),
    };
    let fx = block(fixture());
    let stored = block(fx.list_request(facet, 80))
        .map_err(|e| format!("the list request was refused: {e}"))?;
    let seasons_all = matches!(
        stored.requested_monitor_type.as_deref(),
        None | Some("allepisodes")
    );
    let expect = &c["expect"]["request"];
    Ok((
        json!({
            "mediaType": expect["mediaType"],
            "seasons_all": expect["seasons"].as_str() == Some("all"),
            "isAutoRequest": expect["isAutoRequest"],
        }),
        json!({
            "mediaType": if stored.facet == MediaFacet::Movie { "movie" } else { "tv" },
            "seasons_all": seasons_all,
            "isAutoRequest": is_personal_list_origin(&stored.origin),
        }),
    ))
}

#[test]
fn ser_requests_watchlist_gate() {
    run(
        "scryer-application::parity_requests::ser_requests_watchlist_gate",
        &[
            ("SER-REQUESTS-0079", watchlist_gate),
            ("SER-REQUESTS-0080", watchlist_request),
        ],
    );
}

// ---- first Plex sign-in (source.json) ----

/// The Seerr permission names of a stored bitmask (bits verified against the
/// captured config: 8388768 = REQUEST + AUTO_APPROVE + AUTO_REQUEST).
fn permission_names(mask: i64) -> Result<Vec<String>, String> {
    const BITS: &[(i64, &str)] = &[
        (2, "ADMIN"),
        (16, "MANAGE_REQUESTS"),
        (32, "REQUEST"),
        (128, "AUTO_APPROVE"),
        (8_388_608, "AUTO_REQUEST"),
    ];
    let mut names = Vec::new();
    let mut rest = mask;
    for &(bit, n) in BITS {
        if rest & bit != 0 {
            names.push(n.to_string());
            rest &= !bit;
        }
    }
    if rest != 0 {
        return Err(format!(
            "permission bits {rest} have no verified translation"
        ));
    }
    Ok(names)
}

fn plex_sign_in(id: &str) -> Result<(Value, Value), String> {
    let c = case("source.json", id)?;
    let given = &c["input"]["given"];
    if given["newPlexLogin"].as_bool() != Some(true)
        || given["existing_user"].as_bool() == Some(true)
    {
        return Err("only a first sign-in with new Plex sign-in on is translated".into());
    }
    let names = permission_names(
        given["defaultPermissions"]
            .as_i64()
            .ok_or("no default permissions")?,
    )?;
    if names.iter().any(|p| p == "ADMIN") {
        return Err("ADMIN is an app permission, no default-grant translation".into());
    }
    let grants: Vec<MediaServerDefaultLibraryGrant> = super::authorization(&names)?
        .libraries
        .into_iter()
        .map(|(library_id, permissions)| MediaServerDefaultLibraryGrant {
            library_id,
            permissions,
        })
        .collect();
    let grants: Vec<LibraryGrant> = normalize_default_library_grants(grants)
        .into_iter()
        .map(|g| LibraryGrant {
            user_id: "new-user".into(),
            library_id: g.library_id,
            permissions: g.permissions,
        })
        .collect();
    let user = User {
        id: "new-user".into(),
        username: "new-user".into(),
        password_hash: None,
        password_change_required: false,
        account_kind: UserAccountKind::ExternalAutoProvisioned,
        authorization: Default::default(),
    };
    let auth = build_user_authorization(&user, AppPermissionMask::NONE, grants);
    let expected: Vec<(&str, &str)> = ["movie", "tv"]
        .iter()
        .map(|m| (*m, super::seerr_status(&names, m)))
        .collect();
    let actual: Vec<(&str, &str)> = ["movie", "tv"]
        .iter()
        .map(|m| (*m, super::scryer_status(&auth, m)))
        .collect();
    Ok((json!(expected), json!(actual)))
}

#[test]
fn ser_requests_plex_sign_in() {
    run(
        "scryer-application::parity_requests::ser_requests_plex_sign_in",
        &[("SER-REQUESTS-0081", plex_sign_in)],
    );
}
