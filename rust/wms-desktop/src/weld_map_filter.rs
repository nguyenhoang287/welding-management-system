//! Weld-map columns and client-side filters.
//!
//! <para>The workbook, project settings and grid must share one catalogue. A
//! second hand-written list would make the screen lose a field the next time the
//! import contract grows. Filtering stays pure so checkbox and numeric behaviour
//! can be tested without opening the desktop.</para>

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;
use wms_contract::{WeldMapColumn, WeldMapRowDto, WeldMapSettings};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CanonicalField {
    ProjectCode,
    FacilityCode,
    Priority,
    AfcDrawingNo,
    AfcSheet,
    AfcRev,
    WeldMapDrawingNo,
    WmSheet,
    WmRev,
    PieceMarkNo,
    PieceDescription,
    PieceMat,
    PartCat,
    PieceMarkNo02,
    PieceDescriptionNo02,
    Piece2Mat,
    Piece2Cat,
    InspectionLevel,
    StructuralCategory,
    JointNo,
    WeldType,
    Cat,
    Catcal,
    UtlamPercent,
    UtPercent,
    MtPercent,
    RtPercent,
    PtPercent,
    PautPercent,
    LengthWeld,
    ThicknessWeld,
    WpsNo,
    Remark,
    FabricationType,
}

impl CanonicalField {
    pub const ALL: [Self; 34] = [
        Self::ProjectCode,
        Self::FacilityCode,
        Self::Priority,
        Self::AfcDrawingNo,
        Self::AfcSheet,
        Self::AfcRev,
        Self::WeldMapDrawingNo,
        Self::WmSheet,
        Self::WmRev,
        Self::PieceMarkNo,
        Self::PieceDescription,
        Self::PieceMat,
        Self::PartCat,
        Self::PieceMarkNo02,
        Self::PieceDescriptionNo02,
        Self::Piece2Mat,
        Self::Piece2Cat,
        Self::InspectionLevel,
        Self::StructuralCategory,
        Self::JointNo,
        Self::WeldType,
        Self::Cat,
        Self::Catcal,
        Self::UtlamPercent,
        Self::UtPercent,
        Self::MtPercent,
        Self::RtPercent,
        Self::PtPercent,
        Self::PautPercent,
        Self::LengthWeld,
        Self::ThicknessWeld,
        Self::WpsNo,
        Self::Remark,
        Self::FabricationType,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::ProjectCode => "ProjectCode",
            Self::FacilityCode => "FacilityCode",
            Self::Priority => "Priority",
            Self::AfcDrawingNo => "AFCDrawingNo",
            Self::AfcSheet => "AFCSheet",
            Self::AfcRev => "AFCRev",
            Self::WeldMapDrawingNo => "WeldMapDrawingNo",
            Self::WmSheet => "WMSheet",
            Self::WmRev => "WMRev",
            Self::PieceMarkNo => "PieceMarkNo",
            Self::PieceDescription => "PieceDescription",
            Self::PieceMat => "PieceMat",
            Self::PartCat => "PartCat",
            Self::PieceMarkNo02 => "PieceMarkNo02",
            Self::PieceDescriptionNo02 => "PieceDescriptionNo02",
            Self::Piece2Mat => "Piece2Mat",
            Self::Piece2Cat => "Piece2Cat",
            Self::InspectionLevel => "InspectionLevel",
            Self::StructuralCategory => "StructuralCategory",
            Self::JointNo => "JointNo",
            Self::WeldType => "WeldType",
            Self::Cat => "CAT",
            Self::Catcal => "CATCAL",
            Self::UtlamPercent => "UTLAMPercent",
            Self::UtPercent => "UTPercent",
            Self::MtPercent => "MTPercent",
            Self::RtPercent => "RTPercent",
            Self::PtPercent => "PTPercent",
            Self::PautPercent => "PAUTPercent",
            Self::LengthWeld => "LengthWeld",
            Self::ThicknessWeld => "ThicknessWeld",
            Self::WpsNo => "WPSNo",
            Self::Remark => "Remark",
            Self::FabricationType => "FabricationType",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        // Settings are validated case-insensitively (and may be written by an
        // older tool or a hand-edited file). An exact match here made "remark"
        // valid but unrenderable: every cell of the column came back empty and
        // its numeric filter never ran.
        let name = name.trim();
        Self::ALL
            .into_iter()
            .find(|field| field.name().eq_ignore_ascii_case(name))
    }

