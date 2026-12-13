//! XLSX exports for the four registers.
//!
//! <para>Each export writes exactly the columns its import parser reads. That
//! single list is what makes export → edit → import a no-op on unchanged rows.
//! A template carries one example row; a real export carries every live row in
//! the project (or company, for welders/certificates).</para>

use crate::db::{PgPool, Row};
use crate::error::{ApiError, ApiResult};
use axum::response::IntoResponse;
use chrono::{DateTime, NaiveDate, Utc};
use wms_core::imports::{Grid, GridRow};

fn cell(value: Option<String>) -> Option<String> {
    value.filter(|text| !text.is_empty())
}

fn text(row: &crate::db::PgRow, column: &str) -> Option<String> {
    cell(row.get::<Option<String>, _>(column))
}

fn grid(sheet: &str, rows: Vec<Vec<Option<String>>>) -> Grid {
    Grid {
        sheet_name: sheet.to_string(),
        rows: rows
            .into_iter()
            .enumerate()
            .map(|(index, cells)| GridRow {
                source_row: index + 1,
                cells,
            })
            .collect(),
    }
}

fn headers(names: &[&str]) -> Vec<Option<String>> {
    names.iter().map(|name| Some((*name).to_string())).collect()
}

async fn bytes(sheet: &str, data: Vec<Vec<Option<String>>>) -> ApiResult<Vec<u8>> {
    let sheet = sheet.to_string();
    tokio::task::spawn_blocking(move || {
        wms_file::write_grid(&sheet, &grid(&sheet, data))
            .map_err(|error| ApiError::new_internal(error.to_string()))
    })
    .await
    .map_err(|error| ApiError::new_internal(format!("report rendering failed: {error}")))?
}

async fn styled_bytes(
    sheet: &str,
    data: Vec<Vec<Option<String>>>,
    typed: &[(usize, wms_file::CellKind)],
) -> ApiResult<Vec<u8>> {
    let sheet = sheet.to_string();
    let style = wms_file::GridStyle {
        typed: typed.iter().cloned().collect(),
        freeze_header: true,
        autofit: Some((10.0, 40.0)),
    };
    tokio::task::spawn_blocking(move || {
        wms_file::write_grid_styled(&sheet, &grid(&sheet, data), &style)
            .map_err(|error| ApiError::new_internal(error.to_string()))
    })
    .await
    .map_err(|error| ApiError::new_internal(format!("report rendering failed: {error}")))?
}

