use wms_contract::PagedResult;
use wms_contract::registers::{CertificateDto, DrawingDto, MaterialDto, WelderDto};

use crate::grid::{CellRef, SheetRow};

use super::io::*;
use super::model::*;
use super::*;

/// The key the screen writes a read under must be the prefix the outbox drops
/// after a write, or the register serves the pre-edit rows forever. The shared
/// `cache_keys::key_for` and `invalidate_for` are the two halves of that rule.
#[test]
fn a_cached_register_key_sits_under_the_prefix_a_write_drops() {
    for kind in [
        RegisterKind::Materials,
        RegisterKind::Drawings,
        RegisterKind::Welders,
        RegisterKind::Certificates,
    ] {
        let (path, query) = list_request(kind, "P-1", 1);
        let key = wms_sync::cache_keys::key_for(&path, Some(&query));

        // Read is stored under the path+query the request actually uses.
        assert!(
            key.starts_with(&path),
            "{kind:?}: {key} does not start with {path}"
        );

        // A write to the same collection must drop it.
        let prefixes = wms_sync::cache_keys::invalidate_for("POST", &path, Some("P-1"));
        assert!(
            prefixes.iter().any(|prefix| key.starts_with(prefix)),
            "{kind:?}: no invalidation prefix covers {key}; got {prefixes:?}"
        );
    }
}

/// The old key was `register:{label}:{code}` — nothing in `invalidate_for`
/// could ever produce that prefix, which is why a queued edit left the screen
/// reading yesterday's rows.
#[test]
fn the_key_is_not_the_old_hand_written_register_shape() {
    let (path, query) = list_request(RegisterKind::Materials, "P-1", 2);
    let key = wms_sync::cache_keys::key_for(&path, Some(&query));
    assert!(!key.starts_with("register:"));
    assert_eq!(key, "/api/v1/projects/P-1/materials?page=2&pageSize=200");
}

#[test]
fn materials_and_drawings_name_the_project_while_the_company_registers_do_not() {
    assert_eq!(
        list_request(RegisterKind::Materials, "W2M", 1).0,
        "/api/v1/projects/W2M/materials"
    );
    assert_eq!(
        list_request(RegisterKind::Drawings, "W2M", 1).0,
        "/api/v1/projects/W2M/drawings"
    );
    assert_eq!(
        list_request(RegisterKind::Welders, "W2M", 1).0,
        "/api/v1/welders"
    );
    assert_eq!(
        list_request(RegisterKind::Certificates, "W2M", 1).0,
        "/api/v1/certificates"
    );
}

/// `page` is part of the key: page 1 must not be served for page 2.
#[test]
fn each_page_gets_its_own_cache_key() {
    let first = list_request(RegisterKind::Welders, "P", 1);
    let second = list_request(RegisterKind::Welders, "P", 2);
    assert_ne!(
        wms_sync::cache_keys::key_for(&first.0, Some(&first.1)),
        wms_sync::cache_keys::key_for(&second.0, Some(&second.1))
    );
}

/// The roster has an export but no import, and that export route declares no
/// `template` parameter — appending one would be an unfamiliar query string
/// the handler never asked for. The three project registers DO take
/// `template=false`, and must say so explicitly so a template does not
/// download in place of the data.
#[test]
fn each_register_exports_at_its_own_address() {
    assert_eq!(
        export_path(RegisterKind::Materials, "P-1"),
        "/api/v1/projects/P-1/materials:export?template=false"
    );
    assert_eq!(
        export_path(RegisterKind::Drawings, "P-1"),
        "/api/v1/projects/P-1/drawings:export?template=false"
    );
    assert_eq!(
        export_path(RegisterKind::Certificates, "P-1"),
        "/api/v1/certificates:export?template=false"
    );

    let roster = export_path(RegisterKind::Welders, "P-1");
    assert_eq!(roster, "/api/v1/welders:export");
    assert!(
        !roster.contains('?'),
        "the roster export declares no query parameters"
    );
}

/// Welders and certificates export company-wide, so the project code must not
/// leak into the path: a project-scoped address there would be a 404.
#[test]
fn a_company_wide_export_does_not_name_a_project() {
    for kind in [RegisterKind::Welders, RegisterKind::Certificates] {
        assert!(!export_path(kind, "P-1").contains("P-1"), "{kind:?}");
    }
}

