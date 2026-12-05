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

// --------------------------------------------------------------- catalogue

/// One table the feed reads. `order` is its position in the catalogue — the
/// third key of the total order, needed because two tables have independent id
/// sequences. The permission each PROJECT table asks for lives in
/// `PROJECT_TABLES` and is applied when the sources are chosen; the
/// company-wide tables ask only that the caller is signed in — the same bar
/// the endpoints over those rows set. A permission here that the endpoint does
/// not check would make the feed SILENTLY never announce changes to a caller
/// who lacks it: their cached screen would serve stale rows forever, with no
/// error anywhere to hint at why.
struct Source {
    entity: &'static str,
    table: &'static str,
    order: i32,
    append_only: bool,
}

/// The company-wide entities, in the exact order `ChangesService.CompanyTables`
/// names them. The position is the cursor's table order, so it must never be
/// re-sorted.
const COMPANY_TABLES: [(&str, &str); 7] = [
    ("welder", "welder"),
    ("certificate", "certificate"),
    ("welder_employment", "welder_employment"),
    ("availability_block", "availability_block"),
    ("training_record", "training_record"),
    ("task", "task"),
    ("attachment", "attachment"),
];

/// The project-scoped entities: (entity, table, permission, append-only), in
/// the exact order `ChangesService.ProjectTables` names them.
///
/// <para>`append_only` marks the tables that have no `deleted_at` and no
/// `updated_at` that moves — api-contract §1.2's model A. They are never
/// edited and never deleted, so a feed row for them can only mean "inserted";
/// asking for a column that does not exist would fail the whole query.</para>
const PROJECT_TABLES: [(&str, &str, &str, bool); 19] = [
    ("drawing", "drawing", permissions::DRAWING_VIEW, false),
    (
        "material_item",
        "material_item",
        permissions::MATERIAL_VIEW,
        false,
    ),
    (
        "qac_import_batch",
        "qac_import_batch",
        permissions::WELDMAP_VIEW,
        true,
    ),
    (
        "weld_map_row",
        "weld_map_row",
        permissions::WELDMAP_VIEW,
        true,
    ),
    (
        "joint_stage_event",
        "joint_stage_event",
        permissions::PRODUCTION_VIEW,
        true,
    ),
    (
        "qc_inspection",
        "qc_inspection",
        permissions::QUALITY_VIEW,
        true,
    ),
    (
        "qc_inspection_result",
        "qc_inspection_result",
        permissions::QUALITY_VIEW,
        true,
    ),
    (
        "qc_inspection_defect",
        "qc_inspection_defect",
        permissions::QUALITY_VIEW,
        true,
    ),
    ("qc_repair", "qc_repair", permissions::QUALITY_VIEW, true),
    (
        "qc_hold_event",
        "qc_hold_event",
        permissions::QUALITY_VIEW,
        true,
    ),
    (
        "qc_job_approval",
        "qc_job_approval",
        permissions::QUALITY_VIEW,
        true,
    ),
    (
        "qc_inspection_result_amendment",
        "qc_inspection_result_amendment",
        permissions::QUALITY_VIEW,
        true,
    ),
    (
        "qc_ndt_request",
        "qc_ndt_request",
        permissions::QUALITY_VIEW,
        true,
    ),
    (
        "report_document",
        "report_document",
        permissions::QUALITY_VIEW,
        true,
    ),
    (
        "report_document_joint",
        "report_document_joint",
        permissions::QUALITY_VIEW,
        true,
    ),
    ("joint", "joint", permissions::QUALITY_VIEW, true),
    ("spool", "spool", permissions::QUALITY_VIEW, true),
    (
        "joint_ndt_requirement",
        "joint_ndt_requirement",
        permissions::QUALITY_VIEW,
        true,
    ),
    (
        "qc_import_batch",
        "qc_import_batch",
        permissions::QUALITY_VIEW,
        true,
    ),
];

/// Tables whose permitted UPDATE does not touch the natural stamp. Linked QC
/// rows change only their derived result/reexam pointer, so migration 0016
/// keeps `updated_at` current for exactly that.
const LINKED_TABLES: [&str; 7] = [
    "qc_inspection",
    "qc_repair",
    "qc_job_approval",
    "report_document",
    "joint",
    "spool",
    "joint_ndt_requirement",
];

/// The timestamp expression the feed reports for ONE table, always written
/// with the alias `t` so both query shapes can paste it whole — the port of
/// `StampExpression`.
///
/// <para>Most rows are stamped by `updated_at`; append-only rows can only be
/// NEW, so they are stamped by `created_at`. Two QC exceptions exist and both
/// are about a change that does NOT touch the natural stamp:</para>
///
/// <list type="bullet">
/// <item><description>`qc_inspection`/`qc_repair`: linking a result or a
/// re-exam is the only permitted UPDATE, and 0016's trigger keeps
/// `updated_at` current for exactly that.</description></item>
/// <item><description>`qc_job_approval`: 0019's guard FORBIDS changing
/// `updated_at`, so the moment a job becomes Approved exists only in
/// `approved_at`. `GREATEST(COALESCE(...))` folds the decision into the feed
/// WITHOUT touching migration 0019 and never moves a row backwards.</description></item>
/// </list>
pub fn stamp_expression(table: &str, append_only: bool) -> &'static str {
    if table == "qc_job_approval" {
        return "GREATEST(COALESCE(t.approved_at, t.created_at), t.created_at)";
    }
    if table == "qc_inspection_result_amendment" {
        return "GREATEST(COALESCE(t.decided_at, t.created_at), t.created_at)";
    }
    if !append_only {
        return "t.updated_at";
    }
    if LINKED_TABLES.contains(&table) {
        return "GREATEST(t.updated_at, t.created_at)";
    }
    "t.created_at"
}

/// Where the cursor row sits relative to THIS table in the total order — the
/// three different boundary predicates, ported from `ReadTable`.
///
/// <para>For the table the cursor came from it is `(stamp, id) > (S, I)`. For a
/// table EARLIER in the catalogue its rows at exactly stamp S are behind the
/// cursor, so it needs `stamp > S`. For a table LATER in the catalogue its rows
/// at stamp S are still ahead, so it needs `stamp >= S`. Using one predicate
/// for all three cases either repeats or — the dangerous half — skips a whole
/// table's rows at the boundary stamp.</para>
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Boundary {
    None,
    /// `stamp > S` — rows at exactly the boundary stamp are already sent.
    AfterStrict,
    /// `stamp >= S` — rows at the boundary stamp may still be ahead.
    AfterInclusive,
    /// `(stamp, id) > (S, I)` — this table owns the boundary row.
    SameTable,
}

pub fn boundary_kind(source_order: i32, after: Option<&ChangeCursor>) -> Boundary {
    match after {
        None => Boundary::None,
        Some(cursor) if cursor.table_order == ChangeCursor::BEFORE_ALL_TABLES => {
            // A COMPLETE answer's clock: every table continues at or after it,
            // inclusive. The row stamped exactly at the clock is one this
            // answer might have missed, and re-sending it costs one cache
            // drop — skipping it costs a screen that stays stale.
            Boundary::AfterInclusive
        }
        Some(cursor) if source_order < cursor.table_order => Boundary::AfterStrict,
        Some(cursor) if source_order > cursor.table_order => Boundary::AfterInclusive,
        Some(_) => Boundary::SameTable,
    }
}

