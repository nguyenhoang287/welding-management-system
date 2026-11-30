//! Compares the Rust server's read surface with the .NET reference on the same
//! database. This is a gate, not a demo: any field difference fails the process.
//!
//! Run both servers, then set `WMS_REFERENCE_URL` and `WMS_RUST_URL`. The dev
//! defaults match `launchSettings.json`. The intentionally volatile fields are
//! generatedAtUtc (dashboard), serverTime (every answer's clock) and nextCursor
//! (derived from that clock on a complete answer). normalise removes ONLY those
//! fields; every row derived from the shared database is compared as-is.

use serde_json::Value;

const READ_PATHS: &[&str] = &[
    "/api/v1/me",
    // The change feed is a read too. Its two volatile fields are normalised
    // below: serverTime is each server's clock, and nextCursor is derived from
    // that clock on a COMPLETE answer. The notice rows themselves are facts
    // from the shared database and must match field for field.
    "/api/v1/changes?pageSize=25",
    "/api/v1/projects/{project}/changes?pageSize=25",
    "/api/v1/projects",
    "/api/v1/projects/{project}",
    "/api/v1/projects/{project}/dashboard",
    "/api/v1/projects/{project}/joint-production?page=1&pageSize=25",
    "/api/v1/projects/{project}/materials?page=1&pageSize=25",
    "/api/v1/projects/{project}/drawings?page=1&pageSize=25",
    "/api/v1/projects/{project}/qc/inspections?page=1&pageSize=25",
    "/api/v1/projects/{project}/qc/holds?page=1&pageSize=25",
    "/api/v1/welders?page=1&pageSize=25",
    "/api/v1/welders?page=2&pageSize=5",
    "/api/v1/certificates?page=1&pageSize=25",
    // Workforce reads hang off a welder, so the id is discovered from the
    // shared welder list before the loop. A fixed day keeps the derived
    // today/ready labels deterministic on both servers.
    "/api/v1/welders/{welder}/employment",
    "/api/v1/welders/{welder}/availability/blocks",
    "/api/v1/welders/{welder}/availability?on=2026-01-15",
    "/api/v1/welders/{welder}/training",
    "/api/v1/welders/{welder}/readiness?on=2026-01-15",
    "/api/v1/notifications?page=1&pageSize=25",
    "/api/v1/notifications?type=CertificateExpiring&page=1&pageSize=25",
    "/api/v1/attachments?page=1&pageSize=25",
    "/api/v1/attachments?welderId={welder}&page=1&pageSize=25",
    "/api/v1/tasks?page=1&pageSize=25",
    "/api/v1/tasks?status=Open&page=1&pageSize=25",
    "/api/v1/users",
    "/api/v1/users/{user}/sessions",
    "/api/v1/audit?page=1&pageSize=5",
    // RUST-OPS-04 verification: the audit list WITHOUT filters and with
    // pageSize=0 were both suspected of a 500. sqlx sends one parameter type per
    // bind, so the Parse/Bind counts cannot disagree — these two paths are the
    // regression proof. A filter-only run would exercise $1..$5; the unfiltered
    // run is the shape the suspicion was about.
    "/api/v1/audit",
    "/api/v1/audit?pageSize=0",
    // Field-set configuration is project configuration too; both servers
    // read the same project.field_sets block and answer the same envelope.
    "/api/v1/projects/{project}/field-sets/Material",
    // Two .NET reads that had no Rust equivalent until the P5 gap audit.
    // Ids/keys are discovered from the shared lists below so both hosts
    // answer about the SAME row.
    "/api/v1/drawings/{drawing}",
    "/api/v1/projects/{project}/joint-production/events?drawingNo={dn}&jointNo={jn}",
];