#[test]
fn a_project_code_is_url_encoded_in_both_paths() {
    assert!(
        list_request(RegisterKind::Materials, "A B/C", 1)
            .0
            .contains("A%20B%2FC")
    );
    assert!(export_path(RegisterKind::Drawings, "A B/C").contains("A%20B%2FC"));
}

#[test]
fn pages_needed_is_a_ceiling_division() {
    assert_eq!(page_count(0, 200), 1);
    assert_eq!(page_count(1, 200), 1);
    assert_eq!(page_count(200, 200), 1);
    assert_eq!(page_count(201, 200), 2);
    assert_eq!(page_count(4000, 200), 20);
    // pageSize=0 means "everything" on the export path; it must not divide by
    // zero if it ever reaches this screen.
    assert_eq!(page_count(10, 0), 1);
}

/// The PageHead must never present one page as the whole register.
#[test]
fn the_summary_says_how_many_rows_are_hidden() {
    let page = RegisterPage::Welders(PagedResult::new(Vec::new(), 4000, 1, 200));
    let summary = rows_summary(&page);
    assert!(summary.contains("of 4000"), "{summary}");
    assert!(summary.contains("page 1 of 20"), "{summary}");
}

#[test]
fn a_complete_register_just_states_its_row_count() {
    let page = RegisterPage::Certificates(PagedResult::new(Vec::new(), 0, 1, 200));
    assert_eq!(rows_summary(&page), "0 rows");
}

/// The cache body is the server's `PagedResult`, so an offline read keeps the
/// total — the offline screen can still say "200 of 4,000", not "4,000 rows".
#[test]
fn the_cached_body_round_trips_the_page_total() {
    let page = RegisterPage::Welders(PagedResult::new(Vec::new(), 4000, 3, 200));
    let bytes = page.to_cached_bytes().expect("serializes");
    // The wire shape is the server's own: snake_case Rust fields would mean the
    // cache and the response could never be read by the same code.
    let raw: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(raw["total"], 4000);
    assert_eq!(raw["page"], 3);
    assert_eq!(raw["pageSize"], 200);

    let restored =
        RegisterPage::from_cached_bytes(RegisterKind::Welders, &bytes).expect("deserializes");
    assert_eq!(restored.total(), 4000);
    assert_eq!(restored.page_no(), 3);
    assert_eq!(restored.page_size(), 200);
}

/// A body cached for another register must not be rendered under these
/// columns; the typed enum makes that a parse failure rather than a misread.
#[test]
fn a_welder_body_does_not_parse_as_a_certificate_page() {
    // A welder row is missing the certificate fields, so the certificate
    // variant cannot claim it — the parse fails and the screen shows nothing
    // rather than a certificate table full of blanks.
    let body = serde_json::json!({
        "items": [{
            "id": 1, "name": "A", "status": "Active", "version": 1,
            "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-01T00:00:00Z"
        }],
        "total": 1, "page": 1, "pageSize": 200,
        "pageCount": 1, "hasMore": false, "isEmpty": false
    });
    let bytes = serde_json::to_vec(&body).unwrap();
    assert!(RegisterPage::from_cached_bytes(RegisterKind::Welders, &bytes).is_some());
    assert!(RegisterPage::from_cached_bytes(RegisterKind::Certificates, &bytes).is_none());
}

// ---------------------------------------------------- register sheet tests

fn material_dto() -> MaterialDto {
    MaterialDto {
        id: 7,
        heat_no: "H-1".into(),
        mtc_no: Some("MTC-9".into()),
        description: None,
        grade: Some("S355".into()),
        spec: None,
        size: Some("DN100".into()),
        // The field's type decides the decimal type: no decimal crate in
        // this test's imports.
        qty: Some("12.5".parse().expect("a decimal")),
        unit: None,
        received_date: None,
        location: None,
        extra: None,
        version: 3,
    }
}

fn drawing_dto() -> DrawingDto {
    DrawingDto {
        id: 11,
        number: "D-100".into(),
        revision: "B".into(),
        title: Some("Header".into()),
        discipline: None,
        status: "Issued".into(),
        issue_date: None,
        received_date: None,
        supersedes_id: None,
        file_rel: None,
        file_blob_sha256: None,
        file_bytes: None,
        notes: None,
        extra: None,
        version: 2,
    }
}

