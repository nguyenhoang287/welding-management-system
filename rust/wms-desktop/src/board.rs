//! The seven-step swimlane board shared by Production and Weld Summary.
//!
//! <para>A register answers "which joints exist"; a board answers "where is each
//! joint right now". Both screens read the same derived pipeline, so both draw
//! the same lanes: one row per drawing, one cell per step, and one card per joint
//! in the cell that owns it. The terminal Done cell keeps finished joints on
//! the board instead of dropping them from view — a defect found after NDT is
//! still recorded there, so the card must remain reachable.</para>
//!
//! <para>This module is presentation only. It never decides a stage: callers
//! hand it the flow the domain already computed, which is why the two screens
//! cannot disagree about where a joint sits.</para>

use std::collections::BTreeMap;

use dioxus::prelude::*;
use wms_contract::JointStage;

/// Column order. The wire enum order is the pipeline order; no screen-local
/// reordering is allowed, or the board would contradict the ledger.
pub const STAGES: [JointStage; 7] = JointStage::ALL;
pub const COLUMNS: usize = STAGES.len() + 1; // seven steps + Done

/// One joint as a card. Everything visible is computed by the caller from the
/// same derived flow the server uses; this type only carries paint.
#[derive(Debug, Clone, PartialEq)]
pub struct CardView {
    pub key: String,
    pub joint: String,
    pub sub: String,
    pub state: String,
    pub tone: String,
    pub holder: String,
    pub activity: String,
    pub rework: bool,
    pub badge: String,
    pub action: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LaneView {
    pub drawing: String,
    pub count: usize,
    pub cells: Vec<Vec<CardView>>,
}

/// Bucket rows into drawing lanes and step cells.
///
/// <para>`column` is 0..6 for a step and 7 for Done. A joint with no current
/// stage but not all passed cannot happen under the domain rule; if it ever
/// reaches the wire, it is parked in the first cell rather than silently
/// disappearing from the board.</para>
pub fn build_lanes<T>(
    rows: &[T],
    drawing_of: impl Fn(&T) -> &str,
    joint_of: impl Fn(&T) -> &str,
    column_of: impl Fn(&T) -> usize,
    card_of: impl Fn(&T) -> CardView,
) -> (Vec<LaneView>, Vec<usize>) {
    let mut grouped: BTreeMap<String, Vec<&T>> = BTreeMap::new();
    let mut counts = vec![0usize; COLUMNS];
    for row in rows {
        let column = column_of(row).min(STAGES.len());
        counts[column] += 1;
        grouped
            .entry(drawing_of(row).to_string())
            .or_default()
            .push(row);
    }
    let lanes = grouped
        .into_iter()
        .map(|(drawing, mut members)| {
            members.sort_by(|a, b| joint_of(a).cmp(joint_of(b)));
            let count = members.len();
            let mut cells: Vec<Vec<CardView>> = (0..COLUMNS).map(|_| Vec::new()).collect();
            for member in members {
                let column = column_of(member).min(STAGES.len());
                cells[column].push(card_of(member));
            }
            LaneView {
                drawing,
                count,
                cells,
            }
        })
        .collect();
    (lanes, counts)
}

#[component]
pub fn StageBoard(
    lanes: Vec<LaneView>,
    counts: Vec<usize>,
    #[props(default)] on_card: EventHandler<String>,
    #[props(default)] on_action: EventHandler<String>,
) -> Element {
    rsx! {
        div { class: "board",
            div { class: "board-scroll",
                div { class: "board-grid",
                    div { class: "board-corner", key: "board-corner", "Drawing / step" }
                    for (index, stage) in STAGES.iter().enumerate() {
                        div { class: "stage-head", key: "head-{index}",
                            span { class: "stage-name", "{crate::stage_label(*stage)}" }
                            span { class: "stage-count num", "{counts.get(index).copied().unwrap_or(0)}" }
                        }
                    }
                    div { class: "stage-head done", key: "head-done",
                        span { class: "stage-name", "Done" }
                        span { class: "stage-count num", "{counts.get(STAGES.len()).copied().unwrap_or(0)}" }
                    }

                    for lane in lanes {
                        div { class: "lane-label", key: "lane-{lane.drawing}", title: lane.drawing.clone(),
                            span { class: "lane-name", "{lane.drawing}" }
                            span { class: "lane-count num", {crate::ui::counted(lane.count, "joint")} }
                        }
                        for (index, cell) in lane.cells.iter().enumerate() {
                            div {
                                class: if index == STAGES.len() { "stage-cell cell-done" } else { "stage-cell" },
                                key: "cell-{lane.drawing}-{index}",
                                for card in cell {
                                    div {
                                        class: "board-card",
                                        key: "{card.key}",
                                        tabindex: "0",
                                        onclick: {
                                            let key = card.key.clone();
                                            move |_| on_card.call(key.clone())
                                        },
                                        div { class: "card-top",
                                            span { class: "card-joint", "{card.joint}" }
                                            span { class: "pill {card.tone}", "{card.state}" }
                                        }
                                        if !card.sub.is_empty() {
                                            div { class: "card-sub", "{card.sub}" }
                                        }
                                        div { class: "card-meta",
                                            span { "{card.holder}" }
                                            span { " · " }
                                            span { "{card.activity}" }
                                        }
                                        if card.rework {
                                            div { class: "card-flag", "↩ Rework" }
                                        }
                                        if !card.badge.is_empty() {
                                            div { class: "card-badge", "{card.badge}" }
                                        }
                                        if !card.action.is_empty() {
                                            button {
                                                class: "btn sm",
                                                onclick: {
                                                    let key = card.key.clone();
                                                    move |event: Event<MouseData>| {
                                                        event.stop_propagation();
                                                        on_action.call(key.clone());
                                                    }
                                                },
                                                "{card.action}"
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
    }
}