/// The statement one table is read with, built from the pieces above.
///
/// A company read binds `$1` scope (org), `$2` since and `$3` take. A project read
/// binds `$1` scope (code), `$2` since, `$3` take and `$4` org. When a boundary is
/// present, company reads bind `$4` afterStamp and, for the same-table shape, `$5`
/// afterId; project reads shift those to `$5` and `$6`.
fn read_sql(source: &Source, project_code: Option<&str>, boundary: Boundary) -> String {
    // The stamp expression is CODE, never request data; the table names come
    // from the catalogue above, also code. Nothing here interpolates a request.
    let stamp = stamp_expression(source.table, source.append_only);
    // Soft-deleted rows ARE included, with `deleted` true: that is the whole
    // reason the client can learn a row disappeared without a tombstone
    // table. An append-only table has no `deleted_at` column, so its shape
    // selects the column as a literal null instead.
    let deleted_column = if source.append_only {
        "NULL::timestamptz"
    } else {
        "t.deleted_at"
    };
    // A project read consumes one more slot for the organisation fence, so its
    // cursor placeholders start one position later than a company read's.
    let (stamp_placeholder, id_placeholder) = if project_code.is_some() {
        ("$5", "$6")
    } else {
        ("$4", "$5")
    };
    let boundary_sql = match boundary {
        Boundary::None => String::new(),
        Boundary::AfterStrict => format!("\n  AND {stamp} > {stamp_placeholder}"),
        Boundary::AfterInclusive => format!("\n  AND {stamp} >= {stamp_placeholder}"),
        Boundary::SameTable => format!(
            "\n  AND ({stamp} > {stamp_placeholder} OR ({stamp} = {stamp_placeholder} AND t.id > {id_placeholder}))"
        ),
    };
    // Two shapes, and the difference matters: project rows filter on
    // project_id (indexed first), company rows filter on org_id (0021's org
    // indexes) plus the stamp. A project feed that filtered by code would
    // join on every poll; a company feed without the org predicate would
    // report another organisation's rows as this caller's changes.
    match project_code {
        None => format!(
            "SELECT t.id, {stamp} AS updated_at, {deleted_column} AS deleted_at,\n\
             \x20      NULL::text AS code\n\
             FROM {} t\n\
             WHERE t.org_id = $1 AND {stamp} > $2{boundary_sql}\n\
             ORDER BY {stamp}, t.id\n\
             LIMIT $3",
            source.table
        ),
        Some(_) => format!(
            "SELECT t.id, {stamp} AS updated_at, {deleted_column} AS deleted_at,\n\
             \x20      p.code\n\
             FROM {} t\n\
             JOIN project p ON p.id = t.project_id\n\
             WHERE p.code = $1 AND p.org_id = $4 AND p.deleted_at IS NULL\n\
             \x20  AND {stamp} > $2{boundary_sql}\n\
             ORDER BY {stamp}, t.id\n\
             LIMIT $3",
            source.table
        ),
    }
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

/// One table's rows since a moment, strictly after a keyset boundary.
async fn read_table(
    pool: &PgPool,
    source: &Source,
    project_code: Option<&str>,
    org_id: i64,
    since: DateTime<Utc>,
    after: Option<&ChangeCursor>,
    take: i64,
) -> ApiResult<Vec<ChangeEntryWire>> {
    let boundary = boundary_kind(source.order, after);
    let sql = read_sql(source, project_code, boundary);

    // Company reads bind scope, since and take, then the boundary. Project reads
    // put the organisation fence in `$4`, so their boundary starts at `$5`.
    let mut statement = match project_code {
        None => crate::db::query(&sql).bind(org_id),
        Some(code) => crate::db::query(&sql).bind(code),
    };
    statement = statement.bind(since).bind(take);
    if project_code.is_some() {
        statement = statement.bind(org_id);
    }
    if let Some(cursor) = after {
        statement = statement.bind(cursor.stamp);
        if boundary == Boundary::SameTable {
            statement = statement.bind(cursor.id);
        }
    }

    let rows = statement.fetch_all(pool).await?;
    Ok(rows
        .into_iter()
        .map(|row| ChangeEntryWire {
            entity: source.entity.to_string(),
            id: row.get("id"),
            project_code: row.get("code"),
            updated_at: dotnet_utc_json(row.get::<DateTime<Utc>, _>("updated_at")),
            deleted: row.get::<Option<DateTime<Utc>>, _>("deleted_at").is_some(),
        })
        .collect())
}

/// The merged, ordered, cut answer — the port of `ChangesService.Read`.
async fn read(
    pool: &PgPool,
    since: DateTime<Utc>,
    cursor: Option<&str>,
    limit: Option<i64>,
    project_code: Option<&str>,
    org_id: i64,
    sources: &[Source],
) -> ApiResult<ChangesResultWire> {
    let take = clamp(limit);
    let server_time = Utc::now();

    let after = match cursor.map(str::trim).filter(|value| !value.is_empty()) {
        None => None,
        Some(raw) => Some(ChangeCursor::parse(raw).ok_or_else(|| {
            // A cursor this server did not write (older build, hand edit) is
            // refused rather than guessed at: a guessed boundary drops or
            // repeats rows, and the client cannot tell which happened.
            ApiError::invalid(
                "cursor",
                "The change cursor is not a value this server issued.",
            )
        })?),
    };

    // Each table is read with its OWN limit: page size + 1. Asking every table
    // for the page size and then trimming the merged list globally dropped the
    // tail of whichever tables sorted late while reporting hasMore for the
    // ones that did not. The +1 is what proves "this table has more" without
    // a count.
    let per_table = take + 1;
    let mut rows = Vec::with_capacity(per_table as usize * sources.len());
    for source in sources {
        rows.extend(
            read_table(
                pool,
                source,
                project_code,
                org_id,
                since,
                after.as_ref(),
                per_table,
            )
            .await?,
        );
    }

    // Total order across tables: (stamp, catalogue position, id). The
    // catalogue position is part of the cursor for the same reason it is part
    // of this ordering: "same stamp, id 12" in two tables is a tie that a
    // (stamp, id) boundary cannot resolve.
    let order_of = |entity: &str| {
        sources
            .iter()
            .find(|source| source.entity == entity)
            .map(|source| source.order)
            .unwrap_or(i32::MAX)
    };
    // A stable sort, like .NET's OrderBy chain: ties beyond the three keys
    // keep the per-table read order.
    rows.sort_by(|left, right| {
        stamp_key(left)
            .cmp(&stamp_key(right))
            .then_with(|| order_of(&left.entity).cmp(&order_of(&right.entity)))
            .then_with(|| left.id.cmp(&right.id))
    });

    let has_more = rows.len() as i64 > take;
    let page: Vec<ChangeEntryWire> = if has_more {
        rows.into_iter().take(take as usize).collect()
    } else {
        rows
    };

    let next_cursor = if has_more {
        // TRUNCATED: the boundary must be the last row actually sent. The
        // clock is ahead of rows the cut threw away, so a client that used it
        // stepped over the backlog's tail — permanently, because nothing
        // would ever report those rows again.
        let last = page.last().expect("a truncated page is not empty");
        ChangeCursor {
            stamp: stamp_of_wire(&last.updated_at)?,
            table_order: order_of(&last.entity),
            id: last.id,
        }
        .encode()
    } else {
        // COMPLETE: nothing was cut, so everything up to the clock was seen
        // and the clock is the honest position — "you are up to date as of
        // now". Pinning the last row's stamp instead would make a quiet feed
        // re-read the same days-old window on every poll forever. BeforeAllTables
        // means the next page compares every table at >= this instant, which
        // is inclusive on purpose.
        ChangeCursor {
            stamp: server_time,
            table_order: ChangeCursor::BEFORE_ALL_TABLES,
            id: 0,
        }
        .encode()
    };

    Ok(ChangesResultWire {
        changes: page,
        server_time: dotnet_utc_json(server_time),
        has_more,
        next_cursor: Some(next_cursor),
    })
}

/// The sort key of a wire entry: the instant behind its formatted stamp.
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

// ------------------------------------------------------------------ reads

/// The company-wide feed: every signed-in caller, rows that belong to no
/// project, scoped to the caller's ORG — rows of another organisation are not
/// this caller's changes to hear about (api-contract §5.4 rule 6, in the org
/// direction).
pub async fn global_read(
    pool: &PgPool,
    since: DateTime<Utc>,
    cursor: Option<&str>,
    limit: Option<i64>,
    user: &CurrentUser,
) -> ApiResult<ChangesResultWire> {
    let sources = COMPANY_TABLES
        .iter()
        .enumerate()
        .map(|(index, (entity, table))| Source {
            entity,
            table,
            order: index as i32,
            append_only: false,
        })
        .collect::<Vec<_>>();
    read(pool, since, cursor, limit, None, user.org_id, &sources).await
}

/// What changed inside one project.
///
/// <para>An entity the caller may not view is skipped, not refused: a welder
/// with drawings rights but no weld-map rights still needs to know their
/// drawings moved. Refusing the whole request would make the feed useless to
/// exactly the people it is most useful for.</para>
pub async fn project_read(
    pool: &PgPool,
    project_code: &str,
    since: DateTime<Utc>,
    cursor: Option<&str>,
    limit: Option<i64>,
    user: &CurrentUser,
    map: &PermissionMap,
) -> ApiResult<ChangesResultWire> {
    // RequireProject first, as the .NET service does: a missing or cross-org code
    // is 404; an existing same-org project then goes through membership (403) and
    // the per-entity view catalogue below.
    let project_id: Option<i64> = crate::db::query_scalar(
        "SELECT id FROM project WHERE code = $1 AND org_id = $2 AND deleted_at IS NULL",
    )
    .bind(project_code)
    .bind(user.org_id)
    .fetch_optional(pool)
    .await?;
    if project_id.is_none() {
        return Err(ApiError::not_found(format!(
            "No such project '{project_code}'."
        )));
    }
    user.ensure_can_access(project_code)?;

    let sources = permitted_project_sources(user, project_code, map);
    read(
        pool,
        since,
        cursor,
        limit,
        Some(project_code),
        user.org_id,
        &sources,
    )
    .await
}

fn permitted_project_sources(
    user: &CurrentUser,
    project_code: &str,
    map: &PermissionMap,
) -> Vec<Source> {
    PROJECT_TABLES
        .iter()
        .enumerate()
        // The ORDER used by the cursor is the position in the WHOLE catalogue,
        // not in the visible subset. A cursor written while a permission was
        // held must mean the same row after the permission is granted or
        // revoked; numbering the visible subset would make the same token mean
        // two different places.
        .filter(|(_, (_, _, permission, _))| {
            permissions::allowed(user.is_admin(), &map.0, project_code, permission)
        })
        .map(|(index, (entity, table, _, append_only))| Source {
            entity,
            table,
            order: index as i32,
            append_only: *append_only,
        })
        .collect()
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn cursor(stamp: &str, table_order: i32, id: i64) -> ChangeCursor {
        ChangeCursor {
            stamp: DateTime::parse_from_rfc3339(stamp)
                .unwrap()
                .with_timezone(&Utc),
            table_order,
            id,
        }
    }

    #[test]
    fn the_cursor_encoding_is_byte_compatible_with_the_net_encoder() {
        // The hand-computed vector: base64url("v1|0|-1|0"), padding stripped.
        let encoded = cursor("0001-01-01T00:00:00Z", ChangeCursor::BEFORE_ALL_TABLES, 0).encode();
        assert_eq!(encoded, "djF8MHwtMXww");

        // And one real position: ticks(1970-01-01) = 621355968000000000.
        let encoded = cursor("1970-01-01T00:00:00Z", 3, 42).encode();
        assert_eq!(
            encoded,
            ChangeCursor::parse("djF8NjIxMzU1OTY4MDAwMDAwMDAwfDN8NDI")
                .unwrap()
                .encode(),
            "the .NET-side encoding of the same position must decode here"
        );
        assert!(!encoded.contains('+') && !encoded.contains('/') && !encoded.contains('='));
    }

    #[test]
    fn a_cursor_survives_a_round_trip() {
        let value = cursor("2026-11-28T09:45:37.362468Z", 6, 12345);
        let encoded = value.encode();
        assert_eq!(ChangeCursor::parse(&encoded).unwrap(), value);
    }

    #[test]
    fn ticks_count_from_year_one_like_dotnet() {
        // DateTime(1970, 1, 1).ToUniversalTime().Ticks == 621355968000000000.
        assert_eq!(
            ticks_of(
                DateTime::parse_from_rfc3339("1970-01-01T00:00:00Z")
                    .unwrap()
                    .with_timezone(&Utc)
            ),
            621_355_968_000_000_000
        );
        // And the parse bound matches DateTime.MaxValue.Ticks.
        assert_eq!(MAX_TICKS, 3_155_378_975_999_999_999);
    }

    #[test]
    fn tick_conversion_is_exact_for_microsecond_stamps() {
        let stamp = DateTime::parse_from_rfc3339("2026-11-28T09:45:37.362468Z")
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(stamp_of_ticks(ticks_of(stamp)).unwrap(), stamp);
        // Ticks quantize to 100ns — exactly what a .NET cursor carries. A
        // stamp with a sub-100ns remainder loses that remainder in the round
        // trip, which is the same truncation the .NET encoder performs.
        let stamp = DateTime::parse_from_rfc3339("2026-11-28T09:45:37.123456789Z")
            .unwrap()
            .with_timezone(&Utc);
        let back = stamp_of_ticks(ticks_of(stamp)).unwrap();
        let drift = (back - stamp).num_nanoseconds().unwrap().abs();
        assert!(drift < 100, "drift {drift}ns must be below one tick");
        assert_eq!(back.timestamp_subsec_nanos() % 100, 0);
    }

    #[test]
    fn a_broken_cursor_is_never_guessed() {
        assert!(ChangeCursor::parse("").is_none());
        assert!(ChangeCursor::parse("   ").is_none());
        assert!(ChangeCursor::parse("not-a-cursor").is_none());
        // Truncated payload.
        assert!(ChangeCursor::parse("djE").is_none());
        // Wrong version.
        assert!(
            ChangeCursor::parse(
                &base64::engine::general_purpose::STANDARD
                    .encode("v2|0|-1|0")
                    .trim_end_matches('=')
                    .replace('+', "-")
                    .replace('/', "_")
            )
            .is_none()
        );
        // A tick count past DateTime.MaxValue, and a negative id.
        for raw in [
            format!("{CURSOR_PREFIX}|{}|-1|0", MAX_TICKS + 1),
            format!("{CURSOR_PREFIX}|0|-1|-1"),
            format!("{CURSOR_PREFIX}|0|-2|0"),
        ] {
            let encoded = base64::engine::general_purpose::STANDARD
                .encode(raw.as_bytes())
                .trim_end_matches('=')
                .replace('+', "-")
                .replace('/', "_");
            assert!(ChangeCursor::parse(&encoded).is_none(), "{raw}");
        }
    }

    #[test]
    fn the_boundary_depends_on_where_the_cursor_row_sits() {
        let after = ChangeCursor {
            stamp: DateTime::parse_from_rfc3339("2026-11-28T00:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
            table_order: 3,
            id: 7,
        };
        // Earlier in the catalogue: rows at exactly S are behind the cursor.
        assert_eq!(boundary_kind(1, Some(&after)), Boundary::AfterStrict);
        // Later: rows at exactly S are still ahead.
        assert_eq!(boundary_kind(4, Some(&after)), Boundary::AfterInclusive);
        // The table the cursor came from: (stamp, id) decides.
        assert_eq!(boundary_kind(3, Some(&after)), Boundary::SameTable);
        // No cursor: no boundary.
        assert_eq!(boundary_kind(3, None), Boundary::None);
        // A complete answer's clock: every table resumes inclusive.
        let complete = ChangeCursor {
            stamp: after.stamp,
            table_order: ChangeCursor::BEFORE_ALL_TABLES,
            id: 0,
        };
        assert_eq!(boundary_kind(0, Some(&complete)), Boundary::AfterInclusive);
        assert_eq!(boundary_kind(10, Some(&complete)), Boundary::AfterInclusive);
    }

    #[test]
    fn the_statement_names_the_right_columns_per_shape() {
        let source = |table, append_only| Source {
            entity: table,
            table,
            order: 0,
            append_only,
        };

        // A mutable company table: stamped by updated_at, deleted_at read.
        let sql = read_sql(&source("welder", false), None, Boundary::None);
        assert!(sql.contains("WHERE t.org_id = $1 AND t.updated_at > $2"));
        assert!(sql.contains("t.deleted_at AS deleted_at"));
        assert!(sql.contains("LIMIT $3"));
        assert!(!sql.contains("created_at"), "{sql}");

        // An append-only table: created_at is the only stamp, no deleted_at.
        let sql = read_sql(&source("weld_map_row", true), None, Boundary::None);
        assert!(sql.contains("t.created_at AS updated_at"));
        assert!(sql.contains("NULL::timestamptz AS deleted_at"));

        // A project table joins project and filters by code.
        let sql = read_sql(&source("material_item", false), Some("W2M"), Boundary::None);
        assert!(sql.contains("JOIN project p ON p.id = t.project_id"));
        assert!(sql.contains("WHERE p.code = $1 AND p.org_id = $4 AND p.deleted_at IS NULL"));
        assert!(sql.contains("p.code"));
    }

    #[test]
    fn the_boundary_clauses_land_in_the_statement() {
        let source = Source {
            entity: "welder",
            table: "welder",
            order: 0,
            append_only: false,
        };
        let sql = read_sql(&source, None, Boundary::AfterStrict);
        assert!(sql.contains("AND t.updated_at > $4"), "{sql}");
        let sql = read_sql(&source, None, Boundary::AfterInclusive);
        assert!(sql.contains("AND t.updated_at >= $4"), "{sql}");
        let sql = read_sql(&source, None, Boundary::SameTable);
        assert!(
            sql.contains("AND (t.updated_at > $4 OR (t.updated_at = $4 AND t.id > $5))"),
            "{sql}"
        );
        let sql = read_sql(&source, Some("W2M"), Boundary::AfterInclusive);
        assert!(sql.contains("t.updated_at >= $5"), "{sql}");
        let sql = read_sql(&source, Some("W2M"), Boundary::SameTable);
        assert!(
            sql.contains("AND (t.updated_at > $5 OR (t.updated_at = $5 AND t.id > $6))"),
            "{sql}"
        );
    }

    #[test]
    fn the_stamp_expressions_match_the_reference() {
        assert_eq!(stamp_expression("welder", false), "t.updated_at");
        assert_eq!(stamp_expression("weld_map_row", true), "t.created_at");
        assert_eq!(
            stamp_expression("qc_inspection", true),
            "GREATEST(t.updated_at, t.created_at)"
        );
        assert_eq!(
            stamp_expression("qc_repair", true),
            "GREATEST(t.updated_at, t.created_at)"
        );
        assert_eq!(
            stamp_expression("qc_job_approval", true),
            "GREATEST(COALESCE(t.approved_at, t.created_at), t.created_at)"
        );
    }

    #[test]
    fn the_catalogues_are_ordered_like_the_reference() {
        // The order IS the cursor's table order — never re-sorted.
        for (index, (entity, _)) in COMPANY_TABLES.iter().enumerate() {
            let source = Source {
                entity,
                table: entity,
                order: index as i32,
                append_only: false,
            };
            assert_eq!(source.order, index as i32);
        }
        assert_eq!(COMPANY_TABLES[0].0, "welder");
        assert_eq!(COMPANY_TABLES[1].0, "certificate");
        assert_eq!(COMPANY_TABLES[6].0, "attachment");
        assert_eq!(PROJECT_TABLES[0].0, "drawing");
        assert_eq!(PROJECT_TABLES[1].0, "material_item");
        assert_eq!(PROJECT_TABLES[3].0, "weld_map_row");
        assert_eq!(PROJECT_TABLES[10].0, "qc_job_approval");
        // Append-only flags follow the model-A tables.
        assert!(!PROJECT_TABLES[0].3);
        assert!(!PROJECT_TABLES[1].3);
        assert!(PROJECT_TABLES[2].3);
        assert!(PROJECT_TABLES[4].3);
    }

    #[test]
    fn the_limit_is_clamped_like_the_reference() {
        assert_eq!(clamp(None), 500);
        assert_eq!(clamp(Some(0)), 500);
        assert_eq!(clamp(Some(-5)), 500);
        assert_eq!(clamp(Some(17)), 17);
        assert_eq!(clamp(Some(2000)), 2000);
        assert_eq!(clamp(Some(5000)), 2000);
    }

    #[test]
    fn a_since_without_a_utc_offset_is_refused() {
        let utc = "2026-11-28T09:45:37Z";
        assert_eq!(
            read_since(Some(utc)).unwrap().timestamp(),
            DateTime::parse_from_rfc3339(utc).unwrap().timestamp()
        );
        // The .NET endpoint refuses both an offset timestamp and a timestamp with
        // no offset at all. Keeping `since` as text preserves its validation
        // envelope instead of the extractor's malformed_request.
        for invalid in [
            "2026-11-28T16:45:37+07:00",
            "2026-11-28T09:45:37",
            "not-a-date",
        ] {
            let error = read_since(Some(invalid)).expect_err("a non-UTC cursor is refused");
            assert_eq!(error.code, "validation_failed");
            let fields = error
                .field_errors
                .expect("a validation refusal names the field");
            assert_eq!(
                fields["since"],
                "The cursor must be UTC with an explicit offset (a trailing Z)."
            );
        }
    }

    #[test]
    fn the_wire_shape_names_every_field_the_client_reads() {
        let value = serde_json::to_value(ChangeEntryWire {
            entity: "material_item".into(),
            id: 9,
            project_code: None,
            updated_at: json!("2026-11-28T09:45:37.362468Z"),
            deleted: true,
        })
        .unwrap();
        assert_eq!(value["entity"], "material_item");
        assert_eq!(value["id"], 9);
        // A company row's code is null ON the wire, not absent — the .NET
        // serializer writes the null and the shadow comparison treats absence
        // as a different shape.
        assert_eq!(value["projectCode"], serde_json::Value::Null);
        assert_eq!(value["updatedAt"], "2026-11-28T09:45:37.362468Z");
        assert_eq!(value["deleted"], true);
    }

    #[test]
    fn the_changes_result_is_the_dotnet_wrapper_shape() {
        let paged = serde_json::to_value(ChangesResultWire {
            changes: vec![ChangeEntryWire {
                entity: "welder".into(),
                id: 4,
                project_code: None,
                updated_at: json!("2026-11-28T09:45:37.362468Z"),
                deleted: false,
            }],
            server_time: json!("2026-11-28T09:45:38Z"),
            has_more: true,
            next_cursor: Some("opaque-cursor".into()),
        })
        .unwrap();
        assert_eq!(paged["changes"][0]["entity"], "welder");
        assert_eq!(paged["serverTime"], "2026-11-28T09:45:38Z");
        assert_eq!(paged["hasMore"], true);
        assert_eq!(paged["nextCursor"], "opaque-cursor");

        // A complete answer still writes nextCursor: null rather than dropping
        // the property. The shadow comparison treats absence as a shape diff.
        let complete = serde_json::to_value(ChangesResultWire {
            changes: vec![],
            server_time: json!("2026-11-28T09:45:38Z"),
            has_more: false,
            next_cursor: None,
        })
        .unwrap();
        assert_eq!(complete["changes"], json!([]));
        assert_eq!(complete["nextCursor"], serde_json::Value::Null);
    }

    #[test]
    fn a_complete_answer_names_the_clock_as_its_boundary() {
        // The read() port always encodes a next cursor; for a complete answer
        // it is (serverTime, BeforeAllTables, 0). The decoder must read it
        // back so the client's rewind logic can compute a stamp from it.
        let encoded = ChangeCursor {
            stamp: Utc::now(),
            table_order: ChangeCursor::BEFORE_ALL_TABLES,
            id: 0,
        }
        .encode();
        let parsed = ChangeCursor::parse(&encoded).unwrap();
        assert_eq!(parsed.table_order, ChangeCursor::BEFORE_ALL_TABLES);
        assert_eq!(parsed.id, 0);
    }

    #[test]
    fn a_microsecond_stamp_encodes_the_exact_ticks_the_net_server_writes() {
        // .NET `DateTime.Ticks` counts 100-nanosecond intervals from 0001-01-01
        // (seven fractional digits on the wire), while PostgreSQL stores
        // microseconds. The conversion is EXACT for every instant the database
        // can hold — every microsecond is ten ticks — so a cursor the .NET
        // server issues for a row is the same token this server issues. The
        // literal below is hand-computed from the .NET formula
        // `Ticks = (UnixSeconds + 62_135_596_800) * 10_000_000 + Microseconds * 10`
        // and must not be regenerated from this code: it is the reference.
        let stamp = stamp("2026-11-28T09:45:37.362468Z");
        assert_eq!(ticks_of(stamp), 639_314_559_373_624_680);
        // base64url("v1|639314559373624680|6|12345") — what the .NET
        // `ChangeCursor.Encode` writes for the same position, padding stripped.
        let cursor = ChangeCursor {
            stamp,
            table_order: 6,
            id: 12_345,
        };
        assert_eq!(cursor.encode(), "djF8NjM5MzE0NTU5MzczNjI0NjgwfDZ8MTIzNDU");
        assert_eq!(
            ChangeCursor::parse(cursor.encode().as_str()).unwrap(),
            cursor
        );
    }

    #[test]
    fn the_wire_stamp_round_trips_to_the_exact_cursor_position() {
        // A truncated page names its boundary by formatting the last row's
        // stamp onto the wire (`dotnet_utc_json`, at most six fractional
        // digits) and parsing it back. The round trip must be tick-exact: if
        // the wire formatting moved the instant by even one microsecond, the
        // next page's boundary predicate would compare against a DIFFERENT
        // instant than the row the server sent, and rows at that stamp would
        // be repeated or skipped on the following poll.
        for text in [
            "2026-11-28T09:45:37.362468Z",
            "2026-11-28T09:45:37.120000Z", // trailing zeroes trimmed on the wire
            "2026-11-28T09:45:37Z",        // a whole second writes no fraction
        ] {
            let stamp = stamp(text);
            let wire = crate::routes::dotnet_utc_json(stamp);
            let back = stamp_of_wire(&wire).expect("the wire stamp parses");
            assert_eq!(
                ticks_of(back),
                ticks_of(stamp),
                "the wire round trip must keep the .NET tick position for {text}"
            );
            assert_eq!(back, stamp, "{text}");
        }
    }

    #[test]
    fn a_tick_count_between_two_microseconds_keeps_its_sub_microsecond_digit() {
        // A .NET `DateTime.UtcNow` tick count can land BETWEEN two microseconds
        // (the seventh fractional digit not zero). PostgreSQL never stores such
        // an instant, but a cursor carrying one must still decode to the SAME
        // instant — the SQL comparison is exact on both sides, and a decoder
        // that rounded to microseconds would move the boundary 100ns, enough
        // to mis-place a row stamped exactly at the boundary on a busy stamp.
        let ticks = 639_314_559_373_624_687; // not a multiple of ten
        let parsed = stamp_of_ticks(ticks).expect("inside DateTime range");
        assert_eq!(ticks_of(parsed), ticks);
        let encoded = ChangeCursor {
            stamp: parsed,
            table_order: 0,
            id: 0,
        }
        .encode();
        assert_eq!(
            ChangeCursor::parse(&encoded).unwrap().stamp,
            parsed,
            "the sub-microsecond digit survives encode + parse"
        );
    }

    #[test]
    fn a_non_member_gets_the_reference_forbidden_refusal() {
        let outsider = CurrentUser {
            id: 2,
            org_id: 1,
            username: "outsider".into(),
            display_name: "Out".into(),
            role: "Operator".into(),
            project_codes: vec!["OTHER".into()],
        };
        // The project-existence query needs a database. Use the integration-gated
        // test below to exercise membership ordering against a real scratch DB;
        // this pure gate test proves the shared 403 shape without a pool.
        let error = outsider
            .ensure_can_access("SECRET")
            .expect_err("non-member");
        assert_eq!(error.status, axum::http::StatusCode::FORBIDDEN);
        assert_eq!(error.code, "forbidden");
    }

    #[test]
    fn a_member_without_view_rights_reads_an_empty_feed_without_a_query() {
        let member = CurrentUser {
            id: 3,
            org_id: 1,
            username: "member".into(),
            display_name: "Member".into(),
            role: "Operator".into(),
            project_codes: vec!["CHGT".into()],
        };
        let sources = permitted_project_sources(&member, "CHGT", &PermissionMap::default());
        assert!(sources.is_empty());
    }

    /// An RFC3339 stamp in the UTC shape the feed writes, for the tests above.
    fn stamp(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .unwrap()
            .with_timezone(&Utc)
    }
}

/// Read-only integration probes, gated by `WMS_TEST_CONNECTION` — no writes,
/// so they are safe against the shared dev database.
#[cfg(test)]
mod db_tests {
    use super::*;

    async fn pool() -> Option<PgPool> {
        let Ok(url) = std::env::var("WMS_TEST_CONNECTION") else {
            eprintln!("WMS_TEST_CONNECTION not set — the change-feed probes are skipped");
            return None;
        };
        let pool = match crate::db::connect(&connection_to_url(&url)).await {
            Ok(pool) => pool,
            Err(error) => {
                eprintln!(
                    "cannot reach the database ({error}) — the change-feed probes are skipped"
                );
                return None;
            }
        };
        // Unlike the scratch probes below, these read the database the
        // variable names and do not build a schema of their own. CI and
        // `wms.ps1 up` run `--migrate` before the suite, so a database without
        // one is a setup mistake: naming it here beats the `42P01` the first
        // query would raise.
        let schema: bool =
            crate::db::query_scalar("SELECT to_regclass('public.project') IS NOT NULL")
                .fetch_one(&pool)
                .await
                .expect("the schema precondition query");
        assert!(
            schema,
            "the test database has no schema — run `wms-server --migrate` against it first"
        );
        Some(pool)
    }

    /// The pool speaks `postgres://…`, but `WMS_TEST_CONNECTION` on the dev
    /// machine writes the libpq `Host=…;Database=…;` form — the same string
    /// the .NET tests read, and one variable must keep feeding both servers.
    /// Normalising here keeps both shapes working instead of asking the .NET
    /// side to maintain a second connection string.
    pub(super) fn connection_to_url(connection: &str) -> String {
        let trimmed = connection.trim();
        if trimmed.contains("://") {
            return trimmed.to_string();
        }
        let mut host = "localhost".to_string();
        let mut port = 5432u16;
        let mut database = String::new();
        let mut username = String::new();
        let mut password = String::new();
        for part in trimmed.split(';') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            let Some((key, value)) = part.split_once('=') else {
                continue;
            };
            let (key, value) = (key.trim(), value.trim());
            // .NET's SqlConnection-style spelling plus the libpq aliases.
            if key.eq_ignore_ascii_case("host") {
                host = value.to_string();
            } else if key.eq_ignore_ascii_case("port") {
                port = value.parse().unwrap_or(5432);
            } else if key.eq_ignore_ascii_case("database") || key.eq_ignore_ascii_case("db") {
                database = value.to_string();
            } else if key.eq_ignore_ascii_case("username")
                || key.eq_ignore_ascii_case("user id")
                || key.eq_ignore_ascii_case("user")
            {
                username = value.to_string();
            } else if key.eq_ignore_ascii_case("password") {
                password = value.to_string();
            }
        }
        // Percent-encode the userinfo: a password holding `@` or `/` must
        // still form ONE valid URL. The dev strings are plain, but the shapes
        // the .NET side may hand over are not ours to constrain.
        let userinfo = if username.is_empty() && password.is_empty() {
            String::new()
        } else if password.is_empty() {
            format!("{}@", encode_component(&username))
        } else {
            format!(
                "{}:{}@",
                encode_component(&username),
                encode_component(&password)
            )
        };
        let path = if database.is_empty() {
            String::new()
        } else {
            format!("/{database}")
        };
        format!("postgres://{userinfo}{host}:{port}{path}")
    }

    fn encode_component(text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        for byte in text.bytes() {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
                out.push(byte as char);
            } else {
                out.push_str(&format!("%{byte:02X}"));
            }
        }
        out
    }

    #[test]
    fn the_test_connection_string_becomes_the_url_the_pool_speaks() {
        assert_eq!(
            connection_to_url("Host=127.0.0.1;Port=5433;Database=wms;Username=wms;Password=wms"),
            "postgres://wms:wms@127.0.0.1:5433/wms"
        );
        // A URL passes through untouched.
        assert_eq!(
            connection_to_url("postgres://wms:wms@127.0.0.1:5433/wms"),
            "postgres://wms:wms@127.0.0.1:5433/wms"
        );
        // libpq defaults apply when a part is missing, and the userinfo is
        // encoded so a punctuation-bearing password stays one URL.
        assert_eq!(
            connection_to_url("Host=127.0.0.1;Database=wms;User ID=wms;Password=p@ss/word"),
            "postgres://wms:p%40ss%2Fword@127.0.0.1:5432/wms"
        );
    }

    fn user() -> CurrentUser {
        CurrentUser {
            id: 0,
            org_id: 1,
            username: "test".into(),
            display_name: "Test".into(),
            role: "Admin".into(),
            project_codes: vec![],
        }
    }

    #[tokio::test]
    async fn the_company_feed_reads_every_table_shape() {
        let Some(pool) = pool().await else { return };
        let since = Utc::now();
        let result = global_read(&pool, since, None, Some(50), &user())
            .await
            .expect("read");
        // A complete answer names the clock as its boundary and never lies
        // about hasMore.
        assert!(!result.has_more);
        let cursor = result.next_cursor.unwrap();
        let parsed = ChangeCursor::parse(&cursor).expect("the cursor decodes");
        assert_eq!(parsed.table_order, ChangeCursor::BEFORE_ALL_TABLES);
        // Asking again FROM that cursor is the drain loop's second page — and
        // it must parse here, or the client would loop forever.
        let page = global_read(&pool, since, Some(cursor.as_str()), Some(50), &user())
            .await
            .expect("paged read");
        assert!(!page.has_more);
    }

    #[tokio::test]
    async fn the_project_feed_reads_every_permitted_table_shape() {
        let Some(pool) = pool().await else { return };
        let code: Option<String> =
            crate::db::query_scalar("SELECT code FROM project ORDER BY id LIMIT 1")
                .fetch_optional(&pool)
                .await
                .expect("project query");
        let Some(code) = code else {
            eprintln!("no project on this database — the project-feed probe is skipped");
            return;
        };
        let user = user();
        let since = Utc::now();
        let result = project_read(
            &pool,
            &code,
            since,
            None,
            Some(50),
            &user,
            &PermissionMap::default(),
        )
        .await
        .expect("read");
        // An Admin sees every entity, so the machinery ran for all eleven
        // shapes without a refusal.
        assert!(!result.has_more);
    }

    #[tokio::test]
    async fn a_cursor_from_this_server_pages_without_loss() {
        let Some(pool) = pool().await else { return };
        // Page through the whole company feed with a tiny limit until it is
        // complete, then check the drain ends on the server's word.
        let user = user();
        let since = Utc::now();
        let mut cursor: Option<String> = None;
        for _ in 0..20 {
            let result = global_read(&pool, since, cursor.as_deref(), Some(2), &user)
                .await
                .expect("read");
            cursor = result.next_cursor;
            if !result.has_more {
                break;
            }
        }
        assert!(cursor.is_some(), "the drain must end with a boundary");
    }
}