fn welder_dto() -> WelderDto {
    let now = chrono::Utc::now();
    WelderDto {
        id: 21,
        name: "Nguyen Van A".into(),
        dob: None,
        id_number: None,
        phone: Some("0909 111".into()),
        photo_rel: None,
        notes: None,
        status: "Active".into(),
        created_at: now,
        created_by: None,
        updated_at: now,
        updated_by: None,
        version: 1,
    }
}

fn certificate_dto() -> CertificateDto {
    let now = chrono::Utc::now();
    let date = |y, m, d| chrono::NaiveDate::from_ymd_opt(y, m, d).expect("a real date");
    CertificateDto {
        id: 31,
        welder_id: 21,
        discipline: "SMAW".into(),
        process: "SMAW".into(),
        position: "6G".into(),
        code: "CERT-1".into(),
        base_metal: None,
        od_range: None,
        thickness_range: None,
        backing: None,
        consumable_range: None,
        date_of_test: date(2026, 1, 2),
        valid_until: date(2027, 1, 2),
        expiry_date: Some(date(2027, 1, 2)),
        issuer_cert_no: Some("ISS-5".into()),
        wqt_ref: None,
        issued_in_project: None,
        origin: "External".into(),
        qualified_position: None,
        note: None,
        superseded_by: None,
        status: "Valid".into(),
        created_at: now,
        created_by: None,
        updated_at: now,
        updated_by: None,
        version: 4,
    }
}

fn material_page() -> RegisterPage {
    RegisterPage::Materials(PagedResult::new(vec![material_dto()], 1, 1, 200))
}

fn drawing_page() -> RegisterPage {
    RegisterPage::Drawings(PagedResult::new(vec![drawing_dto()], 1, 1, 200))
}

fn welder_page() -> RegisterPage {
    RegisterPage::Welders(PagedResult::new(vec![welder_dto()], 1, 1, 200))
}

fn certificate_page() -> RegisterPage {
    RegisterPage::Certificates(PagedResult::new(vec![certificate_dto()], 1, 1, 200))
}

fn sample_pages() -> Vec<RegisterPage> {
    vec![
        material_page(),
        drawing_page(),
        welder_page(),
        certificate_page(),
    ]
}

/// A column the projection forgets would render as a permanently blank
/// cell, which reads as "the server has no value" instead of "the screen
/// never asked for it".
#[test]
fn every_catalogue_key_is_projected_for_every_kind() {
    for page in sample_pages() {
        let rows = project(&page);
        assert_eq!(rows.len(), 1);
        let kind = rows[0].edit.kind;
        let mut seen = BTreeSet::new();
        for column in columns_for(kind) {
            assert!(
                seen.insert(column.key),
                "{kind:?}: duplicate column {}",
                column.key
            );
            assert!(
                !column.header.is_empty(),
                "{kind:?}: {} has no header",
                column.key
            );
            assert!(column.width > 0.0, "{kind:?}: {} has no width", column.key);
            assert!(
                rows[0].values.contains_key(column.key),
                "{kind:?}: column {} is missing from the projection",
                column.key
            );
        }
    }
}

/// The frozen pane is the row's identity. Everything pinned must also sit at
/// the front of the catalogue, or the left table would show a field the
/// reader does not recognise as a key.
#[test]
fn each_register_freezes_its_identity_columns() {
    let expected: [(RegisterKind, &[&str]); 4] = [
        (RegisterKind::Materials, &["heatNo"]),
        (RegisterKind::Drawings, &["number"]),
        (RegisterKind::Welders, &["name"]),
        (RegisterKind::Certificates, &["welderId", "issuerCertNo"]),
    ];
    for (kind, keys) in expected {
        let frozen: Vec<&str> = columns_for(kind)
            .iter()
            .map(|column| column.key)
            .filter(|key| is_frozen(kind, key))
            .collect();
        assert_eq!(frozen, keys, "{kind:?}");
        assert!(
            columns_for(kind)
                .iter()
                .take(keys.len())
                .all(|column| is_frozen(kind, column.key)),
            "{kind:?}: a frozen column is not first"
        );
    }
}