    pub fn is_number(self) -> bool {
        matches!(
            self,
            Self::UtlamPercent
                | Self::UtPercent
                | Self::MtPercent
                | Self::RtPercent
                | Self::PtPercent
                | Self::PautPercent
        )
    }

    fn raw(self, row: &WeldMapRowDto) -> &str {
        match self {
            Self::ProjectCode => &row.project_code,
            Self::FacilityCode => &row.facility_code,
            Self::Priority => &row.priority,
            Self::AfcDrawingNo => &row.afc_drawing_no,
            Self::AfcSheet => &row.afc_sheet,
            Self::AfcRev => &row.afc_rev,
            Self::WeldMapDrawingNo => &row.weld_map_drawing_no,
            Self::WmSheet => &row.wm_sheet,
            Self::WmRev => &row.wm_rev,
            Self::PieceMarkNo => &row.piece_mark_no,
            Self::PieceDescription => &row.piece_description,
            Self::PieceMat => &row.piece_mat,
            Self::PartCat => &row.part_cat,
            Self::PieceMarkNo02 => &row.piece_mark_no02,
            Self::PieceDescriptionNo02 => &row.piece_description_no02,
            Self::Piece2Mat => &row.piece2_mat,
            Self::Piece2Cat => &row.piece2_cat,
            Self::InspectionLevel => &row.inspection_level,
            Self::StructuralCategory => &row.structural_category,
            Self::JointNo => &row.joint_no,
            Self::WeldType => &row.weld_type,
            Self::Cat => &row.cat,
            Self::Catcal => &row.catcal,
            Self::UtlamPercent => &row.utlam_percent,
            Self::UtPercent => &row.ut_percent,
            Self::MtPercent => &row.mt_percent,
            Self::RtPercent => &row.rt_percent,
            Self::PtPercent => &row.pt_percent,
            Self::PautPercent => &row.paut_percent,
            Self::LengthWeld => &row.length_weld,
            Self::ThicknessWeld => &row.thickness_weld,
            Self::WpsNo => &row.wps_no,
            Self::Remark => &row.remark,
            Self::FabricationType => &row.fabrication_type,
        }
    }
}

pub const REQUIRED_FIELDS: [CanonicalField; 23] = [
    CanonicalField::ProjectCode,
    CanonicalField::FacilityCode,
    CanonicalField::AfcDrawingNo,
    CanonicalField::AfcSheet,
    CanonicalField::AfcRev,
    CanonicalField::WeldMapDrawingNo,
    CanonicalField::WmSheet,
    CanonicalField::WmRev,
    CanonicalField::PieceMarkNo,
    CanonicalField::PieceDescription,
    CanonicalField::PieceMat,
    CanonicalField::PieceMarkNo02,
    CanonicalField::PieceDescriptionNo02,
    CanonicalField::Piece2Mat,
    CanonicalField::JointNo,
    CanonicalField::WeldType,
    CanonicalField::UtlamPercent,
    CanonicalField::UtPercent,
    CanonicalField::MtPercent,
    CanonicalField::RtPercent,
    CanonicalField::PtPercent,
    CanonicalField::PautPercent,
    CanonicalField::WpsNo,
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayColumn {
    pub key: String,
    pub label: String,
    pub canonical: Option<CanonicalField>,
}

impl DisplayColumn {
    pub fn is_number(&self) -> bool {
        self.canonical.is_some_and(CanonicalField::is_number)
    }

    pub fn raw<'a>(&self, row: &'a WeldMapRowDto) -> &'a str {
        if let Some(field) = self.canonical {
            return field.raw(row);
        }
        row.extra
            .as_ref()
            .and_then(|extra| extra.get(&self.key))
            .and_then(Value::as_str)
            .unwrap_or_default()
    }
}

