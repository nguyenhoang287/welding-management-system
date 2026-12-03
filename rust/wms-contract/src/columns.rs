//! The customer-facing column catalogue for QC Data Control.
//!
//! <para>The two workbooks the customer signs — Data Control.xlsx (104
//! columns) and Weld Summary.xlsx (36 columns) — are a contract, not a
//! preference: the header text, order and width are part of the deliverable.
//! This module is the one copy of that contract, shared by the desktop grid and
//! the XLSX writer, so a screen and an export cannot drift apart.</para>
//!
//! <para>`key` is the stable machine name (also the JSON field the desktop
//! edits); `header` is the exact text in the customer workbook. Do not
//! "tidy" a header here: `UT Report No` without a dot and `PAUTReportNo`
//! without spaces are deliberate copies of the template.</para>

/// One column of a customer workbook.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColumnSpec {
    /// Stable machine key; also the JSON field name used by the desktop.
    pub key: &'static str,
    /// Exact header text in the customer workbook.
    pub header: &'static str,
    /// Group band above the header in the desktop grid.
    pub group: &'static str,
    /// Excel column width; the grid multiplies it by its px-per-unit factor.
    pub width: f32,
}

pub const DATA_CONTROL_COLUMNS: [ColumnSpec; 104] = [
    ColumnSpec {
        key: "isSubcontractor",
        header: "IsSubContractor",
        group: "Identification",
        width: 17.9,
    },
    ColumnSpec {
        key: "facility",
        header: "Facility",
        group: "Identification",
        width: 17.4,
    },
    ColumnSpec {
        key: "drawingNo",
        header: "Drawing No.",
        group: "Identification",
        width: 30.6,
    },
    ColumnSpec {
        key: "jointNo",
        header: "Joint No.",
        group: "Identification",
        width: 11.1,
    },
    ColumnSpec {
        key: "weldType",
        header: "Weld Type",
        group: "Identification",
        width: 12.6,
    },
    ColumnSpec {
        key: "weldCategory",
        header: "Weld Category",
        group: "Identification",
        width: 16.4,
    },
    ColumnSpec {
        key: "revNo",
        header: "Rev.No",
        group: "Identification",
        width: 9.7,
    },
    ColumnSpec {
        key: "sheet",
        header: "Sheet",
        group: "Identification",
        width: 8.1,
    },
    ColumnSpec {
        key: "location",
        header: "Location",
        group: "Identification",
        width: 10.9,
    },
    ColumnSpec {
        key: "drawingLocation",
        header: "DrawingLocation",
        group: "Identification",
        width: 53.7,
    },
    ColumnSpec {
        key: "weldPosition",
        header: "Weld Position",
        group: "Identification",
        width: 15.7,
    },
    ColumnSpec {
        key: "wpsNo",
        header: "WPS No.",
        group: "Identification",
        width: 16.0,
    },
    ColumnSpec {
        key: "lamRate",
        header: "LAMRate",
        group: "NDT requirements",
        width: 11.3,
    },
    ColumnSpec {
        key: "utPercent",
        header: "%UT",
        group: "NDT requirements",
        width: 7.0,
    },
    ColumnSpec {
        key: "pautPercent",
        header: "%PAUT",
        group: "NDT requirements",
        width: 9.6,
    },
    ColumnSpec {
        key: "rtPercent",
        header: "%RT",
        group: "NDT requirements",
        width: 6.9,
    },
    ColumnSpec {
        key: "mtPercent",
        header: "%MT",
        group: "NDT requirements",
        width: 7.6,
    },
    ColumnSpec {
        key: "ptPercent",
        header: "%PT",
        group: "NDT requirements",
        width: 6.9,
    },
    ColumnSpec {
        key: "pwhtPercent",
        header: "%PWHT",
        group: "NDT requirements",
        width: 10.3,
    },
    ColumnSpec {
        key: "ndtByLength",
        header: "NDTByLength",
        group: "NDT requirements",
        width: 15.4,
    },
    ColumnSpec {
        key: "size",
        header: "Size",
        group: "Geometry & material",
        width: 6.6,
    },
    ColumnSpec {
        key: "length",
        header: "Length",
        group: "Geometry & material",
        width: 9.1,
    },
    ColumnSpec {
        key: "lengthNdt",
        header: "LengthNDT",
        group: "Geometry & material",
        width: 13.0,
    },
    ColumnSpec {
        key: "thick",
        header: "Thick",
        group: "Geometry & material",
        width: 7.7,
    },
    ColumnSpec {
        key: "lamThicknessMm",
        header: "LamThickness_mm",
        group: "Geometry & material",
        width: 20.4,
    },
    ColumnSpec {
        key: "consumableLotNo",
        header: "WeldingConsumableLotNo",
        group: "Geometry & material",
        width: 27.3,
    },
    ColumnSpec {
        key: "welderId",
        header: "Welder ID",
        group: "Geometry & material",
        width: 31.9,
    },
    ColumnSpec {
        key: "defectId",
        header: "Defect ID",
        group: "Defect",
        width: 16.1,
    },
    ColumnSpec {
        key: "defectLengthSize",
        header: "Defect Length",
        group: "Defect",
        width: 15.6,
    },
    ColumnSpec {
        key: "defectLength",
        header: "Defect Length",
        group: "Defect",
        width: 13.0,
    },
    ColumnSpec {
        key: "defectType",
        header: "Type of Defect",
        group: "Defect",
        width: 16.0,
    },
    ColumnSpec {
        key: "defectTypeLength",
        header: "Length of Defect Type",
        group: "Defect",
        width: 22.6,
    },
    ColumnSpec {
        key: "defectLocation",
        header: "Defect location",
        group: "Defect",
        width: 16.6,
    },
    ColumnSpec {
        key: "fitUpRequestNo",
        header: "Fit-Up Request No.",
        group: "Fit-up",
        width: 25.6,
    },
    ColumnSpec {
        key: "fitUpRequestDate",
        header: "Fit Up Request Date",
        group: "Fit-up",
        width: 21.0,
    },
    ColumnSpec {
        key: "fitUpRemark",
        header: "Fit-Up Remark",
        group: "Fit-up",
        width: 16.0,
    },
    ColumnSpec {
        key: "fitUpReportNo",
        header: "Fit-Up Report No.",
        group: "Fit-up",
        width: 18.7,
    },
    ColumnSpec {
        key: "fitUpReportDate",
        header: "Fit-Up Report Date",
        group: "Fit-up",
        width: 20.0,
    },
    ColumnSpec {
        key: "fitUpResult",
        header: "Fit-up Result",
        group: "Fit-up",
        width: 14.3,
    },
    ColumnSpec {
        key: "pieceNo1",
        header: "Piece No.1",
        group: "Pieces",
        width: 18.6,
    },
    ColumnSpec {
        key: "pieceDescription1",
        header: "Description 1",
        group: "Pieces",
        width: 38.3,
    },
    ColumnSpec {
        key: "pieceNo2",
        header: "Piece No.2",
        group: "Pieces",
        width: 18.6,
    },
    ColumnSpec {
        key: "pieceDescription2",
        header: "Description 2",
        group: "Pieces",
        width: 28.6,
    },
    ColumnSpec {
        key: "visualRequestNo",
        header: "Visual Request No.",
        group: "Visual",
        width: 24.7,
    },
    ColumnSpec {
        key: "visualRequestDate",
        header: "Visual Request Date",
        group: "Visual",
        width: 21.0,
    },
    ColumnSpec {
        key: "weldingCompletedDate",
        header: "Welding Completed Date",
        group: "Visual",
        width: 25.7,
    },
    ColumnSpec {
        key: "visualReportNo",
        header: "Visual Report No.",
        group: "Visual",
        width: 18.6,
    },
    ColumnSpec {
        key: "visualReportDate",
        header: "Visual Report Date",
        group: "Visual",
        width: 19.9,
    },
    ColumnSpec {
        key: "visualResult",
        header: "Visual Result",
        group: "Visual",
        width: 14.3,
    },
    ColumnSpec {
        key: "visualInspector",
        header: "VisualInspectName",
        group: "Visual",
        width: 20.4,
    },
    ColumnSpec {
        key: "visualRemark",
        header: "Visual Remark",
        group: "Visual",
        width: 38.1,
    },
    ColumnSpec {
        key: "traceabilityReportNo",
        header: "Traceability Report No.",
        group: "Traceability / IRN",
        width: 23.6,
    },
    ColumnSpec {
        key: "irnReportNo",
        header: "IRN Report No.",
        group: "Traceability / IRN",
        width: 25.9,
    },
    ColumnSpec {
        key: "irnReportDate",
        header: "IRN Report Date",
        group: "Traceability / IRN",
        width: 17.6,
    },
    ColumnSpec {
        key: "qcTime",
        header: "QCTime",
        group: "Traceability / IRN",
        width: 10.3,
    },
    ColumnSpec {
        key: "qcDate",
        header: "QCDate",
        group: "Traceability / IRN",
        width: 10.1,
    },
    ColumnSpec {
        key: "lamFlag",
        header: "LAM",
        group: "NDT flags",
        width: 7.1,
    },
    ColumnSpec {
        key: "utFlag",
        header: "UT",
        group: "NDT flags",
        width: 5.6,
    },
    ColumnSpec {
        key: "pautFlag",
        header: "PAUT",
        group: "NDT flags",
        width: 7.9,
    },
    ColumnSpec {
        key: "rtFlag",
        header: "RT",
        group: "NDT flags",
        width: 5.4,
    },
    ColumnSpec {
        key: "mtFlag",
        header: "MT",
        group: "NDT flags",
        width: 6.1,
    },
    ColumnSpec {
        key: "ptFlag",
        header: "PT",
        group: "NDT flags",
        width: 5.4,
    },
    ColumnSpec {
        key: "mtagFlag",
        header: "MT (AG)",
        group: "NDT flags",
        width: 10.4,
    },
    ColumnSpec {
        key: "ndtRequested",
        header: "NDT Rq",
        group: "NDT flags",
        width: 9.9,
    },
    ColumnSpec {
        key: "qcVisualRemark",
        header: "QC Visual Remark",
        group: "NDT flags",
        width: 18.9,
    },
    ColumnSpec {
        key: "ndtRequestNo",
        header: "NDT Request No.",
        group: "NDT request",
        width: 29.3,
    },
    ColumnSpec {
        key: "ndtRequestDate",
        header: "NDT Request Date",
        group: "NDT request",
        width: 19.3,
    },
    ColumnSpec {
        key: "ndtRemark",
        header: "NDT Remark",
        group: "NDT request",
        width: 14.1,
    },
    ColumnSpec {
        key: "utReportNo",
        header: "UT Report No",
        group: "NDT results",
        width: 30.1,
    },
    ColumnSpec {
        key: "utResult",
        header: "UT Result",
        group: "NDT results",
        width: 11.6,
    },
    ColumnSpec {
        key: "utReportDate",
        header: "UT Report Date",
        group: "NDT results",
        width: 16.9,
    },
    ColumnSpec {
        key: "utEntryDate",
        header: "UT Entry Date",
        group: "NDT results",
        width: 15.6,
    },
    ColumnSpec {
        key: "pautReportNo",
        header: "PAUTReportNo",
        group: "NDT results",
        width: 16.7,
    },
    ColumnSpec {
        key: "pautResult",
        header: "PAUTResult",
        group: "NDT results",
        width: 13.4,
    },
    ColumnSpec {
        key: "pautReportDate",
        header: "PAUTReportDate",
        group: "NDT results",
        width: 18.3,
    },
    ColumnSpec {
        key: "rtReportNo",
        header: "RT Report No.",
        group: "NDT results",
        width: 15.7,
    },
    ColumnSpec {
        key: "rtResult",
        header: "RT Result",
        group: "NDT results",
        width: 11.4,
    },
    ColumnSpec {
        key: "rtReportDate",
        header: "RT Report Date",
        group: "NDT results",
        width: 16.7,
    },
    ColumnSpec {
        key: "mtReportNo",
        header: "MT Report No",
        group: "NDT results",
        width: 28.6,
    },
    ColumnSpec {
        key: "mtResult",
        header: "MT Result",
        group: "NDT results",
        width: 12.1,
    },
    ColumnSpec {
        key: "mtReportDate",
        header: "MT Report Date",
        group: "NDT results",
        width: 17.4,
    },
    ColumnSpec {
        key: "ptReportNo",
        header: "PT Report No.",
        group: "NDT results",
        width: 15.7,
    },
    ColumnSpec {
        key: "ptResult",
        header: "PT Result",
        group: "NDT results",
        width: 11.4,
    },
    ColumnSpec {
        key: "ptReportDate",
        header: "PT Report Date",
        group: "NDT results",
        width: 16.7,
    },
    ColumnSpec {
        key: "summaryReportNo",
        header: "Summary Report No.",
        group: "Summary / hardness",
        width: 25.7,
    },
    ColumnSpec {
        key: "summaryReportDate",
        header: "Summary Report Date",
        group: "Summary / hardness",
        width: 23.1,
    },
    ColumnSpec {
        key: "summaryRemark",
        header: "Summary Remark",
        group: "Summary / hardness",
        width: 19.1,
    },
    ColumnSpec {
        key: "hardnessReportNo",
        header: "Hardness Test Report No.",
        group: "Summary / hardness",
        width: 26.1,
    },
    ColumnSpec {
        key: "mtagReportNo",
        header: "MTAGReportNo",
        group: "MT (AG)",
        width: 17.4,
    },
    ColumnSpec {
        key: "mtagResult",
        header: "MT (AG) Result",
        group: "MT (AG)",
        width: 16.4,
    },
    ColumnSpec {
        key: "mtagReportDate",
        header: "MT (AG) Report Date",
        group: "MT (AG)",
        width: 21.7,
    },
    ColumnSpec {
        key: "laminationRequestNo",
        header: "LaminationTestRequestNo",
        group: "Lamination",
        width: 27.0,
    },
    ColumnSpec {
        key: "laminationRequestDate",
        header: "LaminationTestRequestDate",
        group: "Lamination",
        width: 28.6,
    },
    ColumnSpec {
        key: "laminationReportNo",
        header: "Lamination Test Report No.",
        group: "Lamination",
        width: 27.7,
    },
    ColumnSpec {
        key: "laminationReportDate",
        header: "Lamination Test Report Date",
        group: "Lamination",
        width: 28.7,
    },
    ColumnSpec {
        key: "laminationResult",
        header: "LaminationTestResult",
        group: "Lamination",
        width: 22.6,
    },
    ColumnSpec {
        key: "ndtTechnician",
        header: "NDT Technician",
        group: "Admin",
        width: 16.9,
    },
    ColumnSpec {
        key: "status",
        header: "Status",
        group: "Admin",
        width: 13.4,
    },
    ColumnSpec {
        key: "errorInfo",
        header: "Error Info.",
        group: "Admin",
        width: 12.3,
    },
    ColumnSpec {
        key: "errorStatus",
        header: "Error Status",
        group: "Admin",
        width: 13.7,
    },
    ColumnSpec {
        key: "modifiedDate",
        header: "Modified Date",
        group: "Admin",
        width: 16.0,
    },
    ColumnSpec {
        key: "modifiedBy",
        header: "Modified by User",
        group: "Admin",
        width: 18.4,
    },
    ColumnSpec {
        key: "deck",
        header: "Deck",
        group: "Admin",
        width: 7.4,
    },
    ColumnSpec {
        key: "subDeck",
        header: "SubDeck",
        group: "Admin",
        width: 11.0,
    },
];

