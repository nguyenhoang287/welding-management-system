//! The queue's rules, as pure functions — a direct port of
//! `WMS.Domain.Sync.SyncRules`.
//!
//! <para>They live beside the outbox rather than inside the drain loop because
//! the same question ("do we retry this, and how long do we wait") is asked by
//! the drain, by the "Waiting to be sent" screen and by the tests. A rule that
//! only exists inside `drain_outbox` is a rule nothing can test without a
//! server.</para>
//!
//! <para>Classification principle, unchanged from the .NET original: only
//! failures that are CERTAIN to heal on their own get retried (network,
//! timeout, 429, 5xx). A refusal caused by the data or by permissions stops and
//! waits for a person — retrying a wrong PATCH every five minutes hides the
//! mistake instead of fixing it.</para>

use std::time::Duration;

/// Attempts before an entry is parked as "needs a person" even though the error
/// class is retryable. A server that is down all day must not turn the queue into
/// an endless loop.
pub const MAX_ATTEMPTS: i32 = 50;

/// How many entries the queue will hold. Past the limit a new write is refused:
/// silently accepting it and dropping an older one loses data the user typed.
pub const MAX_QUEUE_LENGTH: usize = 1000;

/// How long to wait before the next attempt: 1s, 5s, 15s, 60s, then 5 minutes.
///
/// <para>Starting fast because most drops are a blip; stopping at five minutes
/// because a server that is truly down is not brought back by retrying harder,
/// only by filling both logs.</para>
pub fn next_attempt_delay(attempts: i32) -> Duration {
    match attempts.clamp(0, 4) {
        0 => Duration::from_secs(1),
        1 => Duration::from_secs(5),
        2 => Duration::from_secs(15),
        3 => Duration::from_secs(60),
        _ => Duration::from_secs(300),
    }
}

/// A transient failure: retrying is meaningful. 408 request timeout, 425 too
/// early, 429 throttled, and every 5xx.
pub fn is_retryable(status: u16) -> bool {
    matches!(status, 408 | 425 | 429) || (500..=599).contains(&status)
}

/// Two clients changed one row. Never merged automatically: the person chooses
/// whether to overwrite or to give up, exactly as api-contract §5.1 says.
pub fn is_conflict(status: u16) -> bool {
    status == 409
}

/// A DELETE answered 404 means the row is already gone — the work is done, even
/// if somebody else did it. Treating that as a failure would keep an entry in the
/// queue forever with nothing left to send.
pub fn is_already_applied(method: &str, status: u16) -> bool {
    status == 404 && method.eq_ignore_ascii_case("DELETE")
}

/// The idempotency key was reused for different content. This is a 409 but NOT a
/// version conflict: re-reading the row cannot fix it, because the client's own
/// bookkeeping is wrong. It must never open a "keep mine" dialog.
pub fn is_idempotency_reuse(code: &str) -> bool {
    code == "idempotency_key_reuse"
}

/// The server refused because of the data or permissions — sending the same
/// bytes again fails the same way. 400/403/404/405/413/415/422.
pub fn is_terminal(status: u16) -> bool {
    matches!(status, 400 | 403 | 404 | 405 | 413 | 415 | 422)
}

/// True when an entry that is not pending must hold back later entries with the
/// same resource key.
///
/// <para>It does: a failed edit means the edits queued after it were typed on a
/// state that never existed. Sending them on would apply a chain of changes to a
/// row other than the one the user was looking at.</para>
pub fn blocks_following(status: super::OutboxStatus) -> bool {
    status != super::OutboxStatus::Pending && status != super::OutboxStatus::Sending
}

/// Whether an entry at the head of its resource chain can be claimed now.
/// Sending entries may be recovered when their claim expires or if an older
/// client left them without a lease. Permanent failures require manual review.
pub fn ready_to_claim(entry: &super::OutboxEntry, now: chrono::DateTime<chrono::Utc>) -> bool {
    use super::OutboxStatus::*;
    match entry.status {
        Pending | Sending => entry.next_retry_at.is_none_or(|at| at <= now),
        Failed => entry.next_retry_at.is_some_and(|at| at <= now) && !exhausted(entry.attempts),
        Conflict => false,
    }
}