pub fn default_settings() -> WeldMapSettings {
    WeldMapSettings {
        schema_version: 1,
        template: None,
        columns: CanonicalField::ALL
            .into_iter()
            .enumerate()
            .map(|(order, field)| WeldMapColumn {
                field: field.name().to_string(),
                header: field.name().to_string(),
                order: order as i32,
                hidden: false,
            })
            .collect(),
    }
}

/// Mirror `WeldMapSettingsRules.Effective`: invalid stored settings are less
/// trustworthy than no settings, so the canonical workbook remains usable.
pub fn effective_columns(settings: Option<&WeldMapSettings>) -> Vec<DisplayColumn> {
    let settings = settings.filter(|settings| settings_is_valid(settings));
    let mut columns: Vec<DisplayColumn> = settings
        .map(|settings| {
            settings
                .columns
                .iter()
                .filter(|column| !column.hidden)
                .map(|column| DisplayColumn {
                    key: column.field.clone(),
                    label: column.header.clone(),
                    canonical: CanonicalField::from_name(&column.field),
                })
                .collect()
        })
        .unwrap_or_default();
    if columns.is_empty() {
        columns = default_columns();
    }
    columns.sort_by_key(|column| {
        settings
            .and_then(|settings| {
                settings
                    .columns
                    .iter()
                    .find(|candidate| candidate.field == column.key)
                    .map(|candidate| candidate.order)
            })
            .unwrap_or(i32::MAX)
    });
    columns
}

pub fn default_columns() -> Vec<DisplayColumn> {
    effective_columns(Some(&default_settings()))
}

fn settings_is_valid(settings: &WeldMapSettings) -> bool {
    if settings.schema_version != 1 || settings.columns.is_empty() {
        return false;
    }
    if let Some(template) = &settings.template {
        let source = template.source.trim();
        if source.is_empty()
            || std::path::Path::new(source).is_absolute()
            || std::path::Path::new(source)
                .file_name()
                .and_then(|name| name.to_str())
                != Some(source)
        {
            return false;
        }
    }
    let mut fields = BTreeSet::new();
    let mut headers = BTreeSet::new();
    let mut orders = BTreeSet::new();
    for column in &settings.columns {
        let field = column.field.trim().to_lowercase();
        let header = column.header.trim().to_lowercase();
        if field.is_empty()
            || header.is_empty()
            || !fields.insert(field)
            || !headers.insert(header)
            || !orders.insert(column.order)
        {
            return false;
        }
    }
    REQUIRED_FIELDS.into_iter().all(|required| {
        settings
            .columns
            .iter()
            .any(|column| CanonicalField::from_name(&column.field) == Some(required))
    })
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct FilterValue {
    pub normalized: String,
    pub label: String,
}

impl FilterValue {
    fn from_raw(raw: &str) -> Self {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            Self {
                normalized: String::new(),
                label: "(Blanks)".to_string(),
            }
        } else {
            Self {
                normalized: trimmed.to_lowercase(),
                label: trimmed.to_string(),
            }
        }
    }

    pub fn is_blank(&self) -> bool {
        self.normalized.is_empty()
    }

    pub fn label(&self) -> &str {
        &self.label
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ColumnFilter {
    /// None means all values. Some(empty) deliberately matches no rows.
    pub values: Option<BTreeSet<FilterValue>>,
    pub minimum: Option<f64>,
    pub maximum: Option<f64>,
}

impl ColumnFilter {
    pub fn is_active(&self) -> bool {
        self.values.is_some() || self.minimum.is_some() || self.maximum.is_some()
    }

    pub fn matches(&self, raw: &str) -> bool {
        if let Some(values) = &self.values {
            let normalized = raw.trim().to_lowercase();
            let matches_value = values.iter().any(|value| {
                if value.is_blank() {
                    normalized.is_empty()
                } else {
                    value.normalized == normalized
                }
            });
            if !matches_value {
                return false;
            }
        }
        if self.minimum.is_none() && self.maximum.is_none() {
            return true;
        }
        let Some(number) = raw.trim().parse::<f64>().ok() else {
            return false;
        };
        self.minimum.is_none_or(|minimum| number >= minimum)
            && self.maximum.is_none_or(|maximum| number <= maximum)
    }
}

pub type ColumnFilters = BTreeMap<String, ColumnFilter>;

pub fn active_filter_count(filters: &ColumnFilters) -> usize {
    filters.values().filter(|filter| filter.is_active()).count()
}

pub fn filter_rows<'a>(
    rows: &'a [WeldMapRowDto],
    columns: &[DisplayColumn],
    search: &str,
    filters: &ColumnFilters,
) -> Vec<&'a WeldMapRowDto> {
    let query = search.trim().to_lowercase();
    rows.iter()
        .filter(|row| {
            query.is_empty()
                || columns.iter().any(|column| {
                    !column.is_number() && column.raw(row).trim().to_lowercase().contains(&query)
                })
        })
        .filter(|row| {
            filters.iter().all(|(key, filter)| {
                !filter.is_active()
                    || columns
                        .iter()
                        .find(|column| column.key == *key)
                        .is_some_and(|column| filter.matches(column.raw(row)))
            })
        })
        .collect()
}

