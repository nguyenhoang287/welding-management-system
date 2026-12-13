//! Row models, column catalogues, and paging helpers for the four registers
//! (Materials, Drawings, Welders, Certificates).

use std::collections::BTreeMap;

use wms_contract::PagedResult;
use wms_contract::columns::ColumnSpec;
use wms_contract::registers::{CertificateDto, DrawingDto, MaterialDto, WelderDto};
use wms_sync::register_write::RegisterTarget;

use crate::grid::SheetRow;

/// Rows requested per page. Matches the contract default so cache keys and
/// server requests never disagree.
pub(super) const PAGE_SIZE: i32 = 200;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RegisterKind {
    Materials,
    Drawings,
    Welders,
    Certificates,
}

impl RegisterKind {
    pub fn label(self) -> &'static str {
        match self {
            RegisterKind::Materials => "Materials",
            RegisterKind::Drawings => "Drawings",
            RegisterKind::Welders => "Welders",
            RegisterKind::Certificates => "Certificates",
        }
    }

    pub(super) fn target(self) -> RegisterTarget {
        match self {
            RegisterKind::Materials => RegisterTarget::Material,
            RegisterKind::Drawings => RegisterTarget::Drawing,
            RegisterKind::Welders => RegisterTarget::Welder,
            RegisterKind::Certificates => RegisterTarget::Certificate,
        }
    }
}

/// What one loaded page holds. Each variant carries the full `PagedResult` so
/// offline cache reads preserve the server total.
#[derive(Clone)]
pub(super) enum RegisterPage {
    Materials(PagedResult<MaterialDto>),
    Drawings(PagedResult<DrawingDto>),
    Welders(PagedResult<WelderDto>),
    Certificates(PagedResult<CertificateDto>),
}

impl RegisterPage {
    pub(super) fn items_len(&self) -> usize {
        match self {
            RegisterPage::Materials(page) => page.items.len(),
            RegisterPage::Drawings(page) => page.items.len(),
            RegisterPage::Welders(page) => page.items.len(),
            RegisterPage::Certificates(page) => page.items.len(),
        }
    }

    pub(super) fn total(&self) -> i32 {
        match self {
            RegisterPage::Materials(page) => page.total,
            RegisterPage::Drawings(page) => page.total,
            RegisterPage::Welders(page) => page.total,
            RegisterPage::Certificates(page) => page.total,
        }
    }

    pub(super) fn page_no(&self) -> i32 {
        match self {
            RegisterPage::Materials(page) => page.page,
            RegisterPage::Drawings(page) => page.page,
            RegisterPage::Welders(page) => page.page,
            RegisterPage::Certificates(page) => page.page,
        }
    }

    pub(super) fn page_size(&self) -> i32 {
        match self {
            RegisterPage::Materials(page) => page.page_size,
            RegisterPage::Drawings(page) => page.page_size,
            RegisterPage::Welders(page) => page.page_size,
            RegisterPage::Certificates(page) => page.page_size,
        }
    }

    fn items(&self) -> RegisterPageItems<'_> {
        match self {
            RegisterPage::Materials(page) => RegisterPageItems::Materials(&page.items),
            RegisterPage::Drawings(page) => RegisterPageItems::Drawings(&page.items),
            RegisterPage::Welders(page) => RegisterPageItems::Welders(&page.items),
            RegisterPage::Certificates(page) => RegisterPageItems::Certificates(&page.items),
        }
    }

    pub(super) fn to_cached_bytes(&self) -> Option<Vec<u8>> {
        let bytes = match self {
            RegisterPage::Materials(page) => serde_json::to_vec(page),
            RegisterPage::Drawings(page) => serde_json::to_vec(page),
            RegisterPage::Welders(page) => serde_json::to_vec(page),
            RegisterPage::Certificates(page) => serde_json::to_vec(page),
        };
        bytes.ok()
    }

    pub(super) fn from_cached_bytes(kind: RegisterKind, body: &[u8]) -> Option<RegisterPage> {
        match kind {
            RegisterKind::Materials => serde_json::from_slice(body)
                .ok()
                .map(RegisterPage::Materials),
            RegisterKind::Drawings => serde_json::from_slice(body)
                .ok()
                .map(RegisterPage::Drawings),
            RegisterKind::Welders => serde_json::from_slice(body).ok().map(RegisterPage::Welders),
            RegisterKind::Certificates => serde_json::from_slice(body)
                .ok()
                .map(RegisterPage::Certificates),
        }
    }
}

