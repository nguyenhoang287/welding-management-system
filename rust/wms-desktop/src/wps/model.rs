//! Data model, column catalogue, and field mapping for the flat WPS sheet.

use std::collections::BTreeMap;

use chrono::NaiveDate;
use wms_contract::wps::{WpsDocumentDto, WpsRevisionDto, WpsRevisionFields};

use crate::grid::{GridColumn, SheetColumn, SheetRow};

pub(super) fn status_tone(status: &str) -> &'static str {
    match status {
        "Approved" => "ok",
        "Draft" => "warn",
        _ => "neutral",
    }
}

/// One line of the sheet: a revision and the head it hangs under. The head's
/// version and the revision's version travel with the row because the server
/// refuses a write decided against an older copy of either.
#[derive(Clone, PartialEq)]
pub(super) struct WpsRow {
    pub(super) document_id: i64,
    pub(super) document_version: i32,
    pub(super) wps_no: String,
    pub(super) subcontractor: String,
    pub(super) revision_id: i64,
    pub(super) revision_version: i32,
    pub(super) status: String,
    pub(super) file_count: usize,
    /// The first line of this head: the only one that offers to delete it.
    pub(super) head_first: bool,
    pub(super) values: BTreeMap<&'static str, String>,
}

impl WpsRow {
    /// A head with no revision yet stays visible as its own row so it can be
    /// renamed or given a first revision.
    pub(super) fn head_only(document: &WpsDocumentDto, head_first: bool) -> Self {
        Self {
            document_id: document.id,
            document_version: document.version,
            wps_no: document.wps_no.clone(),
            subcontractor: document.subcontractor.clone().unwrap_or_default(),
            revision_id: 0,
            revision_version: 0,
            status: "No revision".to_string(),
            file_count: 0,
            head_first,
            values: BTreeMap::new(),
        }
    }

    pub(super) fn from_document(document: &WpsDocumentDto, revision: &WpsRevisionDto) -> Self {
        let mut values = BTreeMap::new();
        values.insert("revision", revision.revision.clone());
        values.insert("title", revision.title.clone());
        for (key, value) in [
            ("discipline", revision.discipline.as_ref()),
            ("standardCode", revision.standard_code.as_ref()),
            ("process", revision.process.as_ref()),
            ("position", revision.position.as_ref()),
            ("jointType", revision.joint_type.as_ref()),
            ("baseMaterial", revision.base_material.as_ref()),
            ("pNo", revision.p_no.as_ref()),
            ("groupNo", revision.group_no.as_ref()),
            ("thicknessRange", revision.thickness_range.as_ref()),
            ("odRange", revision.od_range.as_ref()),
            ("backing", revision.backing.as_ref()),
            ("consumableRange", revision.consumable_range.as_ref()),
            ("preheat", revision.preheat.as_ref()),
            (
                "interpassTemperature",
                revision.interpass_temperature.as_ref(),
            ),
            ("pwht", revision.pwht.as_ref()),
            ("shieldingGas", revision.shielding_gas.as_ref()),
            ("issuer", revision.issuer.as_ref()),
            ("approver", revision.approver.as_ref()),
            ("notes", revision.notes.as_ref()),
        ] {
            values.insert(key, value.cloned().unwrap_or_default());
        }
        for (key, value) in [
            ("issuedDate", revision.issued_date),
            ("approvalDate", revision.approval_date),
            ("effectiveDate", revision.effective_date),
        ] {
            values.insert(key, value.map(|date| date.to_string()).unwrap_or_default());
        }
        Self {
            document_id: document.id,
            document_version: document.version,
            wps_no: document.wps_no.clone(),
            subcontractor: document.subcontractor.clone().unwrap_or_default(),
            revision_id: revision.id,
            revision_version: revision.version,
            status: revision.status.clone(),
            file_count: revision.files.len(),
            head_first: false,
            values,
        }
    }

    pub(super) fn has_revision(&self) -> bool {
        self.revision_id != 0
    }

    /// Identifies the line: a cell belongs to one revision of one head.
    pub(super) fn row_key(&self) -> String {
        format!("{}|{}", self.document_id, self.revision_id)
    }

    pub(super) fn cell_text(&self, key: &str) -> String {
        match key {
            "wpsNo" => self.wps_no.clone(),
            "subcontractor" => self.subcontractor.clone(),
            "status" => self.status.clone(),
            "files" => self.file_count.to_string(),
            other => self.values.get(other).cloned().unwrap_or_default(),
        }
    }
}

impl SheetRow for WpsRow {
    fn key(&self) -> String {
        self.row_key()
    }

    fn text(&self, column: &str) -> String {
        self.cell_text(column)
    }
}

/// One column of the WPS sheet. `key` is the wire name of the field so commits
/// address the right endpoint without a second table to keep in step.
pub(super) struct Column {
    pub(super) key: &'static str,
    pub(super) header: &'static str,
    pub(super) width: f64,
}

impl SheetColumn for Column {
    fn key(&self) -> &str {
        self.key
    }
}

impl GridColumn for Column {
    fn header(&self) -> &str {
        self.header
    }

    fn td_class(&self) -> &'static str {
        "wps-td"
    }

    fn width_style(&self, _css_frozen_widths: bool, _is_frozen: bool) -> String {
        format!(
            "width:{}px;min-width:{}px;max-width:{}px",
            self.width, self.width, self.width
        )
    }
}

