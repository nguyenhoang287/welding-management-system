//! Registers: the four lists the .NET desktop already has (materials, drawings,
//! welders, certificates).
//!
//! <para>Every write goes through the outbox. That is not a preference — a row
//! typed during a network drop must reach the server later, exactly once, and a
//! direct `POST` would simply lose it. The screens below therefore enqueue, drain,
//! then reload: the server's list is the truth, and an optimistic row for a CREATE
//! would have no id to patch.</para>
//!
//! <para>Edits and deletes carry the `version` the row was read at. A stale version
//! is refused with a 409, and the queue screen turns that into a decision ("keep
//! mine" / "use the server's") rather than an error nobody can act on.</para>
//!
//! <para>The lists are read-only Excel-style sheets, drawn with the same engine
//! as Data Control and the QC workbooks: a frozen identity pane, the same
//! keyboard/selection rules and the same Ctrl+C. Nothing is edited in a cell
//! here — Enter (or a double-click) opens the edit form, which stays the one
//! write path, so the sheet only has to move a selection.</para>

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use dioxus::prelude::*;
use wms_api::{ApiFailure, WmsApi};
use wms_contract::PagedResult;
use wms_contract::columns::ColumnSpec;
use wms_contract::registers::{
    CertificateDto, CreateWelderRequest, DrawingDto, MaterialDto, UpdateWelderRequest, WelderDto,
};
use wms_storage::SqliteStore;
use wms_sync::SyncStore;

use wms_sync::register_write::{PendingRegisterWrite, RegisterTarget};

use crate::grid::{
    self, ActiveCell, ActiveCellInput, CellRef, ROW_HEIGHT, ROW_OVERSCAN, SheetRow, active_at,
    copy_selection, move_selection,
};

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

    fn target(self) -> RegisterTarget {
        match self {
            RegisterKind::Materials => RegisterTarget::Material,
            RegisterKind::Drawings => RegisterTarget::Drawing,
            RegisterKind::Welders => RegisterTarget::Welder,
            RegisterKind::Certificates => RegisterTarget::Certificate,
        }
    }
}

/// What one page holds. The variants stay separate instead of collapsing into a
/// table of strings: the columns differ per register, and a generic row would push
/// the formatting decision into the render layer anyway.
///
/// <para>Each variant carries the server's `PagedResult`, not just `items`: the
/// `total` is the only thing that tells the reader whether the table in front of
/// them is the register or only its first page. The cached body is that same
/// `PagedResult` (the server's own JSON shape), so an offline read still knows the
/// total and cannot present one page as the whole list.</para>
#[derive(Clone)]
enum RegisterPage {
    Materials(PagedResult<MaterialDto>),
    Drawings(PagedResult<DrawingDto>),
    Welders(PagedResult<WelderDto>),
    Certificates(PagedResult<CertificateDto>),
}

impl RegisterPage {
    fn items_len(&self) -> usize {
        match self {
            RegisterPage::Materials(page) => page.items.len(),
            RegisterPage::Drawings(page) => page.items.len(),
            RegisterPage::Welders(page) => page.items.len(),
            RegisterPage::Certificates(page) => page.items.len(),
        }
    }

    /// Rows the server says exist, before paging. NOT the rows on screen.
    fn total(&self) -> i32 {
        match self {
            RegisterPage::Materials(page) => page.total,
            RegisterPage::Drawings(page) => page.total,
            RegisterPage::Welders(page) => page.total,
            RegisterPage::Certificates(page) => page.total,
        }
    }

    fn page_no(&self) -> i32 {
        match self {
            RegisterPage::Materials(page) => page.page,
            RegisterPage::Drawings(page) => page.page,
            RegisterPage::Welders(page) => page.page,
            RegisterPage::Certificates(page) => page.page,
        }
    }