pub fn filter_value(raw: &str) -> FilterValue {
    FilterValue::from_raw(raw)
}

pub fn distinct_values(
    rows: &[WeldMapRowDto],
    columns: &[DisplayColumn],
    column: &DisplayColumn,
    other_filters: &ColumnFilters,
    search: &str,
) -> Vec<FilterValue> {
    let query = search.trim().to_lowercase();
    let mut values: Vec<FilterValue> = rows
        .iter()
        .filter(|row| query.is_empty() || column.raw(row).trim().to_lowercase().contains(&query))
        .filter(|row| {
            other_filters.iter().all(|(key, filter)| {
                key == &column.key
                    || !filter.is_active()
                    || columns
                        .iter()
                        .find(|candidate| candidate.key == *key)
                        .is_some_and(|candidate| filter.matches(candidate.raw(row)))
            })
        })
        .map(|row| filter_value(column.raw(row)))
        .fold(
            BTreeMap::<String, FilterValue>::new(),
            |mut values, value| {
                values.entry(value.normalized.clone()).or_insert(value);
                values
            },
        )
        .into_values()
        .collect::<Vec<_>>();
    sort_filter_values(&mut values);
    values
}

fn sort_filter_values(values: &mut [FilterValue]) {
    values.sort_by(|left, right| {
        left.is_blank()
            .cmp(&right.is_blank())
            .reverse()
            .then_with(|| {
                match (
                    left.normalized.parse::<f64>(),
                    right.normalized.parse::<f64>(),
                ) {
                    (Ok(left), Ok(right)) => left.partial_cmp(&right).unwrap_or(Ordering::Equal),
                    _ => left.normalized.cmp(&right.normalized),
                }
            })
            .then_with(|| left.label.cmp(&right.label))
    });
}

pub fn parse_number_bound(text: &str) -> Result<Option<f64>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    let number = text
        .parse::<f64>()
        .map_err(|_| "Enter a number using a decimal point, or leave this blank.".to_string())?;
    if !number.is_finite() {
        return Err("Enter a finite number, or leave this blank.".to_string());
    }
    Ok(Some(number))
}

#[cfg(test)]
mod tests {
    use super::*;

    trait SetForTest {
        fn set_for_test(&self, row: &mut WeldMapRowDto, value: &str);
    }

    impl SetForTest for CanonicalField {
        fn set_for_test(&self, row: &mut WeldMapRowDto, value: &str) {
            let target = match self {
                Self::WeldType => &mut row.weld_type,
                Self::Remark => &mut row.remark,
                Self::RtPercent => &mut row.rt_percent,
                _ => panic!("test fixture only sets WeldType, Remark and RTPercent"),
            };
            *target = value.to_string();
        }
    }