pub(super) const COLUMNS: &[Column] = &[
    Column {
        key: "wpsNo",
        header: "WPS",
        width: 130.0,
    },
    Column {
        key: "revision",
        header: "Rev",
        width: 70.0,
    },
    Column {
        key: "status",
        header: "Status",
        width: 110.0,
    },
    Column {
        key: "title",
        header: "Title",
        width: 200.0,
    },
    Column {
        key: "process",
        header: "Process",
        width: 130.0,
    },
    Column {
        key: "discipline",
        header: "Discipline",
        width: 110.0,
    },
    Column {
        key: "standardCode",
        header: "Standard",
        width: 120.0,
    },
    Column {
        key: "position",
        header: "Position",
        width: 90.0,
    },
    Column {
        key: "jointType",
        header: "Joint type",
        width: 110.0,
    },
    Column {
        key: "baseMaterial",
        header: "Base material",
        width: 150.0,
    },
    Column {
        key: "pNo",
        header: "P-No",
        width: 70.0,
    },
    Column {
        key: "groupNo",
        header: "Group No",
        width: 80.0,
    },
    Column {
        key: "thicknessRange",
        header: "Thickness",
        width: 110.0,
    },
    Column {
        key: "odRange",
        header: "OD range",
        width: 100.0,
    },
    Column {
        key: "backing",
        header: "Backing",
        width: 90.0,
    },
    Column {
        key: "consumableRange",
        header: "Consumable",
        width: 120.0,
    },
    Column {
        key: "preheat",
        header: "Preheat",
        width: 90.0,
    },
    Column {
        key: "interpassTemperature",
        header: "Interpass",
        width: 100.0,
    },
    Column {
        key: "pwht",
        header: "PWHT",
        width: 90.0,
    },
    Column {
        key: "shieldingGas",
        header: "Shielding gas",
        width: 120.0,
    },
    Column {
        key: "issuedDate",
        header: "Issued",
        width: 100.0,
    },
    Column {
        key: "approvalDate",
        header: "Approved",
        width: 100.0,
    },
    Column {
        key: "effectiveDate",
        header: "Effective",
        width: 100.0,
    },
    Column {
        key: "issuer",
        header: "Issuer",
        width: 110.0,
    },
    Column {
        key: "approver",
        header: "Approver",
        width: 110.0,
    },
    Column {
        key: "notes",
        header: "Remark",
        width: 180.0,
    },
    Column {
        key: "subcontractor",
        header: "Subcontractor",
        width: 120.0,
    },
    Column {
        key: "files",
        header: "Files",
        width: 60.0,
    },
];

/// Status and file count are read-only: moved by approve/obsolete or file
/// attachments, never by typing.
pub(super) fn editable(key: &str) -> bool {
    !matches!(key, "status" | "files")
}

/// Without a revision only the head's own cells (`wpsNo`, `subcontractor`) can
/// be edited in place.
pub(super) fn cell_editable(row: &WpsRow, key: &str) -> bool {
    editable(key) && (row.has_revision() || matches!(key, "wpsNo" | "subcontractor"))
}

/// The revision fields one edited cell carries, by column key.
pub(super) fn revision_fields(key: &str, value: &str) -> Result<WpsRevisionFields, String> {
    fn date(value: &str, label: &str) -> Result<Option<NaiveDate>, String> {
        let value = value.trim();
        if value.is_empty() {
            return Ok(None);
        }
        NaiveDate::parse_from_str(value, "%Y-%m-%d")
            .map(Some)
            .map_err(|_| format!("{label} must be a date (YYYY-MM-DD), got '{value}'."))
    }
    let text = Some(value.to_string());
    Ok(match key {
        "revision" => WpsRevisionFields {
            revision: text,
            ..Default::default()
        },
        "title" => WpsRevisionFields {
            title: text,
            ..Default::default()
        },
        "discipline" => WpsRevisionFields {
            discipline: text,
            ..Default::default()
        },
        "standardCode" => WpsRevisionFields {
            standard_code: text,
            ..Default::default()
        },
        "process" => WpsRevisionFields {
            process: text,
            ..Default::default()
        },
        "position" => WpsRevisionFields {
            position: text,
            ..Default::default()
        },
        "jointType" => WpsRevisionFields {
            joint_type: text,
            ..Default::default()
        },
        "baseMaterial" => WpsRevisionFields {
            base_material: text,
            ..Default::default()
        },
        "pNo" => WpsRevisionFields {
            p_no: text,
            ..Default::default()
        },
        "groupNo" => WpsRevisionFields {
            group_no: text,
            ..Default::default()
        },
        "thicknessRange" => WpsRevisionFields {
            thickness_range: text,
            ..Default::default()
        },
        "odRange" => WpsRevisionFields {
            od_range: text,
            ..Default::default()
        },
        "backing" => WpsRevisionFields {
            backing: text,
            ..Default::default()
        },
        "consumableRange" => WpsRevisionFields {
            consumable_range: text,
            ..Default::default()
        },
        "preheat" => WpsRevisionFields {
            preheat: text,
            ..Default::default()
        },
        "interpassTemperature" => WpsRevisionFields {
            interpass_temperature: text,
            ..Default::default()
        },
        "pwht" => WpsRevisionFields {
            pwht: text,
            ..Default::default()
        },
        "shieldingGas" => WpsRevisionFields {
            shielding_gas: text,
            ..Default::default()
        },
        "issuer" => WpsRevisionFields {
            issuer: text,
            ..Default::default()
        },
        "approver" => WpsRevisionFields {
            approver: text,
            ..Default::default()
        },
        "notes" => WpsRevisionFields {
            notes: text,
            ..Default::default()
        },
        "issuedDate" => WpsRevisionFields {
            issued_date: date(value, "Issued")?,
            ..Default::default()
        },
        "approvalDate" => WpsRevisionFields {
            approval_date: date(value, "Approved")?,
            ..Default::default()
        },
        "effectiveDate" => WpsRevisionFields {
            effective_date: date(value, "Effective")?,
            ..Default::default()
        },
        _ => return Err(format!("'{key}' is not a WPS field.")),
    })
}