pub async fn export_materials(
    pool: &PgPool,
    project_id: i64,
    template: bool,
) -> ApiResult<Vec<u8>> {
    let columns = wms_core::imports::MATERIAL_COLUMNS;
    let mut data = vec![headers(
        &columns
            .iter()
            .map(|(_, header)| *header)
            .collect::<Vec<_>>(),
    )];
    if template {
        data.push(vec![
            cell(Some("H-2026-001".into())),
            cell(Some("MTC-001".into())),
            cell(Some("Plate 12mm".into())),
            cell(Some("S355J2".into())),
            cell(Some("EN 10025-2".into())),
            cell(Some("12x2000x6000".into())),
            cell(Some("24.5".into())),
            cell(Some("m".into())),
            cell(Some("2026-01-15".into())),
            cell(Some("Yard A".into())),
        ]);
        return styled_bytes(
            "Materials",
            data,
            &[
                (6, wms_file::CellKind::Decimal),
                (8, wms_file::CellKind::Date),
            ],
        )
        .await;
    }
    let rows = crate::db::query(
        "SELECT heat_no, mtc_no, description, grade, spec, size, qty::text AS qty, unit,
                    received_date::text AS received_date, location
             FROM material_item
             WHERE project_id = $1 AND deleted_at IS NULL
             ORDER BY heat_no",
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    for row in rows {
        data.push(vec![
            text(&row, "heat_no"),
            text(&row, "mtc_no"),
            text(&row, "description"),
            text(&row, "grade"),
            text(&row, "spec"),
            text(&row, "size"),
            text(&row, "qty"),
            text(&row, "unit"),
            text(&row, "received_date"),
            text(&row, "location"),
        ]);
    }
    bytes("Materials", data).await
}

pub async fn export_drawings(
    pool: &PgPool,
    project: &crate::materials::ProjectRef,
    template: bool,
) -> ApiResult<Vec<u8>> {
    let columns = wms_core::imports::DRAWING_COLUMNS;
    let mut data = vec![headers(
        &columns
            .iter()
            .map(|(_, header)| *header)
            .collect::<Vec<_>>(),
    )];
    if template {
        data.push(vec![
            cell(Some("D-101".into())),
            cell(Some("0".into())),
            cell(Some("Piping general arrangement".into())),
            cell(Some("Piping".into())),
            cell(Some("Current".into())),
            cell(Some("2026-01-15".into())),
            cell(Some("2026-01-20".into())),
            cell(Some("Issued for construction".into())),
        ]);
        // The project's custom Drawing fields are part of the import shape:
        // .NET appends their labels to the template header and fills the
        // example row with a text marker so the column is visible in Excel.
        let custom = crate::materials::field_set_for(project, "Drawing")?;
        for field in &custom.custom_fields {
            data[0].push(cell(Some(field.label.clone())));
        }
        if let Some(example) = data.get_mut(1) {
            for _ in &custom.custom_fields {
                example.push(cell(Some("text".into())));
            }
        }
        return styled_bytes(
            "Drawings",
            data,
            &[(5, wms_file::CellKind::Date), (6, wms_file::CellKind::Date)],
        )
        .await;
    }
    let rows = crate::db::query(
        "SELECT number, revision, title, discipline, status,
                issue_date::text AS issue_date, received_date::text AS received_date, notes
         FROM drawing
         WHERE project_id = $1 AND deleted_at IS NULL
         ORDER BY number, revision",
    )
    .bind(project.id)
    .fetch_all(pool)
    .await?;
    for row in rows {
        data.push(vec![
            text(&row, "number"),
            text(&row, "revision"),
            text(&row, "title"),
            text(&row, "discipline"),
            text(&row, "status"),
            text(&row, "issue_date"),
            text(&row, "received_date"),
            text(&row, "notes"),
        ]);
    }
    bytes("Drawings", data).await
}

pub async fn export_certificates(pool: &PgPool, org_id: i64, template: bool) -> ApiResult<Vec<u8>> {
    let columns = wms_core::imports::certificate_parser::CERTIFICATE_COLUMNS;
    let mut data = vec![headers(
        &columns
            .iter()
            .map(|(_, header)| *header)
            .collect::<Vec<_>>(),
    )];
    if template {
        let example = vec![
            "Nguyen Van A",
            "3G-SMAW-01",
            "Structural",
            "SMAW",
            "3G",
            "New Qualified",
            "2026-01-15",
            "2026-07-14",
        ];
        data.push(
            example
                .into_iter()
                .map(|value| cell(Some(value.into())))
                .collect(),
        );
        return styled_bytes(
            "Certificates",
            data,
            &[(6, wms_file::CellKind::Date), (7, wms_file::CellKind::Date)],
        )
        .await;
    }
    let rows = crate::db::query(
        "SELECT w.name AS welder, c.code, c.discipline, c.process, c.\"position\", c.origin,
                c.date_of_test::text AS date_of_test, c.valid_until::text AS valid_until,
                c.expiry_date::text AS expiry_date, c.base_metal, c.od_range, c.thickness_range,
                c.backing, c.consumable_range, c.issuer_cert_no, c.wqt_ref,
                c.issued_in_project, c.qualified_position, c.note
         FROM certificate c JOIN welder w ON w.id = c.welder_id
         WHERE c.org_id = $1 AND c.deleted_at IS NULL
         ORDER BY w.name, c.code",
    )
    .bind(org_id)
    .fetch_all(pool)
    .await?;
    let fields = [
        "welder",
        "code",
        "discipline",
        "process",
        "position",
        "origin",
        "date_of_test",
        "valid_until",
        "expiry_date",
        "base_metal",
        "od_range",
        "thickness_range",
        "backing",
        "consumable_range",
        "issuer_cert_no",
        "wqt_ref",
        "issued_in_project",
        "qualified_position",
        "note",
    ];
    for row in rows {
        data.push(fields.iter().map(|field| text(&row, field)).collect());
    }
    bytes("Certificates", data).await
}

/// The welder roster as ExcelWriter.WriteRoster writes it.
///
/// <para>Not the legacy seven-column register: the API endpoint carries the
/// name, identity, contact, status, notes and the row's own audit stamp/version.
/// A date of birth that is unknown stays an EMPTY CELL, not a blank string, so a
/// spreadsheet sorts it as 'no value' instead of as a value.</para>
pub const ROSTER_HEADERS: [&str; 9] = [
    "Welder",
    "Identity number",
    "Date of birth",
    "Phone",
    "Status",
    "Notes",
    "Created",
    "Last changed",
    "Version",
];

/// One roster row in the exact column order of ROSTER_HEADERS. Kept pure so a
/// parity test can assert the wire shape without a database.
pub struct RosterRow<'a> {
    pub name: &'a str,
    pub id_number: Option<&'a str>,
    pub dob: Option<NaiveDate>,
    pub phone: Option<&'a str>,
    pub status: &'a str,
    pub notes: Option<&'a str>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub version: i32,
}