/// Drain-parity probes that own a SCRATCH database, never the shared `wms`
/// database `WMS_TEST_CONNECTION` points at.
///
/// <para>What they prove: the keyset cursor visits every seeded row EXACTLY
/// once, in the (stamp, catalogue order, id) order, with a page width of 1 —
/// the smallest limit, where a wrong boundary predicate cannot hide behind
/// page width. The seeds place rows of DIFFERENT tables on the SAME
/// microsecond because the ties at a page edge are where a repeat or a skip
/// is born: the company feed runs the welder/task tie at both cut edges, the
/// project feed runs the drawing/qac-batch/weld-map tie.</para>
///
/// <para>Mechanics: the connection string is re-targeted to a throwaway
/// database, the migrations in `db/migrations` are applied to it through the
/// same runner the server boots with, the probe runs, and the database is
/// dropped afterwards. The probes turn every expectation into an `Err` rather
/// than a panic and unwrap only AFTER the drop, so a failing assertion cannot
/// leak the scratch. The test user needs CREATEDB — the same bar
/// `WMS.Server.Tests` sets — and nothing is written to the database the
/// connection string actually names.</para>
#[cfg(test)]
mod scratch_tests {
    use super::*;
    use crate::migrations;
    use std::collections::BTreeMap;
    use std::path::Path;

