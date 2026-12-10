//! The change feed: "what changed since?" — the port of `ChangesService` +
//! `ChangesEndpoints` + `ChangeCursor`.
//!
//! <para>This is NOT a replication feed, and the distinction is what keeps the
//! design honest. It reports a NOTICE — entity, id, project, when — and never
//! the row. A client that receives an entry drops the cached read and asks the
//! ordinary endpoint for the data, so there is exactly one shape per resource
//! on the wire and exactly one place that decides what a client may see.</para>
//!
//! <para>Scope is the fence, not a filter applied afterwards. The company-wide
//! feed only carries rows that belong to no project, which every signed-in
//! account can already read. The project feed requires membership AND the
//! per-entity view permission: a member who may see drawings but not the weld
//! map is told about drawings only. Reporting an entity they cannot read would
//! be a slow leak — the ids and the pace of a register they are not allowed to
//! open.</para>
//!
//! <para>Paging is a KEYSET, and the difference from a clock cursor is a data
//! loss, not a nicety. Every table is read with its own LIMIT (page size plus
//! one, to learn whether that table has more); the merged list is cut at the
//! page size. A TRUNCATED answer therefore has to name the last row it
//! actually sent — `(stamp, table order, id)` — because the server clock is
//! ahead of the rows the cut threw away. A COMPLETE answer can name the clock,
//! because nothing was cut: everything up to that moment was seen.</para>
//!
//! <para>The cursor is byte-compatible with the .NET encoder: base64url of
//! `v1|ticks|tableOrder|id`, where ticks are .NET `DateTime.Ticks` — 100-nanosecond
//! intervals since 0001-01-01 UTC, NOT the Unix epoch. Both servers write into
//! the same client store during the strangler period, so a cursor the .NET
//! server issued must mean the same position here, and vice versa.</para>

use axum::Json;
use axum::extract::State;
use base64::Engine;
use chrono::{DateTime, FixedOffset, Utc};
use serde::{Deserialize, Serialize};

use crate::AppState;
use crate::auth::CurrentUser;
use crate::db::{PgPool, Row};
use crate::error::{ApiError, ApiResult};
use crate::http_errors::{ApiPath, ApiQuery};
use crate::permission_gate::PermissionMap;
use crate::permissions;
use crate::routes::dotnet_utc_json;

/// Rows per answer when the caller does not say. A poll every minute on a
/// quiet project usually returns nothing; on a busy one it returns a few
/// dozen, and 500 keeps the response small enough to be free.
pub const DEFAULT_LIMIT: i64 = 500;

/// The most one answer will carry. Beyond this the caller is told `hasMore`
/// and asks again from `nextCursor` — a client that has been away for a week
/// must not ask for a year of changes in one response.
pub const MAX_LIMIT: i64 = 2000;

mod catalogue;
#[cfg(test)]
mod scratch_tests;
#[cfg(test)]
mod tests;

#[cfg(test)]
use catalogue::*;
pub use catalogue::{global_read, project_read, stamp_expression};

// ------------------------------------------------------------------ cursor

const CURSOR_PREFIX: &str = "v1";
/// Ticks per second: .NET `DateTime` counts 100-nanosecond intervals.
const TICKS_PER_SECOND: i64 = 10_000_000;
/// Seconds between 0001-01-01 UTC and the Unix epoch. Adding it moves a Unix
/// timestamp into .NET's timeline.
const TICKS_EPOCH_OFFSET_SECONDS: i64 = 62_135_596_800;
/// `DateTime.MaxValue.Ticks` — the bound .NET's own parser enforces.
const MAX_TICKS: i64 = 3_155_378_975_999_999_999;

/// A position in the change feed: the last row one answer carried, as
/// (stamp, table order, id).
///
/// <para>Why not a timestamp alone: the feed merges several tables into one
/// ordered list and cuts that list at `limit`. A timestamp boundary cannot say
/// WHICH rows of a stamp were already sent, so the next page either repeats a
/// table from the start of the stamp or skips the rows of that stamp no table
/// ever returned. The id (and the table it belongs to, because two tables have
/// their own id sequences) makes the boundary exact.</para>
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChangeCursor {
    pub stamp: DateTime<Utc>,
    pub table_order: i32,
    pub id: i64,
}

impl ChangeCursor {
    /// The position used for "everything up to a moment, in every table",
    /// which is what a complete answer can honestly claim.
    pub const BEFORE_ALL_TABLES: i32 = -1;

