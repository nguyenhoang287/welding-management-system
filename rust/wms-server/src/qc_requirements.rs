//! One place that reads the numeric NDT requirements of a joint.
//!
//! <para>`joint_ndt_requirement` is the numeric projection of the customer's
//! TEXT percentage columns on `weld_map_row` (`'1'` means 100%). The database
//! trigger from migration `0039` keeps it in step with every weld-map write —
//! import batches, in-place Data Control edits and test fixtures alike — so no
//! service re-parses the raw text any more. Every reader (Data Control, the QC
//! summary, the NDT request lines, the Weld Summary) goes through [`load`] and
//! then `wms_core::quality::required_methods`, which is the only parser.</para>

use rust_decimal::Decimal;

use crate::db::{PgConnection, Row};
use crate::error::ApiResult;
use wms_core::quality::NdtRequirement;

/// Read every numeric requirement of one joint.
pub(crate) async fn load(
    executor: &mut PgConnection,
    project_id: i64,
    drawing_no: &str,
    joint_no: &str,
) -> ApiResult<Vec<NdtRequirement>> {
    let rows = crate::db::query(
        "SELECT r.method, r.percent, r.needs_review
         FROM joint_ndt_requirement r
         JOIN joint j ON j.id = r.joint_id
         WHERE r.project_id = $1
           AND j.weld_map_drawing_no = $2::citext AND j.joint_no = $3::citext
         ORDER BY r.method",
    )
    .bind(project_id)
    .bind(drawing_no)
    .bind(joint_no)
    .fetch_all(&mut *executor)
    .await?;
    Ok(rows
        .iter()
        .map(|row| NdtRequirement {
            method: row.get("method"),
            percent: row.get::<Option<Decimal>, _>("percent"),
            needs_review: row.get("needs_review"),
        })
        .collect())
}