pub const WELD_SUMMARY_COLUMNS: [ColumnSpec; 36] = [
    ColumnSpec {
        key: "drawingNo",
        header: "Drawing No",
        group: "Identification",
        width: 30.5,
    },
    ColumnSpec {
        key: "revNo",
        header: "Rev.No",
        group: "Identification",
        width: 9.7,
    },
    ColumnSpec {
        key: "sheet",
        header: "Sheet",
        group: "Identification",
        width: 8.1,
    },
    ColumnSpec {
        key: "location",
        header: "Location",
        group: "Identification",
        width: 10.8,
    },
    ColumnSpec {
        key: "jointNo",
        header: "Joint No.",
        group: "Identification",
        width: 11.1,
    },
    ColumnSpec {
        key: "weldType",
        header: "Weld Type",
        group: "Identification",
        width: 12.5,
    },
    ColumnSpec {
        key: "weldPosition",
        header: "Weld Position",
        group: "Identification",
        width: 15.7,
    },
    ColumnSpec {
        key: "fitUpReportNo",
        header: "Fit-Up Report No.",
        group: "Fit-up",
        width: 18.7,
    },
    ColumnSpec {
        key: "fitUpReportDate",
        header: "Fit-Up Report Date",
        group: "Fit-up",
        width: 20.0,
    },
    ColumnSpec {
        key: "visualReportNo",
        header: "Visual Report No.",
        group: "Visual",
        width: 18.5,
    },
    ColumnSpec {
        key: "visualReportDate",
        header: "Visual Report Date",
        group: "Visual",
        width: 19.8,
    },
    ColumnSpec {
        key: "utReportNo",
        header: "UT Report No",
        group: "UT",
        width: 30.1,
    },
    ColumnSpec {
        key: "utResult",
        header: "UT Result",
        group: "UT",
        width: 11.5,
    },
    ColumnSpec {
        key: "utReportDate",
        header: "UT Report Date",
        group: "UT",
        width: 16.8,
    },
    ColumnSpec {
        key: "pautReportNo",
        header: "PAUTReportNo",
        group: "PAUT",
        width: 16.7,
    },
    ColumnSpec {
        key: "pautResult",
        header: "PAUTResult",
        group: "PAUT",
        width: 13.5,
    },
    ColumnSpec {
        key: "pautReportDate",
        header: "PAUTReportDate",
        group: "PAUT",
        width: 18.3,
    },
    ColumnSpec {
        key: "rtReportNo",
        header: "RT Report No",
        group: "RT",
        width: 15.1,
    },
    ColumnSpec {
        key: "rtResult",
        header: "RT Result",
        group: "RT",
        width: 11.5,
    },
    ColumnSpec {
        key: "rtReportDate",
        header: "RT Report Date",
        group: "RT",
        width: 16.7,
    },
    ColumnSpec {
        key: "mtReportNo",
        header: "MT Report No",
        group: "MT",
        width: 28.5,
    },
    ColumnSpec {
        key: "mtResult",
        header: "MT Result",
        group: "MT",
        width: 12.1,
    },
    ColumnSpec {
        key: "mtReportDate",
        header: "MT Report Date",
        group: "MT",
        width: 17.5,
    },
    ColumnSpec {
        key: "ptReportNo",
        header: "PT Report No",
        group: "PT",
        width: 15.1,
    },
    ColumnSpec {
        key: "ptResult",
        header: "PT Result",
        group: "PT",
        width: 11.5,
    },
    ColumnSpec {
        key: "ptReportDate",
        header: "PT Report Date",
        group: "PT",
        width: 16.7,
    },
    ColumnSpec {
        key: "mtagReportNo",
        header: "MTAGReportNo",
        group: "MT (AG)",
        width: 17.5,
    },
    ColumnSpec {
        key: "mtagResult",
        header: "MT (AG) Result",
        group: "MT (AG)",
        width: 16.5,
    },
    ColumnSpec {
        key: "mtagReportDate",
        header: "MT (AG) Report Date",
        group: "MT (AG)",
        width: 21.7,
    },
    ColumnSpec {
        key: "traceabilityReportNo",
        header: "Traceability Report No.",
        group: "Reports",
        width: 23.5,
    },
    ColumnSpec {
        key: "summaryReportNo",
        header: "Summary Report No.",
        group: "Reports",
        width: 25.7,
    },
    ColumnSpec {
        key: "summaryReportDate",
        header: "Summary Report Date",
        group: "Reports",
        width: 23.1,
    },
    ColumnSpec {
        key: "ndtTechnician",
        header: "NDT Technician",
        group: "Admin",
        width: 16.8,
    },
    ColumnSpec {
        key: "status",
        header: "Status",
        group: "Admin",
        width: 13.5,
    },
    ColumnSpec {
        key: "errorInfo",
        header: "Error Info.",
        group: "Admin",
        width: 12.3,
    },
    ColumnSpec {
        key: "errorStatus",
        header: "Error Status",
        group: "Admin",
        width: 13.7,
    },
];
/// Exact customer workbook: Fit-up Report.xlsx sheet DATA. Group labels are kept in the
/// catalogue for traceability but the desktop grid never renders them.
pub const FIT_UP_REPORT_COLUMNS: [ColumnSpec; 21] = [
    ColumnSpec {
        key: "dupCopy",
        header: "Dup/Copy",
        group: "Identity",
        width: 12.4,
    },
    ColumnSpec {
        key: "drawingNo",
        header: "Drawing No",
        group: "Identity",
        width: 30.6,
    },
    ColumnSpec {
        key: "revNo",
        header: "Rev.No",
        group: "Identity",
        width: 9.7,
    },
    ColumnSpec {
        key: "sheet",
        header: "Sheet",
        group: "Identity",
        width: 8.1,
    },
    ColumnSpec {
        key: "jointNo",
        header: "Joint No.",
        group: "Identity",
        width: 11.1,
    },
    ColumnSpec {
        key: "weldType",
        header: "Weld Type",
        group: "Identity",
        width: 12.6,
    },
    ColumnSpec {
        key: "weldPosition",
        header: "Weld Position",
        group: "Identity",
        width: 15.7,
    },
    ColumnSpec {
        key: "pieceDescription1",
        header: "Description 1",
        group: "Pieces",
        width: 38.3,
    },
    ColumnSpec {
        key: "pieceNo1",
        header: "Piece No.1",
        group: "Pieces",
        width: 18.6,
    },
    ColumnSpec {
        key: "pieceDescription2",
        header: "Description 2",
        group: "Pieces",
        width: 28.6,
    },
    ColumnSpec {
        key: "pieceNo2",
        header: "Piece No.2",
        group: "Pieces",
        width: 18.6,
    },
    ColumnSpec {
        key: "fitUpRequestNo",
        header: "Fit-Up Request No.",
        group: "Fit-up",
        width: 25.6,
    },
    ColumnSpec {
        key: "fitUpReportNo",
        header: "Fit-Up Report No.",
        group: "Fit-up",
        width: 18.7,
    },
    ColumnSpec {
        key: "fitUpReportDate",
        header: "Fit-Up Report Date",
        group: "Fit-up",
        width: 20.0,
    },
    ColumnSpec {
        key: "fitUpAcc",
        header: "Fit-Up ACC",
        group: "Fit-up",
        width: 12.6,
    },
    ColumnSpec {
        key: "fitUpRemark",
        header: "Fit-Up Remark",
        group: "Fit-up",
        width: 16.0,
    },
    ColumnSpec {
        key: "ndtTechnician",
        header: "NDT Technician",
        group: "Admin",
        width: 16.9,
    },
    ColumnSpec {
        key: "status",
        header: "Status",
        group: "Admin",
        width: 13.4,
    },
    ColumnSpec {
        key: "errorStatus",
        header: "Error Status",
        group: "Admin",
        width: 13.7,
    },
    ColumnSpec {
        key: "errorInfo",
        header: "Error Info.",
        group: "Admin",
        width: 12.3,
    },
    ColumnSpec {
        key: "mtagReportNo",
        header: "MTAGReportNo",
        group: "Admin",
        width: 17.4,
    },
];
/// Exact customer workbook: Visual Report.xlsx sheet DATA. Group labels are kept in the
/// catalogue for traceability but the desktop grid never renders them.
pub const VISUAL_REPORT_COLUMNS: [ColumnSpec; 31] = [
    ColumnSpec {
        key: "drawingNo",
        header: "Drawing No",
        group: "Identity",
        width: 30.6,
    },
    ColumnSpec {
        key: "sheet",
        header: "Sheet",
        group: "Identity",
        width: 8.1,
    },
    ColumnSpec {
        key: "revNo",
        header: "Rev.No",
        group: "Identity",
        width: 9.7,
    },
    ColumnSpec {
        key: "jointNo",
        header: "Joint No.",
        group: "Identity",
        width: 11.1,
    },
    ColumnSpec {
        key: "weldType",
        header: "Weld Type",
        group: "Identity",
        width: 12.6,
    },
    ColumnSpec {
        key: "weldPosition",
        header: "Weld Position",
        group: "Identity",
        width: 15.7,
    },
    ColumnSpec {
        key: "size",
        header: "Size",
        group: "Geometry",
        width: 6.6,
    },
    ColumnSpec {
        key: "length",
        header: "Length",
        group: "Geometry",
        width: 9.1,
    },
    ColumnSpec {
        key: "thick",
        header: "Thick",
        group: "Geometry",
        width: 7.7,
    },
    ColumnSpec {
        key: "welderId",
        header: "Welder ID",
        group: "Geometry",
        width: 31.9,
    },
    ColumnSpec {
        key: "wpsNo",
        header: "WPS No.",
        group: "Geometry",
        width: 16.0,
    },
    ColumnSpec {
        key: "utRate",
        header: "UTRate",
        group: "NDT requirements",
        width: 9.7,
    },
    ColumnSpec {
        key: "pautPercent",
        header: "%PAUT",
        group: "NDT requirements",
        width: 9.6,
    },
    ColumnSpec {
        key: "rtRate",
        header: "RTRate",
        group: "NDT requirements",
        width: 10.3,
    },
    ColumnSpec {
        key: "mtRate",
        header: "MTRate",
        group: "NDT requirements",
        width: 10.3,
    },
    ColumnSpec {
        key: "utFlag",
        header: "UT",
        group: "NDT flags",
        width: 5.6,
    },
    ColumnSpec {
        key: "pautFlag",
        header: "PAUT",
        group: "NDT flags",
        width: 7.9,
    },
    ColumnSpec {
        key: "rtFlag",
        header: "RT",
        group: "NDT flags",
        width: 5.4,
    },
    ColumnSpec {
        key: "mtFlag",
        header: "MT",
        group: "NDT flags",
        width: 6.1,
    },
    ColumnSpec {
        key: "weldingCompletedDate",
        header: "Welding Completed Date",
        group: "Visual",
        width: 25.7,
    },
    ColumnSpec {
        key: "visualRequestNo",
        header: "Visual Request No.",
        group: "Visual",
        width: 24.7,
    },
    ColumnSpec {
        key: "visualReportNo",
        header: "Visual Report No.",
        group: "Visual",
        width: 18.6,
    },
    ColumnSpec {
        key: "visualReportDate",
        header: "Visual Report Date",
        group: "Visual",
        width: 19.9,
    },
    ColumnSpec {
        key: "visualAcc",
        header: "Visual ACC",
        group: "Visual",
        width: 12.4,
    },
    ColumnSpec {
        key: "visualRemark",
        header: "Visual Remark",
        group: "Visual",
        width: 38.1,
    },
    ColumnSpec {
        key: "qcTime",
        header: "QCTime",
        group: "Admin",
        width: 10.3,
    },
    ColumnSpec {
        key: "qcDate",
        header: "QCDate",
        group: "Admin",
        width: 10.1,
    },
    ColumnSpec {
        key: "ndtTechnician",
        header: "NDT Technician",
        group: "Admin",
        width: 16.9,
    },
    ColumnSpec {
        key: "status",
        header: "Status",
        group: "Admin",
        width: 13.4,
    },
    ColumnSpec {
        key: "errorInfo",
        header: "Error Info.",
        group: "Admin",
        width: 12.3,
    },
    ColumnSpec {
        key: "mtagReportNo",
        header: "MTAGReportNo",
        group: "Admin",
        width: 17.4,
    },
];
/// Exact customer workbook: NDT Request.xlsx sheet DATA. Group labels are kept in the
/// catalogue for traceability but the desktop grid never renders them.
pub const NDT_REQUEST_COLUMNS: [ColumnSpec; 23] = [
    ColumnSpec {
        key: "drawingNo",
        header: "Drawing No",
        group: "Identity",
        width: 30.6,
    },
    ColumnSpec {
        key: "revNo",
        header: "Rev.No",
        group: "Identity",
        width: 9.7,
    },
    ColumnSpec {
        key: "sheet",
        header: "Sheet",
        group: "Identity",
        width: 8.1,
    },
    ColumnSpec {
        key: "weldType",
        header: "Weld Type",
        group: "Identity",
        width: 12.6,
    },
    ColumnSpec {
        key: "weldPosition",
        header: "Weld Position",
        group: "Identity",
        width: 15.7,
    },
    ColumnSpec {
        key: "jointNo",
        header: "Joint No.",
        group: "Identity",
        width: 11.1,
    },
    ColumnSpec {
        key: "ndtReportNo",
        header: "NDT Report No.",
        group: "NDT results",
        width: 29.3,
    },
    ColumnSpec {
        key: "ndtReportDate",
        header: "NDT Report Date",
        group: "NDT results",
        width: 18.1,
    },
    ColumnSpec {
        key: "ndtRemark",
        header: "NDT Remark",
        group: "NDT results",
        width: 14.1,
    },
    ColumnSpec {
        key: "ndtRequested",
        header: "NDT Rq",
        group: "NDT results",
        width: 9.9,
    },
    ColumnSpec {
        key: "utFlag",
        header: "UT",
        group: "NDT results",
        width: 5.6,
    },
    ColumnSpec {
        key: "pautFlag",
        header: "PAUT",
        group: "NDT results",
        width: 7.9,
    },
    ColumnSpec {
        key: "rtFlag",
        header: "RT",
        group: "NDT results",
        width: 5.4,
    },
    ColumnSpec {
        key: "mtFlag",
        header: "MT",
        group: "NDT results",
        width: 6.1,
    },
    ColumnSpec {
        key: "utPercent",
        header: "%UT",
        group: "NDT results",
        width: 7.0,
    },
    ColumnSpec {
        key: "pautPercent",
        header: "%PAUT",
        group: "NDT results",
        width: 9.6,
    },
    ColumnSpec {
        key: "rtPercent",
        header: "%RT",
        group: "NDT results",
        width: 6.9,
    },
    ColumnSpec {
        key: "mtPercent",
        header: "%MT",
        group: "NDT results",
        width: 7.6,
    },
    ColumnSpec {
        key: "ndtTechnician",
        header: "NDT Technician",
        group: "Admin",
        width: 16.9,
    },
    ColumnSpec {
        key: "status",
        header: "Status",
        group: "Admin",
        width: 13.4,
    },
    ColumnSpec {
        key: "errorStatus",
        header: "Error Status",
        group: "Admin",
        width: 13.7,
    },
    ColumnSpec {
        key: "errorInfo",
        header: "Error Info.",
        group: "Admin",
        width: 12.3,
    },
    ColumnSpec {
        key: "mtagReportNo",
        header: "MTAGReportNo",
        group: "Admin",
        width: 17.4,
    },
];
#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn keys_are_unique(columns: &[ColumnSpec]) {
        let mut seen = BTreeSet::new();
        for column in columns {
            assert!(seen.insert(column.key), "duplicate key: {}", column.key);
            assert!(
                !column.header.trim().is_empty(),
                "blank header: {}",
                column.key
            );
            assert!(
                !column.group.trim().is_empty(),
                "blank group: {}",
                column.key
            );
            assert!(column.width > 0.0, "zero width: {}", column.key);
        }
    }

    #[test]
    fn data_control_matches_the_customer_template() {
        assert_eq!(DATA_CONTROL_COLUMNS.len(), 104);
        keys_are_unique(&DATA_CONTROL_COLUMNS);
        assert_eq!(DATA_CONTROL_COLUMNS[0].header, "IsSubContractor");
        assert_eq!(DATA_CONTROL_COLUMNS[2].header, "Drawing No.");
        assert_eq!(DATA_CONTROL_COLUMNS[3].header, "Joint No.");
        assert_eq!(DATA_CONTROL_COLUMNS[7].header, "Sheet");
        assert_eq!(DATA_CONTROL_COLUMNS[95].header, "LaminationTestResult");
        assert_eq!(DATA_CONTROL_COLUMNS[103].header, "SubDeck");
    }

    #[test]
    fn weld_summary_matches_the_customer_template() {
        assert_eq!(WELD_SUMMARY_COLUMNS.len(), 36);
        keys_are_unique(&WELD_SUMMARY_COLUMNS);
        assert_eq!(WELD_SUMMARY_COLUMNS[0].header, "Drawing No");
        assert_eq!(WELD_SUMMARY_COLUMNS[7].header, "Fit-Up Report No.");
        assert_eq!(WELD_SUMMARY_COLUMNS[14].header, "PAUTReportNo");
        assert_eq!(WELD_SUMMARY_COLUMNS[26].header, "MTAGReportNo");
        assert_eq!(WELD_SUMMARY_COLUMNS[35].header, "Error Status");
    }

    #[test]
    fn fit_up_report_matches_the_workbook() {
        assert_eq!(FIT_UP_REPORT_COLUMNS.len(), 21);
        keys_are_unique(&FIT_UP_REPORT_COLUMNS);
        assert_eq!(FIT_UP_REPORT_COLUMNS[0].header, "Dup/Copy");
        assert_eq!(FIT_UP_REPORT_COLUMNS[11].header, "Fit-Up Request No.");
        assert_eq!(FIT_UP_REPORT_COLUMNS[14].header, "Fit-Up ACC");
        assert_eq!(FIT_UP_REPORT_COLUMNS[20].header, "MTAGReportNo");
    }

    #[test]
    fn visual_report_matches_the_workbook() {
        assert_eq!(VISUAL_REPORT_COLUMNS.len(), 31);
        keys_are_unique(&VISUAL_REPORT_COLUMNS);
        assert_eq!(VISUAL_REPORT_COLUMNS[0].header, "Drawing No");
        assert_eq!(VISUAL_REPORT_COLUMNS[11].header, "UTRate");
        assert_eq!(VISUAL_REPORT_COLUMNS[23].header, "Visual ACC");
        assert_eq!(VISUAL_REPORT_COLUMNS[30].header, "MTAGReportNo");
    }

    #[test]
    fn ndt_request_matches_the_workbook() {
        assert_eq!(NDT_REQUEST_COLUMNS.len(), 23);
        keys_are_unique(&NDT_REQUEST_COLUMNS);
        assert_eq!(NDT_REQUEST_COLUMNS[0].header, "Drawing No");
        assert_eq!(NDT_REQUEST_COLUMNS[6].header, "NDT Report No.");
        assert_eq!(NDT_REQUEST_COLUMNS[22].header, "MTAGReportNo");
    }

    #[test]
    fn every_qc_grid_has_the_four_identity_columns() {
        for columns in [
            &FIT_UP_REPORT_COLUMNS[..],
            &VISUAL_REPORT_COLUMNS[..],
            &NDT_REQUEST_COLUMNS[..],
            &WELD_SUMMARY_COLUMNS[..],
        ] {
            for key in ["drawingNo", "revNo", "sheet", "jointNo"] {
                assert!(
                    columns.iter().any(|column| column.key == key),
                    "missing frozen key {key}"
                );
            }
        }
    }

    #[test]
    fn data_control_group_bands_cover_the_whole_sheet() {
        let groups: Vec<&str> = DATA_CONTROL_COLUMNS.iter().map(|c| c.group).collect();
        assert_eq!(groups[0], groups[11]);
        assert_ne!(groups[11], groups[12]);
        assert_eq!(groups[103], "Admin");
    }
}