#[tokio::main]
async fn main() {
    let reference =
        std::env::var("WMS_REFERENCE_URL").unwrap_or_else(|_| "http://127.0.0.1:5232".into());
    let rust = std::env::var("WMS_RUST_URL").unwrap_or_else(|_| "http://127.0.0.1:5233".into());
    let username = std::env::var("WMS_USERNAME").unwrap_or_else(|_| "admin".into());
    let password = std::env::var("WMS_PASSWORD")
        .expect("set WMS_PASSWORD to an authorized test account password");
    let project = std::env::var("WMS_PROJECT").unwrap_or_else(|_| "SAMPLE-20261130".into());
    let client = reqwest::Client::new();

    let reference_tokens = sign_in(&client, &reference, &username, &password).await;
    let rust_tokens = sign_in(&client, &rust, &username, &password).await;
    assert_eq!(
        reference_tokens["projectCodes"], rust_tokens["projectCodes"],
        "login returned different project grants"
    );
    let user_id = reference_tokens["userId"]
        .as_i64()
        .expect("login returned a userId");
    assert_eq!(
        user_id,
        rust_tokens["userId"].as_i64().unwrap(),
        "the two servers resolved a different caller"
    );

    let welder_id = first_welder_id(&client, &reference, &reference_tokens).await;
    let rust_welder_id = first_welder_id(&client, &rust, &rust_tokens).await;
    assert_eq!(
        welder_id, rust_welder_id,
        "the two servers do not see the same first welder"
    );

    let drawing_id = first_drawing_id(&client, &reference, &project, &reference_tokens).await;
    assert_eq!(
        drawing_id,
        first_drawing_id(&client, &rust, &project, &rust_tokens).await,
        "the two servers do not see the same first drawing"
    );
    let (joint_drawing, joint_no) =
        first_joint_with_events(&client, &reference, &project, &reference_tokens).await;
    assert_eq!(
        (joint_drawing.clone(), joint_no.clone()),
        first_joint_with_events(&client, &rust, &project, &rust_tokens).await,
        "the two servers do not see the same joint with history"
    );

    let mut failures = 0;
    for template in READ_PATHS {
        let path = template
            .replace("{project}", &project)
            .replace("{welder}", &welder_id.to_string())
            .replace("{user}", &user_id.to_string())
            .replace("{drawing}", &drawing_id.to_string())
            .replace("{dn}", &joint_drawing)
            .replace("{jn}", &joint_no);
        let mut reference_body = get(&client, &reference, &path, &reference_tokens).await;
        let mut rust_body = get(&client, &rust, &path, &rust_tokens).await;
        normalise(&path, &mut reference_body);
        normalise(&path, &mut rust_body);
        if reference_body == rust_body {
            println!("PASS {path}");
        } else {
            failures += 1;
            eprintln!("DIFF {path}");
            eprintln!("  .NET: {reference_body}");
            eprintln!("  Rust: {rust_body}");
        }
    }

    for (base, tokens) in [(&reference, &reference_tokens), (&rust, &rust_tokens)] {
        let response = client
            .post(format!("{base}/api/v1/auth/logout"))
            .bearer_auth(tokens["accessToken"].as_str().unwrap())
            .header("Idempotency-Key", uuid::Uuid::new_v4().to_string())
            .send()
            .await
            .expect("logout request");
        assert!(
            response.status().is_success(),
            "logout failed: {response:?}"
        );
    }

    println!("TOTAL {failures} / {}", READ_PATHS.len());
    if failures > 0 {
        std::process::exit(1);
    }
}

/// Remove only the fields that describe the SERVER, not the rows it read.
/// generatedAtUtc and serverTime are wall-clock readings; nextCursor encodes
/// that clock when an answer is complete. Cursor byte-compatibility is proved
/// separately by the unit tests in wms-server::changes, so removing it here
/// does not hide a cursor difference from the gate.
fn normalise(path: &str, body: &mut Value) {
    // Both hosts update last_used_at on the shared auth_session row as they
    // answer. Comparing it would report which request ran second, not a parity
    // difference; the remaining session facts must still match field for field.
    if path.ends_with("/sessions") {
        if let Some(items) = body.as_array_mut() {
            for item in items {
                if let Some(object) = item.as_object_mut() {
                    object.remove("lastUsedAt");
                }
            }
        }
        return;
    }
    let Some(object) = body.as_object_mut() else {
        return;
    };
    if path.ends_with("/dashboard") {
        object.remove("generatedAtUtc");
    }
    if path.contains("/changes") {
        object.remove("serverTime");
        object.remove("nextCursor");
    }
}

async fn sign_in(client: &reqwest::Client, base: &str, username: &str, password: &str) -> Value {
    let response = client
        .post(format!("{base}/api/v1/auth/login"))
        .json(&serde_json::json!({
            "username": username,
            "password": password,
            "deviceLabel": "Rust shadow-read gate",
        }))
        .send()
        .await
        .expect("login request");
    assert!(response.status().is_success(), "login failed: {response:?}");
    response.json().await.expect("login JSON")
}

/// The first welder is the anchor for every workforce read path. Both servers
/// must resolve the SAME welder or a pass would prove nothing about parity.
async fn first_welder_id(client: &reqwest::Client, base: &str, tokens: &Value) -> i64 {
    let body = get(client, base, "/api/v1/welders?page=1&pageSize=1", tokens).await;
    body["items"][0]["id"]
        .as_i64()
        .expect("a welder is required for the workforce shadow paths")
}

/// The first drawing id, from the register both hosts read.
async fn first_drawing_id(
    client: &reqwest::Client,
    base: &str,
    project: &str,
    tokens: &Value,
) -> i64 {
    let path = format!("/api/v1/projects/{project}/drawings?page=1&pageSize=25");
    let body = get(client, base, &path, tokens).await;
    body["items"][0]["id"]
        .as_i64()
        .expect("a drawing is required for the drawing detail shadow path")
}

/// A joint that already has stage history, so the events path compares real
/// rows instead of two empty arrays.
async fn first_joint_with_events(
    client: &reqwest::Client,
    base: &str,
    project: &str,
    tokens: &Value,
) -> (String, String) {
    let path = format!("/api/v1/projects/{project}/joint-production?page=1&pageSize=25");
    let body = get(client, base, &path, tokens).await;
    let items = body["items"].as_array().expect("joint list is an array");
    for item in items {
        if item["stages"]
            .as_array()
            .is_some_and(|stages| !stages.is_empty())
        {
            return (
                item["weldMapDrawingNo"].as_str().unwrap().to_string(),
                item["jointNo"].as_str().unwrap().to_string(),
            );
        }
    }
    panic!("a joint with stage history is required for the events shadow path")
}