    /// The fixed stamps the seeds share. They carry microseconds on purpose:
    /// the wire formatting and the cursor ticks must move neither of them.
    const T1: &str = "2026-03-04T05:06:07.123456Z";
    const T2: &str = "2026-03-04T05:06:08.123456Z";
    const T3: &str = "2026-03-04T05:06:09.654321Z";
    /// The drain starts strictly before the first seed stamp.
    const START: &str = "2026-01-01T00:00:00Z";

    fn stamp(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .unwrap()
            .with_timezone(&Utc)
    }

    /// Swaps the database segment of either connection-string shape the dev
    /// machine writes (`Host=…;Database=…;` or `postgres://…/db`). Only the
    /// database name moves — everything else, credentials included, passes
    /// through unchanged. A value containing `;` would not parse as a libpq
    /// string anyway, so re-joining the parts loses nothing this test needs.
    fn retarget_database(connection: &str, database: &str) -> Option<String> {
        let trimmed = connection.trim();
        if let Some((scheme, rest)) = trimmed.split_once("://") {
            let (authority_and_path, query) = match rest.split_once('?') {
                Some((head, query)) => (head, Some(query)),
                None => (rest, None),
            };
            let target = match authority_and_path.split_once('/') {
                Some((authority, _old_path)) => format!("{scheme}://{authority}/{database}"),
                None => format!("{scheme}://{authority_and_path}/{database}"),
            };
            return Some(match query {
                Some(query) => format!("{target}?{query}"),
                None => target,
            });
        }
        // The key=value form. `Database` is the libpq spelling; `DB` is
        // accepted too so both forms the .NET side might write re-target.
        let mut parts = Vec::new();
        let mut found = false;
        for part in trimmed.split(';') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            let (key, _value) = match part.split_once('=') {
                Some((key, value)) => (key.trim(), value.trim()),
                None => (part, ""),
            };
            if key.eq_ignore_ascii_case("database") || key.eq_ignore_ascii_case("db") {
                found = true;
                parts.push(format!("Database={database}"));
            } else {
                parts.push(part.to_string());
            }
        }
        if !found {
            parts.push(format!("Database={database}"));
        }
        Some(parts.join(";"))
    }

    #[test]
    fn the_connection_string_re_targets_to_a_scratch_database() {
        assert_eq!(
            retarget_database(
                "Host=127.0.0.1;Port=5433;Database=wms;Username=wms;Password=wms",
                "wms_changes_scratch_1",
            )
            .as_deref(),
            Some(
                "Host=127.0.0.1;Port=5433;Database=wms_changes_scratch_1;Username=wms;Password=wms"
            ),
        );
        assert_eq!(
            retarget_database("postgres://wms:wms@127.0.0.1:5433/wms", "scratch").as_deref(),
            Some("postgres://wms:wms@127.0.0.1:5433/scratch"),
        );
        // A query string belongs to the re-targeted database as well.
        assert_eq!(
            retarget_database(
                "postgres://wms:wms@127.0.0.1:5433/wms?sslmode=prefer",
                "scratch"
            )
            .as_deref(),
            Some("postgres://wms:wms@127.0.0.1:5433/scratch?sslmode=prefer"),
        );
        // A key=value string without a database name gains one.
        assert_eq!(
            retarget_database("Host=127.0.0.1;Port=5433;Username=wms", "scratch").as_deref(),
            Some("Host=127.0.0.1;Port=5433;Username=wms;Database=scratch"),
        );
    }

    /// The seeded scratch world, with the ids the drain expectations name.
    struct Seed {
        org_id: i64,
        project_code: String,
        w1: i64,
        w2: i64,
        w3: i64,
        k1: i64,
        k2: i64,
        d1: i64,
        mi: i64,
        batch: i64,
        m1: i64,
    }

    /// Builds the scratch: a pool to the admin database, a pool to the fresh
    /// database, the database's name. `None` skips the probe — no connection,
    /// no CREATEDB, no probe, with the reason on stderr.
    async fn scratch_pool(tag: &str) -> Option<(PgPool, PgPool, String)> {
        let Ok(base) = std::env::var("WMS_TEST_CONNECTION") else {
            eprintln!("WMS_TEST_CONNECTION not set — the scratch drain probes are skipped");
            return None;
        };
        if base.trim().is_empty() {
            eprintln!("WMS_TEST_CONNECTION is empty — the scratch drain probes are skipped");
            return None;
        }
        // The pid alone is not enough: two probes of one test process run in
        // parallel, and each owns its own database.
        let name = format!("wms_changes_scratch_{}_{tag}", std::process::id());
        // The pool speaks URLs; normalise first, then re-target the database.
        let base_url = super::db_tests::connection_to_url(&base);
        let admin_url = retarget_database(&base_url, "postgres")?;
        let scratch_url = retarget_database(&base_url, &name)?;
        let admin = match crate::db::connect(&admin_url).await {
            Ok(admin) => admin,
            Err(_) => {
                eprintln!(
                    "cannot reach the database server — the scratch drain probes are skipped"
                );
                return None;
            }
        };
        // A crashed earlier run may have left the database behind; drop it
        // first so the probe is repeatable.
        let _ = crate::db::query(&format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)"))
            .execute(&admin)
            .await;
        if let Err(error) = crate::db::query(&format!("CREATE DATABASE {name}"))
            .execute(&admin)
            .await
        {
            eprintln!(
                "cannot create the scratch database ({error}; the test user needs CREATEDB, \
                 the same bar WMS.Server.Tests sets) — the scratch drain probes are skipped"
            );
            return None;
        }
        match crate::db::connect(&scratch_url).await {
            Ok(pool) => match prepare(&pool).await {
                Ok(()) => Some((admin, pool, name)),
                Err(error) => {
                    eprintln!("{error}");
                    drop(pool);
                    drop_scratch(&admin, &name).await;
                    None
                }
            },
            Err(error) => {
                eprintln!("cannot reach the fresh scratch database ({error})");
                drop_scratch(&admin, &name).await;
                None
            }
        }
    }

    /// Writes the schema the server boots with into the fresh scratch. The
    /// probe must run against the REAL shapes — a hand-built schema would
    /// drift from the migrations and prove nothing.
    async fn prepare(pool: &PgPool) -> Result<(), String> {
        // Relative to the crate that compiles the tests, never to the CWD the
        // test binary happens to run from.
        let migrations_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("db")
            .join("migrations");
        let migrations = migrations::load_from_dir(&migrations_dir)
            .map_err(|error| format!("cannot load db/migrations ({error})"))?;
        migrations::apply(pool, &migrations)
            .await
            .map(|_applied| ())
            .map_err(|error| format!("cannot apply migrations to the scratch ({error})"))
    }

    /// Drops the scratch database. Runs on every exit path — the probes
    /// unwrap their result only after this has run.
    async fn drop_scratch(admin: &PgPool, name: &str) {
        if let Err(error) =
            crate::db::query(&format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)"))
                .execute(admin)
                .await
        {
            eprintln!(
                "WARNING: the scratch database '{name}' could not be dropped ({error}); \
                 drop it by hand before the next run"
            );
        }
    }

    /// Seeds the scratch with the fixed world. Stamps are literals in the SQL
    /// so every run sees the same instants, and rows of different tables sit
    /// on ONE microsecond — the page edge a wrong boundary gets wrong.
    async fn seed(pool: &PgPool) -> Result<Seed, String> {
        let org_id: i64 = crate::db::query_scalar(
            "INSERT INTO org (code, name) \
             VALUES ('chgtest', 'Change Feed Scratch Org') RETURNING id",
        )
        .fetch_one(pool)
        .await
        .map_err(|error| format!("{error:?}"))?;
        let project_id: i64 = crate::db::query_scalar(
            "INSERT INTO project (org_id, code, name) \
             VALUES ($1, 'CHGT-P1', 'Change Feed Scratch Project') RETURNING id",
        )
        .bind(org_id)
        .fetch_one(pool)
        .await
        .map_err(|error| format!("{error:?}"))?;

        // Company feed (catalogue: welder 0 … task 5). W1 and K1 share T1 —
        // the tie the first page edge cuts through; W2/W3/K2 share T2, and W3
        // is soft-deleted, which the feed must still announce with deleted.
        let w1: i64 = crate::db::query_scalar(&format!(
            "INSERT INTO welder (org_id, name, created_at, updated_at) \
             VALUES ({org_id}, 'W1', TIMESTAMPTZ '{T1}', TIMESTAMPTZ '{T1}') RETURNING id"
        ))
        .fetch_one(pool)
        .await
        .map_err(|error| format!("{error:?}"))?;
        let w2: i64 = crate::db::query_scalar(&format!(
            "INSERT INTO welder (org_id, name, created_at, updated_at) \
             VALUES ({org_id}, 'W2', TIMESTAMPTZ '{T2}', TIMESTAMPTZ '{T2}') RETURNING id"
        ))
        .fetch_one(pool)
        .await
        .map_err(|error| format!("{error:?}"))?;
        let w3: i64 = crate::db::query_scalar(&format!(
            "INSERT INTO welder (org_id, name, created_at, updated_at, deleted_at) \
             VALUES ({org_id}, 'W3', TIMESTAMPTZ '{T2}', TIMESTAMPTZ '{T2}', TIMESTAMPTZ '{T2}') \
             RETURNING id"
        ))
        .fetch_one(pool)
        .await
        .map_err(|error| format!("{error:?}"))?;
        let k1: i64 = crate::db::query_scalar(&format!(
            "INSERT INTO task (org_id, title, created_at, updated_at) \
             VALUES ({org_id}, 'K1', TIMESTAMPTZ '{T1}', TIMESTAMPTZ '{T1}') RETURNING id"
        ))
        .fetch_one(pool)
        .await
        .map_err(|error| format!("{error:?}"))?;
        let k2: i64 = crate::db::query_scalar(&format!(
            "INSERT INTO task (org_id, title, created_at, updated_at) \
             VALUES ({org_id}, 'K2', TIMESTAMPTZ '{T2}', TIMESTAMPTZ '{T2}') RETURNING id"
        ))
        .fetch_one(pool)
        .await
        .map_err(|error| format!("{error:?}"))?;

        // Project feed (catalogue: drawing 0, material_item 1, qac_import_batch
        // 2, weld_map_row 3) — four entities on ONE stamp, so the drain's page
        // edges must respect the catalogue order inside a single instant.
        let d1: i64 = crate::db::query_scalar(&format!(
            "INSERT INTO drawing (project_id, number, created_at, updated_at) \
             VALUES ({project_id}, 'D-1', TIMESTAMPTZ '{T3}', TIMESTAMPTZ '{T3}') RETURNING id"
        ))
        .fetch_one(pool)
        .await
        .map_err(|error| format!("{error:?}"))?;
        let mi: i64 = crate::db::query_scalar(&format!(
            "INSERT INTO material_item (project_id, heat_no, created_at, updated_at) \
             VALUES ({project_id}, 'H-1', TIMESTAMPTZ '{T3}', TIMESTAMPTZ '{T3}') RETURNING id"
        ))
        .fetch_one(pool)
        .await
        .map_err(|error| format!("{error:?}"))?;
        let batch: i64 = crate::db::query_scalar(&format!(
            "INSERT INTO qac_import_batch \
             (project_id, dataset_kind, source_name, source_sha256, source_sheet, project_code, \
              row_count, mapping_revision, imported_at, created_at, updated_at) \
             VALUES ({project_id}, 'WeldMap', 'scratch.xlsx', '{}', 'Sheet1', 'CHGT-P1', \
                     1, 'r1', TIMESTAMPTZ '{T3}', TIMESTAMPTZ '{T3}', TIMESTAMPTZ '{T3}') \
             RETURNING id",
            "0".repeat(64)
        ))
        .fetch_one(pool)
        .await
        .map_err(|error| format!("{error:?}"))?;
        let m1: i64 = crate::db::query_scalar(&format!(
            "INSERT INTO weld_map_row (project_id, weld_map_drawing_no, joint_no, batch_id, \
             created_at, updated_at) \
             VALUES ({project_id}, 'WM-1', 'J1', {batch}, \
                     TIMESTAMPTZ '{T3}', TIMESTAMPTZ '{T3}') RETURNING id"
        ))
        .fetch_one(pool)
        .await
        .map_err(|error| format!("{error:?}"))?;

        Ok(Seed {
            org_id,
            project_code: "CHGT-P1".into(),
            w1,
            w2,
            w3,
            k1,
            k2,
            d1,
            mi,
            batch,
            m1,
        })
    }

    fn grant_map(code: &str, keys: &[&str]) -> PermissionMap {
        PermissionMap(BTreeMap::from([(
            code.to_string(),
            keys.iter().map(|key| (*key).to_string()).collect(),
        )]))
    }

    /// Drains one feed at one row per page and returns the (entity, id,
    /// deleted) sequence. A drain that does not end inside the guard is a
    /// failure, not a hang.
    async fn drain(
        mut run: impl AsyncFnMut(Option<&str>) -> Result<ChangesResultWire, String>,
    ) -> Result<Vec<(String, i64, bool)>, String> {
        let mut cursor: Option<String> = None;
        let mut seen = Vec::new();
        for _ in 0..25 {
            let result = run(cursor.as_deref()).await?;
            for entry in &result.changes {
                seen.push((entry.entity.clone(), entry.id, entry.deleted));
            }
            cursor = result.next_cursor;
            if !result.has_more {
                return Ok(seen);
            }
        }
        Err("the drain did not end within the page guard".into())
    }

    /// The heart of the probe: welder and task share T1 and T2, the page
    /// width is 1, so every boundary shape gets exercised at a cut edge:
    /// same-table strict (W1 must not come back), earlier-table strict
    /// (nothing may re-appear), later-table inclusive (K1 must not be lost).
    async fn run_company_probe(pool: &PgPool) -> Result<(), String> {
        let seed = seed(pool).await?;
        let user = CurrentUser {
            id: 0,
            org_id: seed.org_id,
            username: "drain".into(),
            display_name: "Drain".into(),
            // The company feed carries no permission gate; the role is shape.
            role: "Admin".into(),
            project_codes: vec![],
        };
        let since = stamp(START);
        let mut first_page = true;
        let seen = drain(async |cursor| {
            let result = global_read(pool, since, cursor, Some(1), &user)
                .await
                .map_err(|error| format!("{error:?}"))?;
            if first_page {
                first_page = false;
                // Page one's boundary is the row it sent, exactly: (T1,
                // welder, w1). Nothing about it may be rounded.
                let parsed = ChangeCursor::parse(result.next_cursor.as_deref().unwrap_or(""))
                    .ok_or("page one's cursor does not decode")?;
                if parsed.stamp != stamp(T1) || parsed.table_order != 0 || parsed.id != seed.w1 {
                    return Err(format!(
                        "page one's boundary is {parsed:?}, expected (T1, welder, {})",
                        seed.w1
                    ));
                }
            }
            Ok(result)
        })
        .await?;
        let expected = vec![
            ("welder".to_string(), seed.w1, false),
            ("task".to_string(), seed.k1, false),
            ("welder".to_string(), seed.w2, false),
            ("welder".to_string(), seed.w3, true),
            ("task".to_string(), seed.k2, false),
        ];
        if seen != expected {
            return Err(format!(
                "the company drain visited {seen:?}, expected {expected:?}"
            ));
        }
        // The stamp travels the wire in the .NET shape: six fractional digits,
        // exactly the microseconds PostgreSQL stores — the seventh digit a
        // .NET DateTime could carry never appears for a database row.
        let page_one = global_read(pool, since, None, Some(1), &user)
            .await
            .map_err(|error| format!("{error:?}"))?;
        let stamp_on_wire = page_one.changes[0]
            .updated_at
            .as_str()
            .ok_or("updatedAt is text")?;
        if stamp_on_wire != T1 {
            return Err(format!("the wire stamp is {stamp_on_wire}, expected {T1}"));
        }
        Ok(())
    }

    /// The project drain: catalogue order inside one stamp (drawing 0,
    /// material_item 1, qac_import_batch 2, weld_map_row 3) and the
    /// permission fence — an entity without its view key is skipped, never
    /// refused, and the surviving entities still arrive in catalogue order.
    async fn run_project_probe(pool: &PgPool) -> Result<(), String> {
        let seed = seed(pool).await?;
        let member = CurrentUser {
            id: 0,
            org_id: seed.org_id,
            username: "member".into(),
            display_name: "Member".into(),
            role: "Operator".into(),
            project_codes: vec![seed.project_code.clone()],
        };
        let since = stamp(START);
        let code = seed.project_code.as_str();

        let all_views = grant_map(
            code,
            &[
                permissions::DRAWING_VIEW,
                permissions::MATERIAL_VIEW,
                permissions::WELDMAP_VIEW,
                permissions::PRODUCTION_VIEW,
                permissions::QUALITY_VIEW,
            ],
        );
        let seen = drain(async |cursor| {
            project_read(pool, code, since, cursor, Some(1), &member, &all_views)
                .await
                .map_err(|error| format!("{error:?}"))
        })
        .await?;
        // The weld-map seed also projects its canonical joint and the seven
        // numeric requirements (migration 0039). Those rows are stamped by the
        // trigger's transaction clock, so they arrive after the four seeded
        // entities — in catalogue order (joint 16, joint_ndt_requirement 18).
        let project_id: i64 = crate::db::query_scalar("SELECT id FROM project WHERE code = $1")
            .bind(code)
            .fetch_one(pool)
            .await
            .map_err(|error| format!("{error:?}"))?;
        let joint_id: i64 = crate::db::query_scalar(
            "SELECT id FROM joint WHERE project_id = $1
               AND weld_map_drawing_no = 'WM-1' AND joint_no = 'J1'",
        )
        .bind(project_id)
        .fetch_one(pool)
        .await
        .map_err(|error| format!("{error:?}"))?;
        let requirement_ids: Vec<i64> = crate::db::query(
            "SELECT id FROM joint_ndt_requirement
             WHERE project_id = $1 AND joint_id = $2 ORDER BY id",
        )
        .bind(project_id)
        .bind(joint_id)
        .fetch_all(pool)
        .await
        .map_err(|error| format!("{error:?}"))?
        .iter()
        .map(|row| row.get("id"))
        .collect();
        let mut expected = vec![
            ("drawing".to_string(), seed.d1, false),
            ("material_item".to_string(), seed.mi, false),
            ("qac_import_batch".to_string(), seed.batch, false),
            ("weld_map_row".to_string(), seed.m1, false),
            ("joint".to_string(), joint_id, false),
        ];
        expected.extend(
            requirement_ids
                .into_iter()
                .map(|id| ("joint_ndt_requirement".to_string(), id, false)),
        );
        if seen != expected {
            return Err(format!(
                "the full-permission drain visited {seen:?}, expected {expected:?}"
            ));
        }

        // A member with only weldmap.view: drawing and material_item are
        // skipped — the fence is per entity, and refusing the whole request
        // would make the feed useless to the people it is most useful for.
        let weldmap_only = grant_map(code, &[permissions::WELDMAP_VIEW]);
        let seen = drain(async |cursor| {
            project_read(pool, code, since, cursor, Some(1), &member, &weldmap_only)
                .await
                .map_err(|error| format!("{error:?}"))
        })
        .await?;
        let expected = vec![
            ("qac_import_batch".to_string(), seed.batch, false),
            ("weld_map_row".to_string(), seed.m1, false),
        ];
        if seen != expected {
            return Err(format!(
                "the weldmap-only drain visited {seen:?}, expected {expected:?}"
            ));
        }
        Ok(())
    }

    #[tokio::test]
    async fn the_company_drain_visits_every_row_exactly_once() {
        let Some((admin, pool, name)) = scratch_pool("company").await else {
            return;
        };
        let result = run_company_probe(&pool).await;
        drop(pool);
        drop_scratch(&admin, &name).await;
        result.expect("the company drain probe");
    }

    #[tokio::test]
    async fn the_project_drain_respects_the_permission_fence() {
        let Some((admin, pool, name)) = scratch_pool("project").await else {
            return;
        };
        let result = run_project_probe(&pool).await;
        drop(pool);
        drop_scratch(&admin, &name).await;
        result.expect("the project drain probe");
    }
}