enum RegisterPageItems<'a> {
    Materials(&'a [MaterialDto]),
    Drawings(&'a [DrawingDto]),
    Welders(&'a [WelderDto]),
    Certificates(&'a [CertificateDto]),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct OptionalEdits {
    pub(super) quantity: String,
    pub(super) issue_date: String,
    pub(super) received_date: String,
}

/// The row currently open in the edit card.
#[derive(Clone, PartialEq)]
pub(super) struct Editing {
    pub(super) kind: RegisterKind,
    pub(super) id: i64,
    pub(super) version: i32,
    pub(super) optional: OptionalEdits,
}

/// One projected line of a register sheet.
#[derive(Clone, PartialEq)]
pub(super) struct RegisterRow {
    pub(super) row_key: String,
    pub(super) values: BTreeMap<&'static str, String>,
    pub(super) edit: Editing,
    pub(super) edit_values: (String, String),
}

impl SheetRow for RegisterRow {
    fn key(&self) -> String {
        self.row_key.clone()
    }

    fn text(&self, column: &str) -> String {
        self.values.get(column).cloned().unwrap_or_default()
    }
}

const MATERIAL_COLUMNS: [ColumnSpec; 7] = [
    ColumnSpec {
        key: "heatNo",
        header: "Heat",
        group: "Material",
        width: 16.0,
    },
    ColumnSpec {
        key: "mtcNo",
        header: "MTC",
        group: "Material",
        width: 14.0,
    },
    ColumnSpec {
        key: "grade",
        header: "Grade",
        group: "Material",
        width: 10.0,
    },
    ColumnSpec {
        key: "spec",
        header: "Spec",
        group: "Material",
        width: 12.0,
    },
    ColumnSpec {
        key: "size",
        header: "Size",
        group: "Material",
        width: 11.0,
    },
    ColumnSpec {
        key: "qty",
        header: "Qty",
        group: "Material",
        width: 7.0,
    },
    ColumnSpec {
        key: "location",
        header: "Location",
        group: "Material",
        width: 14.0,
    },
];

const DRAWING_COLUMNS: [ColumnSpec; 5] = [
    ColumnSpec {
        key: "number",
        header: "Number",
        group: "Drawing",
        width: 24.0,
    },
    ColumnSpec {
        key: "revision",
        header: "Rev",
        group: "Drawing",
        width: 8.0,
    },
    ColumnSpec {
        key: "title",
        header: "Title",
        group: "Drawing",
        width: 30.0,
    },
    ColumnSpec {
        key: "discipline",
        header: "Discipline",
        group: "Drawing",
        width: 12.0,
    },
    ColumnSpec {
        key: "status",
        header: "Status",
        group: "Drawing",
        width: 10.0,
    },
];

const WELDER_COLUMNS: [ColumnSpec; 3] = [
    ColumnSpec {
        key: "name",
        header: "Name",
        group: "Welder",
        width: 24.0,
    },
    ColumnSpec {
        key: "status",
        header: "Status",
        group: "Welder",
        width: 10.0,
    },
    ColumnSpec {
        key: "phone",
        header: "Phone",
        group: "Welder",
        width: 14.0,
    },
];

const CERTIFICATE_COLUMNS: [ColumnSpec; 7] = [
    ColumnSpec {
        key: "welderId",
        header: "Welder",
        group: "Certificate",
        width: 9.0,
    },
    ColumnSpec {
        key: "issuerCertNo",
        header: "Issuer no",
        group: "Certificate",
        width: 16.0,
    },
    ColumnSpec {
        key: "discipline",
        header: "Discipline",
        group: "Certificate",
        width: 12.0,
    },
    ColumnSpec {
        key: "process",
        header: "Process",
        group: "Certificate",
        width: 10.0,
    },
    ColumnSpec {
        key: "position",
        header: "Position",
        group: "Certificate",
        width: 9.0,
    },
    ColumnSpec {
        key: "expiryDate",
        header: "Expiry",
        group: "Certificate",
        width: 11.0,
    },
    ColumnSpec {
        key: "status",
        header: "Status",
        group: "Certificate",
        width: 10.0,
    },
];

pub(super) fn columns_for(kind: RegisterKind) -> &'static [ColumnSpec] {
    match kind {
        RegisterKind::Materials => &MATERIAL_COLUMNS,
        RegisterKind::Drawings => &DRAWING_COLUMNS,
        RegisterKind::Welders => &WELDER_COLUMNS,
        RegisterKind::Certificates => &CERTIFICATE_COLUMNS,
    }
}

pub(super) fn is_frozen(kind: RegisterKind, key: &str) -> bool {
    match kind {
        RegisterKind::Materials => matches!(key, "heatNo"),
        RegisterKind::Drawings => matches!(key, "number"),
        RegisterKind::Welders => matches!(key, "name"),
        RegisterKind::Certificates => matches!(key, "welderId" | "issuerCertNo"),
    }
}

pub(super) fn register_row_key(kind: RegisterKind, id: i64) -> String {
    format!("{}:{id}", kind.label())
}

pub(super) fn project(page: &RegisterPage) -> Vec<RegisterRow> {
    match page.items() {
        RegisterPageItems::Materials(items) => items.iter().map(material_row).collect(),
        RegisterPageItems::Drawings(items) => items.iter().map(drawing_row).collect(),
        RegisterPageItems::Welders(items) => items.iter().map(welder_row).collect(),
        RegisterPageItems::Certificates(items) => items.iter().map(certificate_row).collect(),
    }
}

fn material_row(row: &MaterialDto) -> RegisterRow {
    let values = BTreeMap::from([
        ("heatNo", row.heat_no.clone()),
        ("mtcNo", or_dash(row.mtc_no.clone())),
        ("grade", or_dash(row.grade.clone())),
        ("spec", or_dash(row.spec.clone())),
        ("size", or_dash(row.size.clone())),
        (
            "qty",
            row.qty
                .map(|qty| qty.to_string())
                .unwrap_or_else(|| "—".into()),
        ),
        ("location", or_dash(row.location.clone())),
    ]);
    RegisterRow {
        row_key: register_row_key(RegisterKind::Materials, row.id),
        values,
        edit: Editing {
            kind: RegisterKind::Materials,
            id: row.id,
            version: row.version,
            optional: OptionalEdits {
                quantity: row.qty.map(|qty| qty.to_string()).unwrap_or_default(),
                received_date: row
                    .received_date
                    .map(|date| date.to_string())
                    .unwrap_or_default(),
                ..Default::default()
            },
        },
        edit_values: (row.heat_no.clone(), row.mtc_no.clone().unwrap_or_default()),
    }
}

fn drawing_row(row: &DrawingDto) -> RegisterRow {
    let values = BTreeMap::from([
        ("number", row.number.clone()),
        ("revision", row.revision.clone()),
        ("title", or_dash(row.title.clone())),
        ("discipline", or_dash(row.discipline.clone())),
        ("status", row.status.clone()),
    ]);
    RegisterRow {
        row_key: register_row_key(RegisterKind::Drawings, row.id),
        values,
        edit: Editing {
            kind: RegisterKind::Drawings,
            id: row.id,
            version: row.version,
            optional: OptionalEdits {
                issue_date: row
                    .issue_date
                    .map(|date| date.to_string())
                    .unwrap_or_default(),
                received_date: row
                    .received_date
                    .map(|date| date.to_string())
                    .unwrap_or_default(),
                ..Default::default()
            },
        },
        edit_values: (row.title.clone().unwrap_or_default(), row.revision.clone()),
    }
}

fn welder_row(row: &WelderDto) -> RegisterRow {
    let values = BTreeMap::from([
        ("name", row.name.clone()),
        ("status", row.status.clone()),
        ("phone", or_dash(row.phone.clone())),
    ]);
    RegisterRow {
        row_key: register_row_key(RegisterKind::Welders, row.id),
        values,
        edit: Editing {
            kind: RegisterKind::Welders,
            id: row.id,
            version: row.version,
            optional: OptionalEdits::default(),
        },
        edit_values: (row.name.clone(), row.phone.clone().unwrap_or_default()),
    }
}

fn certificate_row(row: &CertificateDto) -> RegisterRow {
    let values = BTreeMap::from([
        ("welderId", row.welder_id.to_string()),
        ("issuerCertNo", or_dash(row.issuer_cert_no.clone())),
        ("discipline", row.discipline.clone()),
        ("process", row.process.clone()),
        ("position", row.position.clone()),
        (
            "expiryDate",
            row.expiry_date
                .map(|date| date.to_string())
                .unwrap_or_else(|| "—".into()),
        ),
        ("status", row.status.clone()),
    ]);
    RegisterRow {
        row_key: register_row_key(RegisterKind::Certificates, row.id),
        values,
        edit: Editing {
            kind: RegisterKind::Certificates,
            id: row.id,
            version: row.version,
            optional: OptionalEdits::default(),
        },
        edit_values: (
            row.code.clone(),
            row.issuer_cert_no.clone().unwrap_or_default(),
        ),
    }
}

pub(super) fn rows_summary(page: &RegisterPage) -> String {
    let shown = page.items_len();
    let total = page.total();
    if total > shown as i32 {
        format!(
            "showing {shown} of {total} rows · page {} of {}",
            page.page_no(),
            page_count(total, page.page_size())
        )
    } else {
        crate::ui::counted(shown, "row")
    }
}

pub(super) fn page_count(total: i32, page_size: i32) -> i32 {
    if page_size <= 0 {
        return 1;
    }
    ((total + page_size - 1) / page_size).max(1)
}

pub(super) fn or_dash(value: Option<String>) -> String {
    match value {
        Some(text) if !text.trim().is_empty() => text,
        _ => "—".to_string(),
    }
}

pub(super) fn nonempty(value: &str) -> Option<String> {
    let trimmed = value.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}