pub fn roster_cells(row: RosterRow<'_>) -> Vec<Option<String>> {
    let RosterRow {
        name,
        id_number,
        dob,
        phone,
        status,
        notes,
        created_at,
        updated_at,
        version,
    } = row;
    vec![
        Some(name.to_string()),
        cell(id_number.map(str::to_string)),
        dob.map(|day| day.format("%Y-%m-%d").to_string()),
        cell(phone.map(str::to_string)),
        Some(status.to_string()),
        cell(notes.map(str::to_string)),
        Some(created_at.to_rfc3339()),
        Some(updated_at.to_rfc3339()),
        Some(version.to_string()),
    ]
}

pub async fn export_welders(pool: &PgPool, org_id: i64) -> ApiResult<Vec<u8>> {
    let mut data = vec![headers(&ROSTER_HEADERS)];
    let rows = crate::db::query(
        "SELECT name, id_number, dob, phone, status, notes,
                created_at, updated_at, version
         FROM welder
         WHERE org_id = $1 AND deleted_at IS NULL
         ORDER BY name",
    )
    .bind(org_id)
    .fetch_all(pool)
    .await?;
    for row in rows {
        data.push(roster_cells(RosterRow {
            name: &row.get::<String, _>("name"),
            id_number: row.get("id_number"),
            dob: row.get("dob"),
            phone: row.get("phone"),
            status: &row.get::<String, _>("status"),
            notes: row.get("notes"),
            created_at: row.get("created_at"),
            updated_at: row.get("updated_at"),
            version: row.get("version"),
        }));
    }
    bytes("Welders", data).await
}

/// A `Content-Disposition` safe for any download name.
///
/// <para>The name carries a project code, and the code is user data: it may hold
/// `"`, `;`, CR or LF. Building the header with a raw `format!` let a crafted
/// code inject a second `filename*` parameter, and a CR/LF made `HeaderValue`
/// reject the whole response — every export of that project became a 500. The
/// ASCII fallback replaces anything not printable with `_`, and RFC 5987 carries
/// the real name for clients that understand it.</para>
pub fn content_disposition(file_name: &str) -> String {
    let ascii: String = file_name
        .chars()
        .map(|ch| {
            if ch.is_ascii_graphic() && ch != '"' && ch != '\\' {
                ch
            } else {
                '_'
            }
        })
        .collect();
    let encoded =
        percent_encoding::utf8_percent_encode(file_name, percent_encoding::NON_ALPHANUMERIC);
    format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''{encoded}")
}

/// Attach the workbook bytes with the download name the client must preserve.
pub fn file_response(
    content: Vec<u8>,
    file_name: &str,
    content_type: &'static str,
) -> axum::response::Response {
    use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
    let disposition = content_disposition(file_name);
    (
        axum::http::StatusCode::OK,
        [
            (CONTENT_TYPE, content_type),
            (CONTENT_DISPOSITION, disposition.as_str()),
        ],
        content,
    )
        .into_response()
}

/// The WPS workbook: one row per live revision, in the same column order the
/// parser reads. A template row shows the shape without inventing real data.
pub async fn export_wps(
    pool: &PgPool,
    project: &crate::materials::ProjectRef,
    template: bool,
) -> ApiResult<Vec<u8>> {
    let columns = wms_core::imports::WPS_COLUMNS;
    let mut data = vec![headers(
        &columns
            .iter()
            .map(|(_, header)| *header)
            .collect::<Vec<_>>(),
    )];
    if template {
        let mut example = vec![
            cell(Some("P-1-WPS-01".into())),
            cell(Some("A".into())),
            cell(Some("Root and fill pass".into())),
            cell(Some("GTAW/FCAW".into())),
            cell(Some("Structural".into())),
            cell(Some("SUPPLYBASE".into())),
            cell(Some("Draft".into())),
            cell(Some("First issue".into())),
            cell(Some("ASME IX".into())),
        ];
        example.resize(columns.len(), cell(None));
        if let Some(slot) = example.get_mut(22) {
            *slot = cell(Some("2026-01-15".into()));
        }
        data.push(example);
        return styled_bytes(
            "WPS",
            data,
            &[
                (22, wms_file::CellKind::Date),
                (23, wms_file::CellKind::Date),
                (24, wms_file::CellKind::Date),
            ],
        )
        .await;
    }
    let rows = crate::db::query(
        "SELECT d.wps_no, r.revision, r.title, r.process, r.discipline, d.subcontractor,
                r.status, r.notes AS remark, r.standard_code, r.position, r.joint_type,
                r.base_material, r.p_no, r.group_no, r.thickness_range, r.od_range,
                r.backing, r.consumable_range, r.preheat, r.interpass_temperature,
                r.pwht, r.shielding_gas,
                r.issued_date::text AS issued_date,
                r.approval_date::text AS approval_date,
                r.effective_date::text AS effective_date, r.issuer, r.approver
         FROM wps_revision r
         JOIN wps_document d ON d.id = r.wps_document_id
         WHERE r.project_id = $1 AND r.deleted_at IS NULL AND d.deleted_at IS NULL
         ORDER BY d.wps_no, r.revision, r.id",
    )
    .bind(project.id)
    .fetch_all(pool)
    .await?;
    for row in rows {
        data.push(vec![
            text(&row, "wps_no"),
            text(&row, "revision"),
            text(&row, "title"),
            text(&row, "process"),
            text(&row, "discipline"),
            text(&row, "subcontractor"),
            text(&row, "status"),
            text(&row, "remark"),
            text(&row, "standard_code"),
            text(&row, "position"),
            text(&row, "joint_type"),
            text(&row, "base_material"),
            text(&row, "p_no"),
            text(&row, "group_no"),
            text(&row, "thickness_range"),
            text(&row, "od_range"),
            text(&row, "backing"),
            text(&row, "consumable_range"),
            text(&row, "preheat"),
            text(&row, "interpass_temperature"),
            text(&row, "pwht"),
            text(&row, "shielding_gas"),
            text(&row, "issued_date"),
            text(&row, "approval_date"),
            text(&row, "effective_date"),
            text(&row, "issuer"),
            text(&row, "approver"),
        ]);
    }
    bytes("WPS", data).await
}