async fn get(client: &reqwest::Client, base: &str, path: &str, tokens: &Value) -> Value {
    let response = client
        .get(format!("{base}{path}"))
        .bearer_auth(tokens["accessToken"].as_str().unwrap())
        .send()
        .await
        .expect("read request");
    assert!(
        response.status().is_success(),
        "GET {path} failed: {response:?}"
    );
    response.json().await.expect("read JSON")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn changes_window_removes_only_the_clock_fields() {
        let mut body = json!({
            "changes": [{
                "entity": "welder",
                "id": 4,
                "projectCode": null,
                "updatedAt": "2026-11-28T09:45:37Z",
                "deleted": false
            }],
            "serverTime": "2026-11-28T09:45:38Z",
            "hasMore": false,
            "nextCursor": "clock-derived-token"
        });
        normalise("/api/v1/changes?pageSize=25", &mut body);
        assert_eq!(body["changes"][0]["entity"], "welder");
        assert_eq!(body["changes"][0]["updatedAt"], "2026-11-28T09:45:37Z");
        assert_eq!(body["changes"][0]["projectCode"], Value::Null);
        assert_eq!(body["hasMore"], false);
        assert!(body.get("serverTime").is_none());
        assert!(body.get("nextCursor").is_none());
    }

    #[test]
    fn dashboard_window_keeps_every_derived_number() {
        let mut body = json!({
            "generatedAtUtc": "2026-11-28T09:45:38Z",
            "pipeline": { "totalJoints": 3 }
        });
        normalise("/api/v1/projects/P/dashboard", &mut body);
        assert!(body.get("generatedAtUtc").is_none());
        assert_eq!(body["pipeline"]["totalJoints"], 3);
    }

    #[test]
    fn session_window_drops_only_the_activity_stamp() {
        let mut body = json!([{
            "id": 5,
            "deviceLabel": "Office",
            "issuedAt": "2026-11-30T01:00:00Z",
            "lastUsedAt": "2026-11-30T02:00:00Z",
            "isCurrent": false
        }]);
        normalise("/api/v1/users/7/sessions", &mut body);
        assert_eq!(body[0]["id"], 5);
        assert_eq!(body[0]["deviceLabel"], "Office");
        assert_eq!(body[0]["issuedAt"], "2026-11-30T01:00:00Z");
        assert_eq!(body[0]["isCurrent"], false);
        assert!(body[0].get("lastUsedAt").is_none());
    }

    #[test]
    fn both_change_feeds_are_in_the_shadow_gate() {
        assert!(READ_PATHS.contains(&"/api/v1/changes?pageSize=25"));
        assert!(READ_PATHS.contains(&"/api/v1/projects/{project}/changes?pageSize=25"));
    }

    #[test]
    fn both_task_list_variants_are_in_the_shadow_gate() {
        assert!(READ_PATHS.contains(&"/api/v1/tasks?page=1&pageSize=25"));
        assert!(READ_PATHS.contains(&"/api/v1/tasks?status=Open&page=1&pageSize=25"));
    }

    #[test]
    fn user_read_paths_are_in_the_shadow_gate() {
        assert!(READ_PATHS.contains(&"/api/v1/users"));
        assert!(READ_PATHS.contains(&"/api/v1/users/{user}/sessions"));
    }

    #[test]
    fn qc_read_paths_are_in_the_shadow_gate() {
        assert!(
            READ_PATHS.contains(&"/api/v1/projects/{project}/qc/inspections?page=1&pageSize=25")
        );
        assert!(READ_PATHS.contains(&"/api/v1/projects/{project}/qc/holds?page=1&pageSize=25"));
    }

    #[test]
    fn notification_and_attachment_reads_are_in_the_shadow_gate() {
        for path in [
            "/api/v1/notifications?page=1&pageSize=25",
            "/api/v1/notifications?type=CertificateExpiring&page=1&pageSize=25",
            "/api/v1/attachments?page=1&pageSize=25",
            "/api/v1/attachments?welderId={welder}&page=1&pageSize=25",
        ] {
            assert!(READ_PATHS.contains(&path), "missing read path {path}");
        }
    }

    #[test]
    fn workforce_reads_are_in_the_shadow_gate() {
        for path in [
            "/api/v1/welders/{welder}/employment",
            "/api/v1/welders/{welder}/availability/blocks",
            "/api/v1/welders/{welder}/availability?on=2026-01-15",
            "/api/v1/welders/{welder}/training",
            "/api/v1/welders/{welder}/readiness?on=2026-01-15",
        ] {
            assert!(READ_PATHS.contains(&path), "missing workforce path {path}");
        }
    }
}
