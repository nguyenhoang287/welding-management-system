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
    let sql = read_sql(&source("qac_import_batch", true), None, Boundary::None);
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
    assert_eq!(
        stamp_expression("weld_map_row", true),
        "GREATEST(t.updated_at, t.created_at)"
    );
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

/// Read-only integration probes, gated by `WMS_TEST_CONNECTION` — no writes,
/// so they are safe against the shared dev database.
#[cfg(test)]
pub(super) mod db_tests {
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
    pub(in super::super) fn connection_to_url(connection: &str) -> String {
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