    #[test]
    fn the_default_grid_has_the_same_thirty_four_fields_as_the_workbook() {
        let columns = default_columns();
        assert_eq!(columns.len(), 34);
        assert_eq!(
            columns
                .iter()
                .filter_map(|column| column.canonical)
                .collect::<Vec<_>>(),
            CanonicalField::ALL
        );
        assert!(columns.iter().all(|column| !column.label.is_empty()));
    }

    #[test]
    fn invalid_settings_fall_back_instead_of_hiding_required_fields() {
        let mut settings = default_settings();
        settings.schema_version = 2;
        assert_eq!(effective_columns(Some(&settings)), default_columns());

        let mut missing = default_settings();
        missing
            .columns
            .retain(|column| column.field != "WeldMapDrawingNo");
        assert_eq!(effective_columns(Some(&missing)), default_columns());
    }

    #[test]
    fn project_settings_control_labels_order_and_hidden_columns() {
        let mut settings = default_settings();
        settings.columns[6].header = "Client drawing".to_string();
        settings.columns[6].hidden = true;
        settings.columns[20].order = -1;
        let columns = effective_columns(Some(&settings));
        assert_eq!(columns.len(), 33);
        assert_eq!(columns[0].canonical, Some(CanonicalField::WeldType));
        assert!(
            !columns
                .iter()
                .any(|column| column.label == "Client drawing")
        );
    }

    #[test]
    fn text_filters_are_case_insensitive_and_blank_is_not_a_dash() {
        let mut filter = ColumnFilter {
            values: Some(BTreeSet::from([filter_value("bw")])),
            ..Default::default()
        };
        assert!(filter.matches(" BW "));
        assert!(!filter.matches("—"));
        filter.values = Some(BTreeSet::from([filter_value("")]));
        assert!(filter.matches("  "));
        assert!(!filter.matches("—"));
    }

    #[test]
    fn selecting_no_values_matches_nothing_and_clearing_restores_all() {
        let mut filter = ColumnFilter {
            values: Some(BTreeSet::new()),
            ..Default::default()
        };
        assert!(!filter.matches("100"));
        assert!(filter.is_active());
        filter = ColumnFilter::default();
        assert!(filter.matches("anything"));
        assert!(!filter.is_active());
    }

    #[test]
    fn numeric_ranges_are_inclusive_and_reject_bad_cells() {
        let filter = ColumnFilter {
            minimum: Some(50.0),
            maximum: Some(100.0),
            ..Default::default()
        };
        assert!(filter.matches("50"));
        assert!(filter.matches("100"));
        assert!(!filter.matches("49.9"));
        assert!(!filter.matches("100.1"));
        assert!(!filter.matches(""));
        assert!(!filter.matches("100%"));
    }

    #[test]
    fn number_bounds_do_not_accept_non_finite_or_comma_numbers() {
        assert_eq!(parse_number_bound(""), Ok(None));
        assert_eq!(parse_number_bound(" 12.5 "), Ok(Some(12.5)));
        assert!(parse_number_bound("12,5").is_err());
        assert!(parse_number_bound("NaN").is_err());
        assert!(parse_number_bound("inf").is_err());
    }

    #[test]
    fn distinct_values_are_sorted_deduplicated_and_include_blanks() {
        let column = DisplayColumn {
            key: "Type".into(),
            label: "Type".into(),
            canonical: Some(CanonicalField::WeldType),
        };
        let rows: Vec<WeldMapRowDto> = [" BW ", "bw", "", "FW", "  "]
            .into_iter()
            .map(|value| row_with("WeldType", value))
            .collect();
        let values = distinct_values(&rows, &default_columns(), &column, &BTreeMap::new(), "");
        assert_eq!(
            values.iter().map(FilterValue::label).collect::<Vec<_>>(),
            vec!["(Blanks)", "BW", "FW"]
        );
        assert!(values[1].normalized == "bw" && values[2].normalized == "fw");
    }