/// The entry has been tried too many times — park it for review rather than try
/// forever.
pub fn exhausted(attempts: i32) -> bool {
    attempts >= MAX_ATTEMPTS
}

/// Re-stamp a queued body with the version the server just reported, so "keep
/// mine" can be sent.
///
/// <para>Why it must be rewritten rather than re-queued as-is: the body carries
/// the version the edit was typed against, and that version is exactly what the
/// server refused. Sending it again would be refused again — the dialog would
/// look like it did nothing.</para>
///
/// <para>Returns `None` when the body is not a JSON object. A body we cannot
/// re-stamp is a body we must not overwrite: guessing would send a request shape
/// the server never agreed to.</para>
pub fn restamp_version(body: &[u8], version: i32) -> Option<Vec<u8>> {
    let mut value: serde_json::Value = serde_json::from_slice(body).ok()?;
    let object = value.as_object_mut()?;
    object.insert("version".into(), serde_json::Value::from(version));
    serde_json::to_vec(&value).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::OutboxStatus;

    #[test]
    fn the_backoff_starts_fast_and_stops_at_five_minutes() {
        assert_eq!(next_attempt_delay(0), Duration::from_secs(1));
        assert_eq!(next_attempt_delay(1), Duration::from_secs(5));
        assert_eq!(next_attempt_delay(2), Duration::from_secs(15));
        assert_eq!(next_attempt_delay(3), Duration::from_secs(60));
        assert_eq!(next_attempt_delay(4), Duration::from_secs(300));
        // Past the table the delay must NOT keep growing: a long outage would
        // otherwise leave the queue waiting for hours after the server is back.
        assert_eq!(next_attempt_delay(99), Duration::from_secs(300));
    }

    #[test]
    fn only_certain_to_heal_failures_are_retried() {
        for status in [408, 425, 429, 500, 502, 503, 504, 599] {
            assert!(is_retryable(status), "{status} must be retryable");
        }
        for status in [400, 401, 403, 404, 409, 422] {
            assert!(!is_retryable(status), "{status} must not be retryable");
        }
    }

    #[test]
    fn a_deleted_row_means_the_delete_worked() {
        assert!(is_already_applied("DELETE", 404));
        assert!(is_already_applied("delete", 404));
        // A missing PATCH target is NOT success: the edit never happened.
        assert!(!is_already_applied("PATCH", 404));
    }

    #[test]
    fn only_a_pending_entry_lets_the_next_one_through() {
        assert!(!blocks_following(OutboxStatus::Pending));
        assert!(!blocks_following(OutboxStatus::Sending));
        assert!(blocks_following(OutboxStatus::Conflict));
        assert!(blocks_following(OutboxStatus::Failed));
    }

    #[test]
    fn idempotency_reuse_is_not_a_version_conflict() {
        // Both are 409. Only one of them may open "keep mine": the other is the
        // client's own bookkeeping being wrong, and overwriting would apply the
        // edit twice under a key the server already has an answer for.
        assert!(is_conflict(409));
        assert!(is_idempotency_reuse("idempotency_key_reuse"));
        assert!(!is_idempotency_reuse("conflict"));
    }

    #[test]
    fn keeping_mine_replaces_the_stale_version_and_nothing_else() {
        let body = br#"{"version":3,"name":"NGUYEN VAN A","notes":null}"#;
        let restamped = restamp_version(body, 9).expect("a JSON object re-stamps");
        let value: serde_json::Value = serde_json::from_slice(&restamped).unwrap();
        assert_eq!(value["version"], 9);
        assert_eq!(value["name"], "NGUYEN VAN A");
        // A null the user meant to send must survive: dropping it would silently
        // turn "clear this field" into "leave it alone".
        assert!(value["notes"].is_null());
    }

    #[test]
    fn a_body_that_is_not_an_object_is_not_restamped() {
        // Refusing is the safe answer: overwriting with a shape the server never
        // agreed to is worse than telling the user we cannot do it.
        assert!(restamp_version(b"[]", 2).is_none());
        assert!(restamp_version(b"not json", 2).is_none());
    }
}