    fn page_size(&self) -> i32 {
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

    /// The cached body: exactly the shape the server answered with. Re-serializing
    /// the typed page is safe because `PagedResult` is the contract's own shape —
    /// a hand-built `Value` would drift from it the day a field is added.
    fn to_cached_bytes(&self) -> Option<Vec<u8>> {
        let bytes = match self {
            RegisterPage::Materials(page) => serde_json::to_vec(page),
            RegisterPage::Drawings(page) => serde_json::to_vec(page),
            RegisterPage::Welders(page) => serde_json::to_vec(page),
            RegisterPage::Certificates(page) => serde_json::to_vec(page),
        };
        bytes.ok()
    }

    fn from_cached_bytes(kind: RegisterKind, body: &[u8]) -> Option<RegisterPage> {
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

/// Borrowed view of one page's rows, so the render layer matches on rows and the
/// paging questions (`total`, `page`) stay on `RegisterPage` alone.
enum RegisterPageItems<'a> {
    Materials(&'a [MaterialDto]),
    Drawings(&'a [DrawingDto]),
    Welders(&'a [WelderDto]),
    Certificates(&'a [CertificateDto]),
}

// ------------------------------------------------------------------ the sheet
//
// One row type for all four registers: the sheet engine only needs a stable key
// and the text of one column, and the edit form needs the id/version it was read
// at. Keeping the DTO out of the row means the sheet never re-renders because a
// field it does not show changed.

/// One line of a register sheet.
#[derive(Clone, PartialEq)]
struct RegisterRow {
    /// `{Kind}:{id}`. The kind is part of the key so a selection cannot survive a
    /// page of another register and point at a different entity with the same id.
    row_key: String,
    /// Column key -> cell text. Every catalogue key is present, blank ones as
    /// "", so a missing key is a projection bug rather than an empty cell.
    values: BTreeMap<&'static str, String>,
    /// What `start_editing` needs: which register, which row, which version.
    edit: Editing,
    /// The two values the edit form starts from (primary, secondary field).
    edit_values: (String, String),
}

impl SheetRow for RegisterRow {
    fn key(&self) -> String {
        self.row_key.clone()
    }

    fn text(&self, column: &str) -> String {
        self.values.get(column).cloned().unwrap_or_default()
    }
}

// The catalogues: `key` is both the header's field name and the lookup key of
// the projection above, so a header can never label another field's text. Widths
// are Excel units (`grid::width_style` turns them into px).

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

/// The visible fields of one register. Same set as the tables this replaced.
fn columns_for(kind: RegisterKind) -> &'static [ColumnSpec] {
    match kind {
        RegisterKind::Materials => &MATERIAL_COLUMNS,
        RegisterKind::Drawings => &DRAWING_COLUMNS,
        RegisterKind::Welders => &WELDER_COLUMNS,
        RegisterKind::Certificates => &CERTIFICATE_COLUMNS,
    }
}

/// Columns pinned to the left while the sheet scrolls. They are the row's
/// identity: a value cell without its heat/number/name is just a word.
fn is_frozen(kind: RegisterKind, key: &str) -> bool {
    match kind {
        RegisterKind::Materials => matches!(key, "heatNo"),
        RegisterKind::Drawings => matches!(key, "number"),
        RegisterKind::Welders => matches!(key, "name"),
        // A certificate is identified by who holds it and by which issuer
        // number it carries: two certificates of one welder differ only there.
        RegisterKind::Certificates => matches!(key, "welderId" | "issuerCertNo"),
    }
}

fn register_row_key(kind: RegisterKind, id: i64) -> String {
    format!("{}:{id}", kind.label())
}

/// Project one loaded page into sheet rows. The page's own variant names the
/// register, so the caller cannot project a welder page under certificate
/// columns by passing the wrong kind.
fn project(page: &RegisterPage) -> Vec<RegisterRow> {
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
        },
        edit_values: (
            row.code.clone(),
            row.issuer_cert_no.clone().unwrap_or_default(),
        ),
    }
}

/// Rows requested per page. The contract's default is 200 as well; stating it
/// here means the cache key and the request can never disagree.
const PAGE_SIZE: i32 = 200;

/// The row a person is editing. Held as its own signal so the form can be drawn in
/// one place instead of four near-identical ones.
#[derive(Clone, PartialEq)]
struct Editing {
    kind: RegisterKind,
    id: i64,
    version: i32,
}

#[component]
pub fn Registers(
    project_code: String,
    /// Which register the sidebar asked for. The sidebar is the only navigation
    /// between registers; the shell keys this component per route, so the value
    /// never changes under a mounted instance.
    #[props(!default)]
    open_on: RegisterKind,
    api: ReadSignal<Arc<WmsApi>>,
    store: ReadSignal<Arc<SqliteStore>>,
    #[props(!default)] on_error: EventHandler<String>,
    #[props(default)] on_notice: EventHandler<String>,
    #[props(default)] on_pop_out: Option<EventHandler<()>>,
) -> Element {
    let pages = use_signal(|| None::<RegisterPage>);
    let mut notice = use_signal(|| None::<String>);
    let loaded = use_signal(|| false);
    let load_error = use_signal(|| None::<String>);
    let mut reload = use_signal(|| 0u32);
    // The page the reader is on. The server's `total` rides with each page, so it
    // needs no signal of its own: one page can never be presented as the register.
    let mut page_no = use_signal(|| 1i32);
    let mut editing = use_signal(|| None::<Editing>);
    let mut editing_primary = use_signal(String::new);
    let mut editing_secondary = use_signal(String::new);
    let mut transferring = use_signal(|| false);
    let export_folder = use_signal(crate::files::ExportFolder::default);

    // Excel-style sheet state, the same signals the QC workbooks and Production
    // keep: one active cell, the fixed corner of a Shift+click range, and the
    // columns the person hid. The draft exists because ActiveCellInput requires
    // one; nothing is edited inline here, so it never changes.
    let mut hidden = use_signal(BTreeSet::<String>::new);
    let mut picker_open = use_signal(|| false);
    let mut active = use_signal(|| None::<ActiveCell>);
    let mut anchor = use_signal(|| None::<CellRef>);
    let draft = use_signal(String::new);
    // Only the rows the viewport can show are rendered (grid::row_window).
    let mut scroll_top = use_signal(|| 0f64);
    let mut viewport_h = use_signal(|| 1000f64);

    // Add-form fields. One set per register keeps the form honest about what each
    // one actually requires; sharing them would let a "new material" arrive with a
    // drawing's fields.
    let mut new_material_heat = use_signal(String::new);
    let mut new_material_grade = use_signal(String::new);
    let mut new_drawing_number = use_signal(String::new);
    let mut new_drawing_rev = use_signal(String::new);
    let mut new_welder_name = use_signal(String::new);
    let mut new_welder_phone = use_signal(String::new);

    // Re-run the register whenever a queued write drains: the server list is the
    // truth, and a created row has no id to patch in optimistically.
    let reload_api = api.read().clone();
    let reload_store = store.read().clone();
    let reload_code = project_code.clone();
    use_effect(move || {
        let _tick = reload();
        load_register(
            open_on,
            reload_code.clone(),
            page_no(),
            reload_api.clone(),
            reload_store.clone(),
            RegisterLoadUi {
                pages,
                notice,
                loaded,
                load_error,
                page_no,
            },
            on_error,
        );
    });

    let current = open_on;

    // The loaded page as sheet rows. A memo so scrolling or moving the selection
    // does not re-project the DTOs, and so the window can read the length without
    // cloning them.
    let sheet_rows = use_memo(move || pages().as_ref().map(project).unwrap_or_default());

    // A reload or a page change can drop the row the active cell points at.
    // Keeping a key that is no longer loaded would make every later arrow key
    // silently do nothing.
    use_effect(move || {
        let present = active().as_ref().is_some_and(|cell| {
            sheet_rows()
                .iter()
                .any(|row| grid::row_key(row) == cell.row)
        });
        if active().is_some() && !present {
            active.set(None);
        }
    });
    // Same for the fixed corner of a Shift+click range: dropping the range is
    // kinder than silently copying a different rectangle.
    use_effect(move || {
        let present = anchor().as_ref().is_some_and(|corner| {
            sheet_rows()
                .iter()
                .any(|row| grid::row_key(row) == corner.row)
        });
        if anchor().is_some() && !present {
            anchor.set(None);
        }
    });

    // A memo, not a plain expression: a scroll event changes `scroll_top` many
    // times per second, and the page must repaint only when the window itself
    // moves to another row.
    let row_window = use_memo(move || {
        grid::row_window(
            scroll_top(),
            viewport_h(),
            sheet_rows.read().len(),
            ROW_HEIGHT,
            ROW_OVERSCAN,
        )
    });

    let columns_now = grid::visible_columns(columns_for(current), &hidden());
    let rows_now = sheet_rows();
    let active_cell = active();
    let active_key = active_cell.as_ref().map(|cell| cell.key.as_str());
    let anchor_cell = anchor();
    let selection = match (&anchor_cell, &active_cell) {
        (Some(corner), Some(focus)) => {
            grid::selection_bounds(corner, focus, &rows_now, &columns_now)
        }
        _ => None,
    };
    let (window_start, window_end) = {
        let (start, end) = row_window();
        // The selected cell must exist even when the viewport has scrolled away
        // from it, or its input disappears from under the keyboard.
        match active_cell.as_ref().and_then(|cell| {
            rows_now
                .iter()
                .position(|row| grid::row_key(row) == cell.row)
        }) {
            Some(index) => (start.min(index), end.max(index + 1)),
            None => (start, end),
        }
    };
    let rows_len = rows_now.len();
    let trailing = ((rows_len.saturating_sub(window_end)) as f64 * ROW_HEIGHT) as i64;
    let frozen_count = columns_now
        .iter()
        .filter(|column| is_frozen(current, column.key))
        .count();
    let scrolling_count = columns_now.len() - frozen_count;
    let cells = CellContext {
        active_cell: active_cell.clone(),
        selection,
        active,
        anchor,
        draft,
    };

    // One keyboard owner for the whole sheet, the same rules as the QC
    // workbooks and Production: arrows move, Tab walks, Home/End jump within the
    // row, Ctrl+C copies the range, Escape clears and Enter opens the edit form.
    // There is no inline edit, so there is no draft to fold before deciding.
    let keyboard = {
        move |event: KeyboardEvent| {
            let all = sheet_rows();
            let columns = grid::visible_columns(columns_for(current), &hidden());
            // With nothing selected yet the first arrow picks the first cell,
            // like a freshly opened Excel sheet.
            let Some(cell) = active() else {
                if matches!(
                    event.key(),
                    Key::ArrowDown | Key::ArrowUp | Key::ArrowRight | Key::ArrowLeft | Key::Tab
                ) {
                    event.prevent_default();
                    if let Some(first) = active_at(&all, &columns, 0, 0, false) {
                        active.set(Some(first));
                    }
                }
                return;
            };
            if event.modifiers().ctrl() {
                if let Key::Character(text) = event.key()
                    && text.eq_ignore_ascii_case("c")
                {
                    event.prevent_default();
                    // A single cell has no range; use the cell itself as both
                    // corners so copy works without a Shift+click.
                    let corner = anchor().unwrap_or(CellRef {
                        row: cell.row.clone(),
                        key: cell.key.clone(),
                    });
                    copy_selection(&all, &columns, &corner, &cell, on_error, on_notice);
                }
                return;
            }
            if event.modifiers().alt() || event.modifiers().meta() {
                return;
            }
            match event.key() {
                Key::Escape => {
                    event.prevent_default();
                    active.set(None);
                    anchor.set(None);
                }
                Key::Enter => {
                    event.prevent_default();
                    if let Some(row) = all.iter().find(|row| grid::row_key(row) == cell.row) {
                        start_editing_row(row, editing, editing_primary, editing_secondary);
                    }
                }
                Key::Tab => {
                    event.prevent_default();
                    // Every column is a valid tab stop on a read-only sheet;
                    // the cursor is the only thing Tab moves.
                    let next = grid::tab_target(
                        &|_| true,
                        &all,
                        &columns,
                        &cell,
                        !event.modifiers().shift(),
                    );
                    if let Some(next) = next {
                        active.set(Some(next));
                    }
                }
                Key::ArrowDown => {
                    event.prevent_default();
                    if let Some(next) = move_selection(&all, &columns, &cell, 1, 0) {
                        active.set(Some(next));
                    }
                }
                Key::ArrowUp => {
                    event.prevent_default();
                    if let Some(next) = move_selection(&all, &columns, &cell, -1, 0) {
                        active.set(Some(next));
                    }
                }
                Key::ArrowLeft => {
                    event.prevent_default();
                    if let Some(next) = move_selection(&all, &columns, &cell, 0, -1) {
                        active.set(Some(next));
                    }
                }
                Key::ArrowRight => {
                    event.prevent_default();
                    if let Some(next) = move_selection(&all, &columns, &cell, 0, 1) {
                        active.set(Some(next));
                    }
                }
                Key::Home => {
                    event.prevent_default();
                    if let Some(row) = all.iter().position(|row| grid::row_key(row) == cell.row)
                        && let Some(next) = active_at(&all, &columns, row, 0, false)
                    {
                        active.set(Some(next));
                    }
                }
                Key::End => {
                    event.prevent_default();
                    if let Some(row) = all.iter().position(|row| grid::row_key(row) == cell.row)
                        && let Some(next) =
                            active_at(&all, &columns, row, columns.len().saturating_sub(1), false)
                    {
                        active.set(Some(next));
                    }
                }
                _ => {}
            }
        }
    };

    rsx! {
        div { class: "dc-page",
            crate::ui::PageHead {
                title: current.label().to_string(),
                sub: Some(format!(
                    "{project_code} · {}",
                    match pages.read().as_ref() {
                        Some(page) => rows_summary(page),
                        None => "no rows loaded".to_string(),
                    }
                )),
                on_pop_out,
                button {
                    class: "btn",
                    "aria-label": "Import .xlsx",
                    disabled: transferring() || current == RegisterKind::Welders,
                    title: if current == RegisterKind::Welders {
                        "The welder roster has no workbook import; add welders one at a time."
                    } else {
                        "Choose an .xlsx workbook to import"
                    },
                    onclick: {
                        let code = project_code.clone();
                        move |_| {
                            if transferring() {
                                return;
                            }
                            let Some(picked) = rfd::FileDialog::new()
                                .add_filter("Excel workbook", &["xlsx"])
                                .set_title("Import a register workbook")
                                .pick_file()
                            else {
                                return;
                            };
                            let Some(target) = import_path(current, &code) else {
                                on_error.call(
                                    "The welder roster has no workbook import; add welders one at a time.".into(),
                                );
                                return;
                            };
                            transferring.set(true);
                            let client = api.read().clone();
                            let local = store.read().clone();
                            let on_error = on_error;
                            spawn(async move {
                                match std::fs::read(&picked) {
                                    Ok(bytes) => {
                                        let name = crate::files::import_file_name(&picked);
                                        match client
                                            .import_file(local.as_ref(), &target, &name, bytes)
                                            .await
                                        {
                                            Ok(report) => notice.set(Some(format!(
                                                "Imported {} row(s): {} created, {} updated.{}",
                                                report.row_count,
                                                report.created,
                                                report.updated,
                                                if report.warnings.is_empty() {
                                                    String::new()
                                                } else {
                                                    format!(" {}", report.warnings.join(" "))
                                                }
                                            ))),
                                            Err(error) => on_error.call(error.to_string()),
                                        }
                                        reload += 1;
                                    }
                                    Err(error) => on_error.call(format!(
                                        "The workbook could not be read: {error}"
                                    )),
                                }
                                transferring.set(false);
                            });
                        }
                    },
                    crate::ui::Icon { name: "download".to_string() }
                }
                button {
                    class: "btn",
                    "aria-label": "Export .xlsx",
                    title: "Export the current register to .xlsx",
                    disabled: transferring(),
                    onclick: {
                        let code = project_code.clone();
                        move |_| {
                            if transferring() {
                                return;
                            }
                            transferring.set(true);
                            let target = export_path(current, &code);
                            crate::files::save_download(
                                api.read().clone(),
                                target,
                                export_folder,
                                transferring,
                                on_notice,
                                on_error,
                            );
                        }
                    },
                    crate::ui::Icon { name: "upload".to_string() }
                }
                button {
                    class: "btn",
                    "aria-label": "Refresh",
                    title: "Refresh",
                    onclick: move |_| reload += 1,
                    crate::ui::Icon { name: "refresh-cw".to_string() }
                }
                button {
                    class: "btn",
                    "aria-label": "Columns",
                    title: "Columns",
                    "aria-expanded": if picker_open() { "true" } else { "false" },
                    onclick: move |_| picker_open.set(!picker_open()),
                    crate::ui::Icon { name: "columns-3".to_string() }
                }
            }

            // Column picker, drawn outside any scrolling box for the reason the
            // UI rules give: a dropdown opened inside `.tbl-wrap` is cut off.
            if picker_open() {
                div { class: "dc-picker-panel",
                    div { class: "dc-picker-head",
                        strong { "Columns" }
                        button {
                            class: "btn ghost sm",
                            onclick: move |_| hidden.set(BTreeSet::new()),
                            "Show all"
                        }
                    }
                    div { class: "dc-picker-grid",
                        for column in columns_for(current).iter() {
                            {
                                let fixed = is_frozen(current, column.key);
                                let checked = fixed || !hidden().contains(column.key);
                                rsx! {
                                    label { key: "{column.key}", class: "dc-pick",
                                        input {
                                            r#type: "checkbox",
                                            checked,
                                            disabled: fixed,
                                            onchange: move |_| {
                                                if fixed { return; }
                                                let mut set = hidden.write();
                                                if !set.remove(column.key) {
                                                    set.insert(column.key.to_string());
                                                    // Hiding the column the keyboard is on would
                                                    // leave the selection pointing at a cell that
                                                    // is no longer drawn.
                                                    if active().as_ref().is_some_and(|cell| cell.key == column.key) {
                                                        active.set(None);
                                                    }
                                                }
                                            }
                                        }
                                        span { "{column.header}" }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            if let Some(message) = notice() {
                div { class: "banner", role: "status",
                    span { class: "dot", "aria-hidden": "true" }
                    span { "{message}" }
                }
            }

            // ------------------------------------------------------------ add form
            div { class: "card",
                header {
                    h2 { "Add a {current.label().to_lowercase().trim_end_matches('s')}" }
                }
                div { class: "card-body",
                    div { style: "display:grid;grid-template-columns:repeat(auto-fit,minmax(180px,1fr));gap:8px",
                        match current {
                            RegisterKind::Materials => rsx! {
                                input {
                                    class: "inp",
                                    placeholder: "Heat no",
                                    value: "{new_material_heat}",
                                    oninput: move |e| new_material_heat.set(e.value()),
                                }
                                input {
                                    class: "inp",
                                    placeholder: "Grade (optional)",
                                    value: "{new_material_grade}",
                                    oninput: move |e| new_material_grade.set(e.value()),
                                }
                                button {
                                    // The screen's one action: the header above
                                    // only offers files and a refresh.
                                    class: "btn primary",
                                    disabled: new_material_heat().trim().is_empty(),
                                    onclick: {
                                        let code = project_code.clone();
                                        move |_| {
                                            let request = wms_contract::registers::CreateMaterialRequest {
                                                heat_no: new_material_heat().trim().to_string(),
                                                mtc_no: None,
                                                description: None,
                                                grade: nonempty(&new_material_grade()),
                                                spec: None,
                                                size: None,
                                                qty: None,
                                                unit: None,
                                                received_date: None,
                                                location: None,
                                            };
                                            enqueue(
                                                api.read().clone(),
                                                store.read().clone(),
                                                PendingRegisterWrite::create(
                                                    RegisterTarget::Material,
                                                    Some(&code),
                                                    None,
                                                    &request,
                                                ),
                                                on_error,
                                                reload,
                                            );
                                            new_material_heat.set(String::new());
                                            new_material_grade.set(String::new());
                                        }
                                    },
                                    "Queue material"
                                }
                            },
                            RegisterKind::Drawings => rsx! {
                                input {
                                    class: "inp",
                                    placeholder: "Drawing number",
                                    value: "{new_drawing_number}",
                                    oninput: move |e| new_drawing_number.set(e.value()),
                                }
                                input {
                                    class: "inp",
                                    placeholder: "Revision",
                                    value: "{new_drawing_rev}",
                                    oninput: move |e| new_drawing_rev.set(e.value()),
                                }
                                button {
                                    class: "btn primary",
                                    disabled: new_drawing_number().trim().is_empty(),
                                    onclick: {
                                        let code = project_code.clone();
                                        move |_| {
                                            let request = wms_contract::registers::CreateDrawingRequest {
                                                number: new_drawing_number().trim().to_string(),
                                                revision: nonempty(&new_drawing_rev()),
                                                title: None,
                                                discipline: None,
                                                status: None,
                                                issue_date: None,
                                                received_date: None,
                                                supersedes_id: None,
                                                notes: None,
                                            };
                                            enqueue(
                                                api.read().clone(),
                                                store.read().clone(),
                                                PendingRegisterWrite::create(
                                                    RegisterTarget::Drawing,
                                                    Some(&code),
                                                    None,
                                                    &request,
                                                ),
                                                on_error,
                                                reload,
                                            );
                                            new_drawing_number.set(String::new());
                                            new_drawing_rev.set(String::new());
                                        }
                                    },
                                    "Queue drawing"
                                }
                            },
                            RegisterKind::Welders => rsx! {
                                input {
                                    class: "inp",
                                    placeholder: "Name",
                                    value: "{new_welder_name}",
                                    oninput: move |e| new_welder_name.set(e.value()),
                                }
                                input {
                                    class: "inp",
                                    placeholder: "Phone (optional)",
                                    value: "{new_welder_phone}",
                                    oninput: move |e| new_welder_phone.set(e.value()),
                                }
                                button {
                                    class: "btn primary",
                                    disabled: new_welder_name().trim().is_empty(),
                                    onclick: {
                                        let code = project_code.clone();
                                        move |_| {
                                            let request = CreateWelderRequest {
                                                name: new_welder_name().trim().to_string(),
                                                dob: None,
                                                id_number: None,
                                                phone: nonempty(&new_welder_phone()),
                                                notes: None,
                                                status: None,
                                            };
                                            enqueue(
                                                api.read().clone(),
                                                store.read().clone(),
                                                // The roster is company-wide; the project is carried
                                                // only so a cache drop can name it.
                                                PendingRegisterWrite::create(
                                                    RegisterTarget::Welder,
                                                    Some(&code),
                                                    None,
                                                    &request,
                                                ),
                                                on_error,
                                                reload,
                                            );
                                            new_welder_name.set(String::new());
                                            new_welder_phone.set(String::new());
                                        }
                                    },
                                    "Queue welder"
                                }
                            },
                            RegisterKind::Certificates => rsx! {
                                // A certificate needs a welder, a process and a test date — none
                                // of which a one-line form can invent honestly. Point at the
                                // .NET editor until its Dioxus twin exists rather than queue a
                                // row the server will refuse for invented values.
                                p { class: "page-sub",
                                    "Certificates are added from the welder's own screen, where the process, "
                                    "position and test date can be entered together. Editing and deleting an "
                                    "existing certificate works here."
                                }
                            },
                        }
                    }
                }
            }

            // -------------------------------------------------------- edit row form
            if let Some(edit) = editing() {
                div { class: "card",
                    header {
                        h2 { "Edit {edit.kind.label().to_lowercase().trim_end_matches('s')} #{edit.id}" }
                    }
                    div { class: "card-body", style: "display:flex;flex-direction:column;gap:8px",
                        p { class: "page-sub",
                            "The change is queued and sent with version {edit.version}. If somebody else "
                            "changed this row first, the queue will ask which version to keep."
                        }
                        input {
                            class: "inp",
                            value: "{editing_primary}",
                            oninput: move |e| editing_primary.set(e.value()),
                        }
                        input {
                            class: "inp",
                            value: "{editing_secondary}",
                            oninput: move |e| editing_secondary.set(e.value()),
                        }
                        div { class: "filters",
                            button {
                                class: "btn primary",
                                onclick: {
                                    let code = project_code.clone();
                                    move |_| {
                                        let Some(edit) = editing() else {
                                            return;
                                        };
                                        let primary = editing_primary().trim().to_string();
                                        let secondary = nonempty(&editing_secondary());
                                        match build_update(&edit, &primary, secondary, Some(&code)) {
                                            Some(write) => enqueue(
                                                api.read().clone(),
                                                store.read().clone(),
                                                Ok(write),
                                                on_error,
                                                reload,
                                            ),
                                            None => on_error
                                                .call("This change has no field to send.".into()),
                                        }
                                        editing.set(None);
                                    }
                                },
                                "Queue change"
                            }
                            button {
                                class: "btn danger",
                                onclick: {
                                    let code = project_code.clone();
                                    move |_| {
                                        let Some(edit) = editing() else {
                                            return;
                                        };
                                        match PendingRegisterWrite::delete(
                                            edit.kind.target(),
                                            Some(&code),
                                            edit.id,
                                            edit.version,
                                        ) {
                                            Ok(write) => enqueue(
                                                api.read().clone(),
                                                store.read().clone(),
                                                Ok(write),
                                                on_error,
                                                reload,
                                            ),
                                            Err(error) => on_error.call(error.to_string()),
                                        }
                                        editing.set(None);
                                    }
                                },
                                "Queue delete"
                            }
                            button {
                                class: "btn ghost",
                                onclick: move |_| editing.set(None),
                                "Cancel"
                            }
                        }
                    }
                }
            }

            // ---------------------------------------------------------------- rows
            if let Some(page) = pages.read().clone() {
                div { class: "card dc-grid-card",
                    div {
                        class: "dc-scroll",
                        tabindex: "0",
                        onkeydown: keyboard,
                        // The window follows the scrollbar; the height is re-read
                        // here as well as on mount so a resized window still fills.
                        onmounted: move |event| {
                            let mounted = event.data();
                            spawn(async move {
                                if let Ok(rect) = mounted.get_client_rect().await {
                                    viewport_h.set(rect.height());
                                }
                            });
                        },
                        onscroll: move |event| {
                            let data = event.data();
                            scroll_top.set(data.scroll_top());
                            let height = f64::from(data.client_height());
                            if (viewport_h() - height).abs() > 0.5 {
                                viewport_h.set(height);
                            }
                        },
                        // The rows outside the window are this padding: the
                        // container is the scroll content, so the scrollbar keeps
                        // the height of the whole register while the tables only
                        // hold the window.
                        div { class: "dc-grid-inner", style: "padding-bottom:{trailing}px",
                            // Frozen pane. Sticky is on this DIV, not on table
                            // cells: a wide table with separate borders cannot keep
                            // header and body cells pinned in step.
                            div { class: "dc-left",
                                table { class: "tbl data-control-table dc-left-table",
                                    thead {
                                        tr {
                                            for column in columns_now.iter().filter(|column| is_frozen(current, column.key)) {
                                                {
                                                    let mut head_class = grid::cell_class(*column).to_string();
                                                    if active_key == Some(column.key) {
                                                        head_class.push_str(" dc-active-col");
                                                    }
                                                    rsx! {
                                                        th {
                                                            key: "{column.key}",
                                                            scope: "col",
                                                            class: "{head_class}",
                                                            style: grid::width_style(*column, false),
                                                            title: "{column.header}",
                                                            "{column.header}"
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    tbody {
                                        // Rows above the window: one empty cell exactly as tall as them.
                                        if window_start > 0 {
                                            tr { td { class: "dc-spacer", colspan: "{frozen_count}", style: "height:{window_start as f64 * ROW_HEIGHT}px" } }
                                        }
                                        for (row_index, row) in rows_now.iter().enumerate().skip(window_start).take(window_end - window_start) {
                                            {
                                                let row_id = grid::row_key(row);
                                                let row_active = active_cell
                                                    .as_ref()
                                                    .is_some_and(|cell| cell.row == row_id);
                                                let row_for_open = row.clone();
                                                rsx! {
                                                    tr {
                                                        key: "{row_id}",
                                                        class: if row_active { "dc-active-row" } else { "" },
                                                        // Double-click is the mouse twin of Enter: it opens
                                                        // the edit form, the register's one write path.
                                                        ondoubleclick: move |_| {
                                                            start_editing_row(&row_for_open, editing, editing_primary, editing_secondary);
                                                        },
                                                        for (column_index, column) in columns_now.iter().enumerate().filter(|(_, column)| is_frozen(current, column.key)) {
                                                            { cells.cell(row, *column, row_index, column_index) }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            div { class: "dc-right",
                                table { class: "tbl data-control-table dc-right-table",
                                    thead {
                                        tr {
                                            for column in columns_now.iter().filter(|column| !is_frozen(current, column.key)) {
                                                {
                                                    let mut head_class = grid::cell_class(*column).to_string();
                                                    if active_key == Some(column.key) {
                                                        head_class.push_str(" dc-active-col");
                                                    }
                                                    rsx! {
                                                        th {
                                                            key: "{column.key}",
                                                            scope: "col",
                                                            class: "{head_class}",
                                                            style: grid::width_style(*column, false),
                                                            title: "{column.header}",
                                                            "{column.header}"
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    tbody {
                                        // Same window as the frozen pane, or the two
                                        // tables would not share a row line.
                                        if window_start > 0 {
                                            tr { td { class: "dc-spacer", colspan: "{scrolling_count.max(1)}", style: "height:{window_start as f64 * ROW_HEIGHT}px" } }
                                        }
                                        for (row_index, row) in rows_now.iter().enumerate().skip(window_start).take(window_end - window_start) {
                                            {
                                                let row_id = grid::row_key(row);
                                                let row_active = active_cell
                                                    .as_ref()
                                                    .is_some_and(|cell| cell.row == row_id);
                                                let row_for_open = row.clone();
                                                rsx! {
                                                    tr {
                                                        key: "{row_id}",
                                                        class: if row_active { "dc-active-row" } else { "" },
                                                        ondoubleclick: move |_| {
                                                            start_editing_row(&row_for_open, editing, editing_primary, editing_secondary);
                                                        },
                                                        for (column_index, column) in columns_now.iter().enumerate().filter(|(_, column)| !is_frozen(current, column.key)) {
                                                            { cells.cell(row, *column, row_index, column_index) }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    // Paging is stated, never implied: the sheet holds at most
                    // PAGE_SIZE rows, so the total and the position are the only
                    // honest answer to "is this everything?".
                    PagerBar {
                        page: page.page_no(),
                        total: page.total(),
                        page_size: page.page_size(),
                        on_go: move |wanted: i32| {
                            page_no.set(wanted);
                            // The next page holds different rows: a selection from
                            // this one would point at nothing.
                            active.set(None);
                            anchor.set(None);
                        },
                    }
                }
            } else if let Some(message) = load_error() {
                div { class: "card",
                    crate::ui::EmptyState {
                        title: "This register could not be loaded".to_string(),
                        detail: Some(message),
                    }
                }
            } else if loaded() {
                div { class: "card",
                    crate::ui::EmptyState {
                        title: format!("No {} yet", current.label().to_lowercase()),
                        detail: Some(
                            "Add one above, or import a workbook — the file is all-or-nothing, and a refusal names every broken row.".to_string()
                        ),
                    }
                }
            } else {
                div { class: "card", crate::ui::SkeletonRows { rows: 6 } }
            }
        }
    }
}

/// What every cell needs from the sheet around it. Passed as one value so the
/// cell markup is written once and used by both the frozen and the scrolling
/// pane.
struct CellContext {
    active_cell: Option<ActiveCell>,
    selection: Option<(usize, usize, usize, usize)>,
    active: Signal<Option<ActiveCell>>,
    anchor: Signal<Option<CellRef>>,
    draft: Signal<String>,
}

impl CellContext {
    /// One read-only cell. The selected cell is drawn as the sheet's single input
    /// (readonly) exactly like the QC workbooks, so the keyboard keeps focus on
    /// the cell it is moving.
    fn cell(
        &self,
        row: &RegisterRow,
        column: ColumnSpec,
        row_index: usize,
        column_index: usize,
    ) -> Element {
        let row_id = grid::row_key(row);
        let key = column.key.to_string();
        let value = row.text(column.key);
        let is_active = self
            .active_cell
            .as_ref()
            .is_some_and(|cell| cell.row == row_id && cell.key == key);
        let in_range =
            self.selection
                .is_some_and(|(first_row, last_row, first_column, last_column)| {
                    row_index >= first_row
                        && row_index <= last_row
                        && column_index >= first_column
                        && column_index <= last_column
                });
        let mut inner_class = "dc-cell".to_string();
        // Numbers line up when a column mixes 1 and 10; the old tables said the
        // same with `.num`.
        if matches!(column.key, "qty" | "welderId" | "expiryDate") {
            inner_class.push_str(" num");
        }
        let mut td_class = grid::cell_class(column).to_string();
        if in_range {
            td_class.push_str(" dc-selected");
        }
        let mut active = self.active;
        let mut anchor = self.anchor;
        let click_value = value.clone();
        let click_row = row_id.clone();
        let click_key = key.clone();
        rsx! {
            td {
                key: "{key}",
                class: "{td_class}",
                style: grid::width_style(column, false),
                if is_active {
                    // Read-only: `can_edit` and `editing` are both false and the
                    // draft never changes, so this is the cell's text with a
                    // selection ring -- the shape qc_grid.rs uses for evidence.
                    ActiveCellInput {
                        value: value.clone(),
                        can_edit: false,
                        editing: false,
                        title: value.clone(),
                        draft: self.draft,
                        on_input: move |_| {},
                        on_click: move |_| {},
                        on_blur: move |_| {},
                    }
                } else {
                    div {
                        class: "{inner_class}",
                        role: "gridcell",
                        tabindex: "-1",
                        title: "{value}",
                        onclick: move |event: MouseEvent| {
                            // Shift+click extends the range; a plain click starts a new one.
                            if !event.modifiers().shift() || anchor().is_none() {
                                anchor.set(Some(CellRef {
                                    row: click_row.clone(),
                                    key: click_key.clone(),
                                }));
                            }
                            active.set(Some(ActiveCell {
                                row: click_row.clone(),
                                key: click_key.clone(),
                                draft: click_value.clone(),
                                original: click_value.clone(),
                                editing: false,
                            }));
                        },
                        "{value}"
                    }
                }
            }
        }
    }
}

/// The paging strip under the table.
///
/// <para>It only exists when the server says there is more than one page. Stating
/// "1 of 1" under a complete register is noise; stating nothing under the first
/// 200 of 4,000 is a lie. The sidebar total comes from `PagedResult.total`, never
/// from `items.len()`.</para>
#[component]
fn PagerBar(
    page: i32,
    total: i32,
    page_size: i32,
    #[props(!default)] on_go: EventHandler<i32>,
) -> Element {
    let pages = page_count(total, page_size);
    if pages <= 1 {
        return rsx! {};
    }
    rsx! {
        div { class: "filters", style: "padding:10px 14px;border-top:1px solid var(--border)",
            span { class: "page-sub",
                "Page {page} of {pages} · "
                {crate::ui::counted(total.max(0) as usize, "row")}
                " on the server"
            }
            span { class: "spacer", style: "flex:1" }
            button {
                class: "btn sm",
                disabled: page <= 1,
                onclick: move |_| on_go.call(page - 1),
                "Previous"
            }
            button {
                class: "btn sm",
                disabled: page >= pages,
                onclick: move |_| on_go.call(page + 1),
                "Next"
            }
        }
    }
}

/// The import address of a register, or `None` when the register has no workbook
/// import at all.
///
/// <para>Two shapes differ from the collection and both are written out rather
/// than derived: certificates import company-wide at
/// `/api/v1/certificates:import` (the server declares that route on the app, not
/// under the group), and the welder roster has no import endpoint — a welder is
/// created one at a time, so `None` is the honest answer and the caller says so
/// instead of posting to a 404.</para>
fn import_path(kind: RegisterKind, project_code: &str) -> Option<String> {
    let code = urlencoding::encode(project_code);
    match kind {
        RegisterKind::Materials => Some(format!("/api/v1/projects/{code}/materials:import")),
        RegisterKind::Drawings => Some(format!("/api/v1/projects/{code}/drawings:import")),
        RegisterKind::Welders => None,
        RegisterKind::Certificates => Some("/api/v1/certificates:import".into()),
    }
}

/// Builds the PATCH for the row being edited.
///
/// <para>Only the fields this form actually shows are sent. The server treats an
/// absent field as "not mentioned", so a form that edits the phone number cannot
/// wipe the notes — the same presence rule the Excel import follows.</para>
fn build_update(
    edit: &Editing,
    primary: &str,
    secondary: Option<String>,
    project_code: Option<&str>,
) -> Option<PendingRegisterWrite> {
    let result = match edit.kind {
        RegisterKind::Materials => PendingRegisterWrite::update(
            RegisterTarget::Material,
            project_code,
            edit.id,
            &wms_contract::registers::UpdateMaterialRequest {
                version: edit.version,
                heat_no: nonempty(primary),
                mtc_no: secondary,
                description: None,
                grade: None,
                spec: None,
                size: None,
                qty: None,
                unit: None,
                received_date: None,
                location: None,
            },
        ),
        RegisterKind::Drawings => PendingRegisterWrite::update(
            RegisterTarget::Drawing,
            project_code,
            edit.id,
            &wms_contract::registers::UpdateDrawingRequest {
                version: edit.version,
                number: None,
                // The revision is the second half of the upsert key: clearing it
                // would move the row to a different row, so a blank field means
                // "leave it".
                revision: secondary,
                title: nonempty(primary),
                discipline: None,
                status: None,
                issue_date: None,
                received_date: None,
                supersedes_id: None,
                notes: None,
            },
        ),
        RegisterKind::Welders => PendingRegisterWrite::update(
            RegisterTarget::Welder,
            project_code,
            edit.id,
            &UpdateWelderRequest {
                version: edit.version,
                name: nonempty(primary),
                dob: None,
                id_number: None,
                phone: secondary,
                notes: None,
                status: None,
            },
        ),
        RegisterKind::Certificates => PendingRegisterWrite::update(
            RegisterTarget::Certificate,
            project_code,
            edit.id,
            &wms_contract::registers::UpdateCertificateRequest {
                version: edit.version,
                discipline: None,
                process: None,
                position: None,
                code: nonempty(primary),
                date_of_test: None,
                valid_until: None,
                base_metal: None,
                od_range: None,
                thickness_range: None,
                backing: None,
                consumable_range: None,
                expiry_date: None,
                issuer_cert_no: secondary,
                wqt_ref: None,
                issued_in_project: None,
                origin: None,
                qualified_position: None,
                note: None,
            },
        ),
    };
    result.ok()
}

/// Puts a row's current values into the edit form. The text lives in its own
/// signals rather than in `Editing`, so the form edits exactly what it shows and
/// builds its request from the same values the person is looking at.
fn start_editing(
    editing: &mut Signal<Option<Editing>>,
    primary: &mut Signal<String>,
    secondary: &mut Signal<String>,
    kind: RegisterKind,
    id: i64,
    version: i32,
    values: (String, String),
) {
    primary.set(values.0);
    secondary.set(values.1);
    editing.set(Some(Editing { kind, id, version }));
}

/// Opens the edit form on one sheet row. Signals are Copy handles, so this takes
/// them by value and works on local copies: the callers are event handlers that
/// already borrow their own row.
fn start_editing_row(
    row: &RegisterRow,
    editing: Signal<Option<Editing>>,
    primary: Signal<String>,
    secondary: Signal<String>,
) {
    let mut editing = editing;
    let mut primary = primary;
    let mut secondary = secondary;
    start_editing(
        &mut editing,
        &mut primary,
        &mut secondary,
        row.edit.kind,
        row.edit.id,
        row.edit.version,
        row.edit_values.clone(),
    );
}

/// Enqueues a write, drains the queue, then asks the screen to reload.
///
/// <para>The drain is attempted immediately because most of the time the server IS
/// reachable and the person should see their row. When it is not, the entry stays
/// queued and the header's queue counter is the honest answer.</para>
fn enqueue(
    client: Arc<WmsApi>,
    local: Arc<SqliteStore>,
    write: Result<PendingRegisterWrite, serde_json::Error>,
    on_error: EventHandler<String>,
    mut reload: Signal<u32>,
) {
    spawn(async move {
        match write {
            Ok(write) => {
                if let Err(error) = local.enqueue(client.stamp_entry(write.to_entry())).await {
                    on_error.call(error.to_string());
                }
                if let Err(error) = client.drain_outbox(local.as_ref()).await {
                    on_error.call(error.to_string());
                }
            }
            Err(error) => on_error.call(error.to_string()),
        }
        reload += 1;
    });
}

/// Load one register page. A free function rather than a closure because BOTH
/// Refresh and the initial effect call it, and a `move` closure can only be consumed once.
struct RegisterLoadUi {
    pages: Signal<Option<RegisterPage>>,
    notice: Signal<Option<String>>,
    loaded: Signal<bool>,
    load_error: Signal<Option<String>>,
    page_no: Signal<i32>,
}

fn load_register(
    which: RegisterKind,
    code: String,
    page: i32,
    client: Arc<WmsApi>,
    local: Arc<SqliteStore>,
    ui: RegisterLoadUi,
    on_error: EventHandler<String>,
) {
    let RegisterLoadUi {
        mut pages,
        mut notice,
        mut loaded,
        mut load_error,
        mut page_no,
    } = ui;
    spawn(async move {
        load_error.set(None);
        // The cache key is derived from the SAME path and query the request uses,
        // through the shared `cache_keys::key_for`: the outbox invalidation drops
        // prefixes of that shape, so a hand-written key like
        // "register:materials:CODE" could never be dropped and the screen would
        // serve the pre-edit list forever.
        let (path, query) = list_request(which, &code, page);
        let key = wms_sync::cache_keys::key_for(&path, Some(&query));

        let fetched: Result<RegisterPage, ApiFailure> = match which {
            RegisterKind::Materials => client
                .materials(&code, page, PAGE_SIZE)
                .await
                .map(RegisterPage::Materials),
            RegisterKind::Drawings => client
                .drawings(&code, page, PAGE_SIZE)
                .await
                .map(RegisterPage::Drawings),
            RegisterKind::Welders => client
                .welders(page, PAGE_SIZE)
                .await
                .map(RegisterPage::Welders),
            RegisterKind::Certificates => client
                .certificates(page, PAGE_SIZE)
                .await
                .map(RegisterPage::Certificates),
        };

        match fetched {
            Ok(fresh) => {
                load_error.set(None);
                let total = fresh.total();
                let empty_page = fresh.items_len() == 0;
                let last_page = page_count(total, fresh.page_size());
                // The cached body is the server's own PagedResult shape (items and
                // total together), not a bare `items` array: an offline reader then
                // still knows whether what they see is the whole register or only
                // its first page.
                if let Some(bytes) = fresh.to_cached_bytes() {
                    let _ = local
                        .cache_put(wms_sync::CachedResponse {
                            resource_key: key,
                            body: bytes,
                            fetched_at: chrono::Utc::now(),
                        })
                        .await;
                }
                pages.set(Some(fresh));
                notice.set(None);
                // The page the reader asked for may no longer exist after a delete
                // or a shrinking register: the server answered with no rows and a
                // total that ends before this page. Going back to the last real
                // page is honest; an empty table under the register's name is not.
                if empty_page && page > last_page {
                    page_no.set(last_page);
                } else if empty_page {
                    // The register is genuinely empty. `None` is what the render
                    // reads as "nothing to tabulate", which draws the empty state
                    // instead of a header over no rows.
                    pages.set(None);
                }
            }
            // Only a transport failure falls back to cache: a 403 means access was
            // withdrawn, and showing yesterday's list would hide that.
            Err(failure) if failure.is_offline() => match local.cache_get(&key).await {
                Ok(Some(cached)) => {
                    match RegisterPage::from_cached_bytes(which, &cached.body) {
                        Some(cached_page) => pages.set(Some(cached_page)),
                        None => pages.set(None),
                    }
                    notice.set(Some(format!(
                        "Offline — showing the last cached page. {failure}"
                    )));
                }
                Ok(None) => {
                    pages.set(None);
                    notice.set(Some(format!("Offline and nothing cached yet. {failure}")));
                }
                Err(_) => {
                    pages.set(None);
                    notice.set(Some(format!(
                        "Offline and the cache could not be read. {failure}"
                    )));
                }
            },
            Err(failure) => {
                let message = failure.to_string();
                pages.set(None);
                load_error.set(Some(message.clone()));
                on_error.call(message);
            }
        }
        loaded.set(true);
    });
}

/// The list path and query of a register, kept as two halves because the cache key
/// needs them separate (`key_for` sorts the query). They must match what
/// `WmsApi` actually sends, or the cached entry never lines up with the
/// invalidation prefix.
fn list_request(kind: RegisterKind, project_code: &str, page: i32) -> (String, String) {
    let path = match kind {
        RegisterKind::Materials => format!(
            "/api/v1/projects/{}/materials",
            urlencoding::encode(project_code)
        ),
        RegisterKind::Drawings => format!(
            "/api/v1/projects/{}/drawings",
            urlencoding::encode(project_code)
        ),
        RegisterKind::Welders => "/api/v1/welders".to_string(),
        RegisterKind::Certificates => "/api/v1/certificates".to_string(),
    };
    (path, format!("page={page}&pageSize={PAGE_SIZE}"))
}

/// The line under the register's name. It states what is on screen AND, when the
/// server's total is larger than one page, says so in the same sentence — a screen
/// that showed "200 rows" for a 4,000-row register would be lying by omission.
fn rows_summary(page: &RegisterPage) -> String {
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

/// Pages a register needs at a given page size. `pageSize = 0` means "everything"
/// on the export path, which never reaches this screen, but a zero must not divide
/// by zero if it ever does.
fn page_count(total: i32, page_size: i32) -> i32 {
    if page_size <= 0 {
        return 1;
    }
    ((total + page_size - 1) / page_size).max(1)
}

/// A cell the workbook or the server left blank reads as "—", never as an
/// invisible nothing: an empty cell is indistinguishable from a drawing bug.
fn or_dash(value: Option<String>) -> String {
    match value {
        Some(text) if !text.trim().is_empty() => text,
        _ => "—".to_string(),
    }
}

/// Empty text means "not supplied", not "the empty string": the server treats a
/// blank phone as no phone, and sending "" would store one.
fn nonempty(value: &str) -> Option<String> {
    let trimmed = value.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// The export address of a register.
///
/// <para>Four addresses, four different shapes, and the server declares each one
/// separately: the three project registers export at `…:export` under their
/// collection, while the roster exports company-wide at `/api/v1/welders:export`
/// — a route with no query parameters, so appending `?template=false` would be a
/// parameter the handler does not declare. Certificates likewise export at
/// `/api/v1/certificates:export`.</para>
///
/// <para>The `?template=false` suffix IS explicit on the three registers that
/// accept it, because a template would silently download one example row in place
/// of the register.</para>
fn export_path(kind: RegisterKind, project_code: &str) -> String {
    let code = urlencoding::encode(project_code);
    match kind {
        RegisterKind::Materials => {
            format!("/api/v1/projects/{code}/materials:export?template=false")
        }
        RegisterKind::Drawings => {
            format!("/api/v1/projects/{code}/drawings:export?template=false")
        }
        RegisterKind::Welders => "/api/v1/welders:export".into(),
        RegisterKind::Certificates => "/api/v1/certificates:export?template=false".into(),
    }
}

#[cfg(test)]
mod tests {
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
}