#[cfg(test)]
mod roster_tests {
    use super::*;

    fn stamp() -> DateTime<Utc> {
        DateTime::from_timestamp(1_700_000_000, 0).unwrap()
    }

    #[test]
    fn a_download_name_cannot_inject_a_header() {
        // A project code is user data. A quote used to start a second
        // `filename*` parameter and a CR/LF made HeaderValue reject the whole
        // response, 500ing every export of that project.
        let value = content_disposition("materials-A\"; filename*=evil\r\nB.xlsx");
        let (ascii, encoded) = value
            .split_once("\"; filename*=UTF-8''")
            .expect("one real filename* parameter");
        // The opening quote of the REAL parameter is expected; nothing inside
        // the fallback name may be a quote, CR or LF.
        let name = ascii
            .strip_prefix("attachment; filename=\"")
            .expect("one attachment filename parameter");
        assert!(!name.contains('"'), "{name}");
        assert!(!name.contains('\r') && !name.contains('\n'), "{name}");
        assert!(!encoded.is_empty());
        // The fallback keeps the readable shape and the encoded half keeps the
        // exact name for a client that understands RFC 5987.
        assert!(name.contains("materials-A"));
    }

    #[test]
    fn roster_headers_match_the_dotnet_writer() {
        assert_eq!(
            ROSTER_HEADERS,
            [
                "Welder",
                "Identity number",
                "Date of birth",
                "Phone",
                "Status",
                "Notes",
                "Created",
                "Last changed",
                "Version",
            ]
        );
    }

    #[test]
    fn an_unknown_date_of_birth_is_an_empty_cell_not_a_blank_value() {
        let cells = roster_cells(RosterRow {
            name: "NGUYEN VAN A",
            id_number: Some("123456789012"),
            dob: None,
            phone: None,
            status: "Active",
            notes: None,
            created_at: stamp(),
            updated_at: stamp(),
            version: 7,
        });
        assert_eq!(cells.len(), 9);
        assert_eq!(cells[0].as_deref(), Some("NGUYEN VAN A"));
        assert_eq!(cells[2], None, "no dob means no value at all");
        assert_eq!(cells[3], None);
        assert_eq!(cells[4].as_deref(), Some("Active"));
        assert_eq!(cells[8].as_deref(), Some("7"));
    }

    #[tokio::test]
    async fn the_xlsx_round_trip_carries_the_same_nine_column_grid() {
        let mut data = vec![headers(&ROSTER_HEADERS)];
        data.push(roster_cells(RosterRow {
            name: "TRAN VAN B",
            id_number: Some("012345678901"),
            dob: NaiveDate::from_ymd_opt(1990, 2, 3),
            phone: Some("09x"),
            status: "Active",
            notes: Some("note"),
            created_at: stamp(),
            updated_at: stamp(),
            version: 2,
        }));
        let bytes = bytes("Welders", data.clone()).await.unwrap();
        let parsed = wms_file::read_sheet(&bytes, None).unwrap();
        assert_eq!(parsed.sheet_name, "Welders");
        assert_eq!(parsed.rows.len(), 2);
        assert_eq!(parsed.rows[0].cells, data[0]);
        assert_eq!(parsed.rows[1].cells[0].as_deref(), Some("TRAN VAN B"));
        assert_eq!(parsed.rows[1].cells[2].as_deref(), Some("1990-02-03"));
        assert_eq!(parsed.rows[1].cells.len(), 9);
    }
}
