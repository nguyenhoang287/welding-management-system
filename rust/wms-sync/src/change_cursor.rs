//! The client half of the .NET-compatible change cursor.
//!
//! <para>Cursor bytes are `base64url(v1|ticks|tableOrder|id)`. `ticks` count 100 ns
//! intervals from 0001-01-01 UTC, NOT Unix milliseconds. A Rust desktop and a .NET
//! desktop may share the same store while the backend changes, so this format is
//! part of the storage contract.</para>

use base64::Engine;
use chrono::{DateTime, Utc};

const TICKS_PER_SECOND: i64 = 10_000_000;
const TICKS_EPOCH_OFFSET_SECONDS: i64 = 62_135_596_800;
const MAX_TICKS: i64 = 3_155_378_975_999_999_999;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChangeCursor {
    pub stamp: DateTime<Utc>,
    pub table_order: i32,
    pub id: i64,
}

impl ChangeCursor {
    pub const BEFORE_ALL_TABLES: i32 = -1;

    pub fn encode(self) -> String {
        let raw = format!(
            "v1|{}|{}|{}",
            ticks_of(self.stamp),
            self.table_order,
            self.id
        );
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw.as_bytes())
    }

    pub fn parse(raw: &str) -> Option<Self> {
        if raw.trim().is_empty() {
            return None;
        }
        let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(raw.trim().as_bytes())
            .ok()?;
        let text = String::from_utf8(bytes).ok()?;
        let parts: Vec<&str> = text.split('|').collect();
        if parts.len() != 4 || parts[0] != "v1" {
            return None;
        }
        let ticks: i64 = parts[1].parse().ok()?;
        let table_order: i32 = parts[2].parse().ok()?;
        let id: i64 = parts[3].parse().ok()?;
        if !(0..=MAX_TICKS).contains(&ticks) || table_order < Self::BEFORE_ALL_TABLES || id < 0 {
            return None;
        }
        Some(Self {
            stamp: stamp_of_ticks(ticks)?,
            table_order,
            id,
        })
    }

    /// The query's `since` is rewound because PostgreSQL stamps `updated_at` at
    /// transaction start. The rewound value is NEVER persisted; otherwise every
    /// poll would walk backwards again.
    pub fn since_with_overlap(self, overlap: chrono::Duration) -> DateTime<Utc> {
        self.stamp - overlap
    }
}

fn ticks_of(stamp: DateTime<Utc>) -> i64 {
    (stamp.timestamp() + TICKS_EPOCH_OFFSET_SECONDS) * TICKS_PER_SECOND
        + i64::from(stamp.timestamp_subsec_nanos()) / 100
}

fn stamp_of_ticks(ticks: i64) -> Option<DateTime<Utc>> {
    let seconds = ticks.div_euclid(TICKS_PER_SECOND) - TICKS_EPOCH_OFFSET_SECONDS;
    let subsecond_ticks = ticks.rem_euclid(TICKS_PER_SECOND);
    DateTime::from_timestamp(seconds, (subsecond_ticks * 100) as u32)
}

/// Reads this build's keyset token and the plain ISO timestamp older clients may
/// have stored. An unrecognised value returns `None` (start from now), never a
/// guessed boundary that could skip the backlog.
pub fn stored_stamp(raw: &str) -> Option<DateTime<Utc>> {
    if let Some(cursor) = ChangeCursor::parse(raw) {
        return Some(cursor.stamp);
    }
    DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|value| value.with_timezone(&Utc))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_uses_dotnet_ticks_and_base64url() {
        let stamp = DateTime::parse_from_rfc3339("2026-11-29T09:45:37.12Z")
            .unwrap()
            .with_timezone(&Utc);
        let cursor = ChangeCursor {
            stamp,
            table_order: 3,
            id: 42,
        };
        let raw = format!("v1|{}|3|42", ticks_of(stamp));
        let expected = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw.as_bytes());
        assert_eq!(cursor.encode(), expected);
        assert_eq!(ChangeCursor::parse(&expected), Some(cursor));
        assert!(!expected.contains('='));
    }

    #[test]
    fn malformed_and_future_cursors_are_not_guessed() {
        assert!(ChangeCursor::parse("not-a-cursor").is_none());
        assert!(ChangeCursor::parse("").is_none());
        assert!(stored_stamp("2026-11-29T09:45:37Z").is_some());
        assert!(stored_stamp("tomorrow-ish").is_none());
    }
}