    /// The opaque string a client stores and sends back — base64url of
    /// `v1|ticks|tableOrder|id`, no padding, exactly what
    /// `ChangeCursor.Encode` writes.
    pub fn encode(&self) -> String {
        let raw = format!(
            "{CURSOR_PREFIX}|{}|{}|{}",
            ticks_of(self.stamp),
            self.table_order,
            self.id
        );
        base64::engine::general_purpose::STANDARD
            .encode(raw.as_bytes())
            .trim_end_matches('=')
            .replace('+', "-")
            .replace('/', "_")
    }

    /// Read a cursor a client sent. `None` for anything this version did not
    /// write — a truncated, hand-edited or future-shaped token must make the
    /// caller ask again from a safe point, never be guessed at. The decode is
    /// the .NET `TryParse` path: back to the standard alphabet, re-pad, then
    /// base64.
    pub fn parse(raw: &str) -> Option<Self> {
        if raw.trim().is_empty() {
            return None;
        }
        let mut padded = raw.trim().replace('-', "+").replace('_', "/");
        while !padded.len().is_multiple_of(4) {
            padded.push('=');
        }
        let text = base64::engine::general_purpose::STANDARD
            .decode(padded.as_bytes())
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())?;
        let parts: Vec<&str> = text.split('|').collect();
        if parts.len() != 4 || parts[0] != CURSOR_PREFIX {
            return None;
        }
        let ticks: i64 = parts[1].parse().ok()?;
        if !(0..=MAX_TICKS).contains(&ticks) {
            return None;
        }
        let table_order: i32 = parts[2].parse().ok()?;
        if table_order < Self::BEFORE_ALL_TABLES {
            return None;
        }
        let id: i64 = parts[3].parse().ok()?;
        if id < 0 {
            return None;
        }
        Some(Self {
            stamp: stamp_of_ticks(ticks)?,
            table_order,
            id,
        })
    }
}

/// .NET ticks → the same instant as `DateTime<Utc>`. Ticks are 100ns intervals
/// counted from 0001-01-01; the conversion is exact for the microseconds
/// PostgreSQL stores (every microsecond is ten ticks).
pub fn ticks_of(stamp: DateTime<Utc>) -> i64 {
    (stamp.timestamp() + TICKS_EPOCH_OFFSET_SECONDS) * TICKS_PER_SECOND
        + i64::from(stamp.timestamp_subsec_nanos()) / 100
}

/// The inverse of `ticks_of`. `None` only for a tick count outside what a
/// `DateTime<Utc>` can hold — the parse bounds above keep real cursors inside.
pub fn stamp_of_ticks(ticks: i64) -> Option<DateTime<Utc>> {
    let seconds = ticks.div_euclid(TICKS_PER_SECOND) - TICKS_EPOCH_OFFSET_SECONDS;
    let subsecond_ticks = ticks.rem_euclid(TICKS_PER_SECOND);
    DateTime::from_timestamp(seconds, (subsecond_ticks * 100) as u32)
}

// ------------------------------------------------------------------ wire

/// One row that changed since a moment, as the feed reports it — a NOTICE, not
/// the row itself. The entity name maps to the cached reads that must be
/// dropped; the project code travels with the entry so a project row's change
/// does not drop another project's cache.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ChangeEntryWire {
    pub entity: String,
    pub id: i64,
    #[serde(rename = "projectCode")]
    pub project_code: Option<String>,
    /// The stamp, in the UTC shape the rest of this server writes timestamps.
    #[serde(rename = "updatedAt")]
    pub updated_at: serde_json::Value,
    pub deleted: bool,
}

/// The answer to "what changed since".
///
/// <para>`serverTime` is the server's own clock at the moment of asking. It is
/// NOT a cursor: a transaction that was still open when this ran commits with
/// an EARLIER `updated_at` (Postgres stamps transaction start), so a cursor
/// built from the clock would step over rows that commit late.</para>
///
/// <para>`hasMore` means the limit cut the answer short: send `nextCursor` as
/// the next `cursor` and keep going. It is not an error, and it does not
/// replace the client's stored cursor: until the drain is finished the stored
/// cursor must stay where it was.</para>
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ChangesResultWire {
    pub changes: Vec<ChangeEntryWire>,
    #[serde(rename = "serverTime")]
    pub server_time: serde_json::Value,
    #[serde(rename = "hasMore")]
    pub has_more: bool,
    #[serde(rename = "nextCursor")]
    pub next_cursor: Option<String>,
}

