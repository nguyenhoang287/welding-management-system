use super::*;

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
pub(super) struct Source {
    pub(super) entity: &'static str,
    pub(super) table: &'static str,
    pub(super) order: i32,
    pub(super) append_only: bool,
}

/// The company-wide entities, in the exact order `ChangesService.CompanyTables`
/// names them. The position is the cursor's table order, so it must never be
/// re-sorted.
pub(super) const COMPANY_TABLES: [(&str, &str); 7] = [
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
pub(super) const PROJECT_TABLES: [(&str, &str, &str, bool); 19] = [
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
pub(super) const LINKED_TABLES: [&str; 7] = [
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
pub(super) fn read_sql(source: &Source, project_code: Option<&str>, boundary: Boundary) -> String {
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

/// One table's rows since a moment, strictly after a keyset boundary.
pub(super) async fn read_table(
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
pub(super) async fn read(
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

pub(super) fn permitted_project_sources(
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