    #[test]
    fn custom_values_come_from_extra_and_can_be_filtered() {
        let column = DisplayColumn {
            key: "Spool".into(),
            label: "Spool".into(),
            canonical: None,
        };
        let mut row = row_with("Remark", "");
        row.extra = Some(serde_json::json!({"Spool": "SP-02"}));
        let mut filters = BTreeMap::new();
        filters.insert(
            column.key.clone(),
            ColumnFilter {
                values: Some(BTreeSet::from([filter_value("sp-02")])),
                ..Default::default()
            },
        );
        let rows = vec![row];
        assert_eq!(
            filter_rows(&rows, std::slice::from_ref(&column), "", &filters).len(),
            1
        );
        assert_eq!(
            filter_rows(
                &rows,
                std::slice::from_ref(&column),
                "sp-02",
                &BTreeMap::new()
            )
            .len(),
            1
        );
    }

    #[test]
    fn filters_are_combined_with_and_and_keep_an_empty_result() {
        let rows = vec![row_with("WeldType", "BW"), row_with("WeldType", "FW")];
        let column = DisplayColumn {
            key: "WeldType".into(),
            label: "Type".into(),
            canonical: Some(CanonicalField::WeldType),
        };
        let mut filters = BTreeMap::new();
        filters.insert(
            column.key.clone(),
            ColumnFilter {
                values: Some(BTreeSet::from([filter_value("fw")])),
                ..Default::default()
            },
        );
        filters.insert(
            "JointNo".into(),
            ColumnFilter {
                values: Some(BTreeSet::from([filter_value("j-99")])),
                ..Default::default()
            },
        );
        let columns = default_columns();
        assert!(filter_rows(&rows, &columns, "", &filters).is_empty());
        assert_eq!(active_filter_count(&filters), 2);
    }

    #[test]
    fn numeric_values_sort_numerically_before_falling_back_to_text() {
        let column = DisplayColumn {
            key: "RTPercent".into(),
            label: "RT %".into(),
            canonical: Some(CanonicalField::RtPercent),
        };
        let mut rows = vec![row_with("RTPercent", "10"), row_with("RTPercent", "2")];
        let values = distinct_values(&rows, &default_columns(), &column, &BTreeMap::new(), "");
        assert_eq!(values[0].label, "2");
        assert_eq!(values[1].label, "10");
        rows.push(row_with("RTPercent", "A"));
        let values = distinct_values(&rows, &default_columns(), &column, &BTreeMap::new(), "");
        assert_eq!(values[2].label, "A");
    }

    fn row_with(field: &str, value: &str) -> WeldMapRowDto {
        let mut row: WeldMapRowDto = serde_json::from_value(serde_json::json!({
            "id": 1,
            "batchId": 1,
            "projectCode": "P",
            "facilityCode": "",
            "priority": "",
            "afcDrawingNo": "",
            "afcSheet": "",
            "afcRev": "",
            "weldMapDrawingNo": "DWG",
            "wmSheet": "",
            "wmRev": "",
            "pieceMarkNo": "",
            "pieceDescription": "",
            "pieceMat": "",
            "partCat": "",
            "pieceMarkNo02": "",
            "pieceDescriptionNo02": "",
            "piece2Mat": "",
            "piece2Cat": "",
            "inspectionLevel": "",
            "structuralCategory": "",
            "jointNo": "J-01",
            "weldType": "",
            "cat": "",
            "catcal": "",
            "utlamPercent": "",
            "utPercent": "",
            "mtPercent": "",
            "rtPercent": "",
            "ptPercent": "",
            "pautPercent": "",
            "lengthWeld": "",
            "thicknessWeld": "",
            "wpsNo": "",
            "remark": "",
            "fabricationType": "",
            "extra": {},
            "createdAt": "2026-11-27T00:00:00Z"
        }))
        .unwrap();
        CanonicalField::from_name(field)
            .unwrap()
            .set_for_test(&mut row, value);
        row
    }
}