#[test]
fn a_material_row_keeps_the_cells_and_the_edit_seed() {
    let rows = project(&material_page());
    let row = &rows[0];
    assert_eq!(row.key(), "Materials:7");
    assert_eq!(row.text("heatNo"), "H-1");
    assert_eq!(row.text("mtcNo"), "MTC-9");
    assert_eq!(row.text("grade"), "S355");
    // A blank field is a dash, never an invisible nothing.
    assert_eq!(row.text("spec"), "—");
    assert_eq!(row.text("size"), "DN100");
    assert_eq!(row.text("qty"), "12.5");
    assert_eq!(row.text("location"), "—");
    assert_eq!(row.edit.id, 7);
    assert_eq!(row.edit.version, 3);
    assert_eq!(row.edit_values, ("H-1".to_string(), "MTC-9".to_string()));
}

#[test]
fn a_drawing_row_keeps_the_cells_and_the_edit_seed() {
    let rows = project(&drawing_page());
    let row = &rows[0];
    assert_eq!(row.key(), "Drawings:11");
    assert_eq!(row.text("number"), "D-100");
    assert_eq!(row.text("revision"), "B");
    assert_eq!(row.text("title"), "Header");
    assert_eq!(row.text("discipline"), "—");
    assert_eq!(row.text("status"), "Issued");
    assert_eq!(row.edit.id, 11);
    assert_eq!(row.edit.version, 2);
    assert_eq!(row.edit_values, ("Header".to_string(), "B".to_string()));
}

#[test]
fn a_welder_row_keeps_the_cells_and_the_edit_seed() {
    let rows = project(&welder_page());
    let row = &rows[0];
    assert_eq!(row.key(), "Welders:21");
    assert_eq!(row.text("name"), "Nguyen Van A");
    assert_eq!(row.text("status"), "Active");
    assert_eq!(row.text("phone"), "0909 111");
    assert_eq!(row.edit.id, 21);
    assert_eq!(row.edit.version, 1);
    assert_eq!(
        row.edit_values,
        ("Nguyen Van A".to_string(), "0909 111".to_string())
    );
}

#[test]
fn a_certificate_row_keeps_the_cells_and_the_edit_seed() {
    let rows = project(&certificate_page());
    let row = &rows[0];
    assert_eq!(row.key(), "Certificates:31");
    assert_eq!(row.text("welderId"), "21");
    assert_eq!(row.text("issuerCertNo"), "ISS-5");
    assert_eq!(row.text("discipline"), "SMAW");
    assert_eq!(row.text("process"), "SMAW");
    assert_eq!(row.text("position"), "6G");
    assert_eq!(row.text("expiryDate"), "2027-01-02");
    assert_eq!(row.text("status"), "Valid");
    assert_eq!(row.edit.id, 31);
    assert_eq!(row.edit.version, 4);
    assert_eq!(row.edit_values, ("CERT-1".to_string(), "ISS-5".to_string()));
}

/// The sheet engine is generic over the row type: moving, selecting and
/// copying must read THIS row's text through `SheetRow`, not Data Control's
/// value map.
#[test]
fn the_shared_selection_rules_walk_the_register_sheet() {
    let mut second = material_dto();
    second.id = 8;
    second.heat_no = "H-2".into();
    let rows = project(&RegisterPage::Materials(PagedResult::new(
        vec![material_dto(), second],
        2,
        1,
        200,
    )));
    let columns = columns_for(RegisterKind::Materials).to_vec();

    let start = grid::active_at(&rows, &columns, 0, 0, false).expect("first cell");
    assert_eq!(start.row, "Materials:7");
    assert_eq!(start.key, "heatNo");
    let down = grid::move_selection(&rows, &columns, &start, 1, 0).expect("second row");
    assert_eq!(down.row, "Materials:8");
    let right = grid::move_selection(&rows, &columns, &down, 0, 1).expect("next column");
    assert_eq!(right.key, "mtcNo");

    let bounds = grid::selection_bounds(
        &CellRef {
            row: start.row.clone(),
            key: start.key.clone(),
        },
        &down,
        &rows,
        &columns,
    )
    .expect("a one-column, two-row range");
    assert_eq!(grid::selection_tsv(&rows, &columns, bounds), "H-1\nH-2\n");
}