fn stamp_key(entry: &ChangeEntryWire) -> DateTime<Utc> {
    stamp_of_wire(&entry.updated_at).unwrap_or(DateTime::<Utc>::MIN_UTC)
}

/// The instant behind a formatted UTC stamp — the inverse of `dotnet_utc_json`.
fn stamp_of_wire(value: &serde_json::Value) -> ApiResult<DateTime<Utc>> {
    value
        .as_str()
        .and_then(|text| DateTime::parse_from_rfc3339(text).ok())
        .map(|parsed| parsed.with_timezone(&Utc))
        .ok_or_else(|| ApiError::new_internal("A change stamp is not a UTC instant."))
}

fn clamp(limit: Option<i64>) -> i64 {
    match limit {
        None => DEFAULT_LIMIT,
        Some(value) if value <= 0 => DEFAULT_LIMIT,
        Some(value) => value.min(MAX_LIMIT),
    }
}

/// The cursor the client sends for `since`.
///
/// <para>A missing value is not "everything" — it is a client that has never
/// read this feed, and answering with the whole history would be a full table
/// scan handed back as JSON. It means "from now": the caller is told the
/// server's time and starts watching from there, which is exactly what a
/// first poll needs.</para>
///
/// <para>A value that is not UTC is refused rather than guessed at. The column
/// it is compared against is TIMESTAMPTZ, and a local time interpreted as UTC
/// would silently shift the cursor by hours — every row in the gap reported
/// once more, or worse, once less.</para>
pub fn read_since(since: Option<&str>) -> ApiResult<DateTime<Utc>> {
    let Some(raw) = since.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(Utc::now());
    };
    // .NET's model binder labels a timestamp without an offset as Unspecified,
    // which ReadSince refuses. Keeping the raw text lets this handler produce the
    // same 400 validation_failed instead of Axum's generic malformed_request.
    if !raw.ends_with('Z') && !raw.ends_with('z') {
        return Err(ApiError::invalid(
            "since",
            "The cursor must be UTC with an explicit offset (a trailing Z).",
        ));
    }
    let value = DateTime::parse_from_rfc3339(raw).map_err(|_| {
        ApiError::invalid(
            "since",
            "The cursor must be UTC with an explicit offset (a trailing Z).",
        )
    })?;
    if *value.offset() != FixedOffset::east_opt(0).expect("a zero offset exists") {
        return Err(ApiError::invalid(
            "since",
            "The cursor must be UTC with an explicit offset (a trailing Z).",
        ));
    }
    Ok(value.with_timezone(&Utc))
}

// --------------------------------------------------------------- handlers

#[derive(Debug, Deserialize)]
pub struct ChangesQuery {
    #[serde(default)]
    pub since: Option<String>,
    #[serde(default, rename = "cursor")]
    pub cursor: Option<String>,
    #[serde(default)]
    pub limit: Option<i64>,
}

/// `GET /api/v1/changes` — company-wide rows changed since a moment: welders,
/// certificates, workforce, tasks, attachments.
pub async fn list_global_changes(
    State(state): State<AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    ApiQuery(query): ApiQuery<ChangesQuery>,
) -> ApiResult<Json<ChangesResultWire>> {
    let user = require_user(user)?;
    let since = read_since(query.since.as_deref())?;
    Ok(Json(
        global_read(
            &state.pool,
            since,
            query.cursor.as_deref(),
            query.limit,
            &user,
        )
        .await?,
    ))
}

/// `GET /api/v1/projects/{code}/changes` — rows changed inside one project
/// since a moment. Entities the caller may not view are skipped.
///
/// <para>The permission map arrives preloaded by the request middleware (the
/// path names the project), so this handler reads it from the extensions — the
/// same arrangement the dashboard handler uses.</para>
pub async fn list_project_changes(
    State(state): State<AppState>,
    axum::Extension(user): axum::Extension<Option<CurrentUser>>,
    axum::Extension(map): axum::Extension<PermissionMap>,
    ApiPath(code): ApiPath<String>,
    ApiQuery(query): ApiQuery<ChangesQuery>,
) -> ApiResult<Json<ChangesResultWire>> {
    let user = require_user(user)?;
    let since = read_since(query.since.as_deref())?;
    Ok(Json(
        project_read(
            &state.pool,
            &code,
            since,
            query.cursor.as_deref(),
            query.limit,
            &user,
            &map,
        )
        .await?,
    ))
}

/// The one session gate both handlers share.
fn require_user(user: Option<CurrentUser>) -> ApiResult<CurrentUser> {
    user.ok_or_else(ApiError::not_signed_in)
}
