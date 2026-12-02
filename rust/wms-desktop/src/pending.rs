use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use wms_contract::{JointProductionDto, RecordStageRequest};
use wms_sync::{OutboxEntry, OutboxStatus, resource_key};

#[cfg(test)]
use wms_sync::idempotency_hash;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingStageWrite {
    pub id: String,
    pub project_code: String,
    pub request: RecordStageRequest,
    pub idempotency_key: String,
    pub resource_key: String,
    pub body: Vec<u8>,
    pub status: OutboxStatus,
    pub attempts: i32,
    pub next_retry_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub created_at: DateTime<Utc>,
}

impl PendingStageWrite {
    pub fn new(
        project_code: String,
        request: RecordStageRequest,
    ) -> Result<Self, serde_json::Error> {
        let path = format!(
            "/api/v1/projects/{}/joint-production:record",
            urlencoding::encode(&project_code)
        );
        let body = serde_json::to_vec(&request)?;
        let id = Uuid::new_v4().to_string();
        let idempotency_key = Uuid::new_v4().to_string();
        let resource_key = format!(
            "{}:{}:{}",
            resource_key("POST", &path),
            request.weld_map_drawing_no,
            request.joint_no
        );
        Ok(Self {
            id,
            project_code,
            request,
            idempotency_key,
            resource_key,
            body,
            status: OutboxStatus::Pending,
            attempts: 0,
            next_retry_at: None,
            last_error: None,
            created_at: Utc::now(),
        })
    }

    #[cfg(test)]
    pub fn hash(&self) -> String {
        idempotency_hash("POST", &self.path(), &self.body)
    }

    pub fn path(&self) -> String {
        format!(
            "/api/v1/projects/{}/joint-production:record",
            urlencoding::encode(&self.project_code)
        )
    }

    pub fn to_entry(&self) -> OutboxEntry {
        OutboxEntry {
            id: self.id.clone(),
            origin: None,
            resource_key: self.resource_key.clone(),
            method: "POST".into(),
            path: self.path(),
            project_code: Some(self.project_code.clone()),
            headers: [("Idempotency-Key".to_string(), self.idempotency_key.clone())]
                .into_iter()
                .collect(),
            body: self.body.clone(),
            status: self.status,
            attempts: self.attempts,
            next_retry_at: self.next_retry_at,
            last_error: self.last_error.clone(),
            conflict_json: None,
            created_at: self.created_at,
        }
    }
}

/// Mutates in place instead of returning a new list: the caller holds a signal
/// write guard, and a fresh Vec would drop the other rows' identity for Dioxus.
pub fn apply_optimistically(joints: &mut [JointProductionDto], request: &RecordStageRequest) {
    if let Some(joint) = joints.iter_mut().find(|joint| {
        joint.weld_map_drawing_no == request.weld_map_drawing_no
            && joint.joint_no == request.joint_no
    }) {
        // The server assigns the real id. Locally a monotonic guess is enough:
        // the flow only compares "is this hand-over newer than the rejection it
        // follows", and the next server read replaces the guess.
        let next_id = joint
            .stages
            .iter()
            .filter_map(|state| state.last_event_id)
            .max()
            .unwrap_or(0)
            + 1;
        if let Some(state) = joint
            .stages
            .iter_mut()
            .find(|state| state.stage == request.stage)
        {
            state.status = request.status;
            state.last_event_id = Some(next_id);
            state.event_date = request.event_date;
            state.notes = request.notes.clone();
        } else {
            joint.stages.push(wms_contract::JointStageStateDto {
                stage: request.stage,
                status: request.status,
                last_event_id: Some(next_id),
                event_date: request.event_date,
                welder_name: None,
                notes: request.notes.clone(),
            });
        }
        let flow = wms_core::derive_flow_states(&joint.stages);
        joint.current_stage = flow.current_stage;
        joint.all_passed = flow.all_passed;
        joint.any_failed = flow.any_failed;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queued_write_keeps_stable_idempotency_key() {
        let write = PendingStageWrite::new(
            "W2M-DEMO".into(),
            RecordStageRequest {
                weld_map_drawing_no: "WM-01".into(),
                joint_no: "1".into(),
                stage: wms_contract::JointStage::Welding,
                status: wms_contract::JointStageStatus::Passed,
                event_date: None,
                welder_id: None,
                notes: None,
            },
        )
        .unwrap();
        assert_eq!(
            write.idempotency_key,
            write.to_entry().headers["Idempotency-Key"]
        );
        assert!(write.resource_key.contains("WM-01"));
        assert_eq!(
            write.hash(),
            idempotency_hash("POST", &write.path(), &write.body)
        );
    }
}
