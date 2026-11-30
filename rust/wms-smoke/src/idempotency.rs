//! Proves the idempotency middleware against a real Rust server without leaving
//! sessions behind. Rotation and key-reuse checks use independent sessions so a
//! reuse detection that revokes the user's sessions cannot invalidate a later gate.

use serde_json::Value;

#[tokio::main]
async fn main() {
    let base = std::env::var("WMS_RUST_URL").unwrap_or_else(|_| "http://127.0.0.1:5233".into());
    let username = std::env::var("WMS_USERNAME").unwrap_or_else(|_| "admin".into());
    let password = std::env::var("WMS_PASSWORD")
        .expect("set WMS_PASSWORD to an authorized test account password");
    let client = reqwest::Client::new();

    for body in [
        serde_json::json!({ "refreshToken": "not-a-session" }),
        serde_json::json!({}),
    ] {
        let invalid = post(
            &client,
            &base,
            "/api/v1/auth/refresh",
            &body,
            Some(&uuid::Uuid::new_v4().to_string()),
            None,
        )
        .await;
        assert_eq!(invalid.0, 401, "unknown refresh failed: {invalid:?}");
        let error = &serde_json::from_slice::<Value>(&invalid.2).unwrap()["error"];
        assert_eq!(error["code"], "invalid_refresh");
        assert_eq!(error["message"], "The session is no longer valid.");
    }

    let rotation_owner = sign_in(&client, &base, &username, &password).await;
    let rotation_caller = sign_in(&client, &base, &username, &password).await;
    let rotation_key = uuid::Uuid::new_v4().to_string();
    let rotation_body = serde_json::json!({ "refreshToken": rotation_owner["refreshToken"] });
    let first = post(
        &client,
        &base,
        "/api/v1/auth/refresh",
        &rotation_body,
        Some(&rotation_key),
        Some(rotation_caller["accessToken"].as_str().unwrap()),
    )
    .await;
    let second = post(
        &client,
        &base,
        "/api/v1/auth/refresh",
        &rotation_body,
        Some(&rotation_key),
        Some(rotation_caller["accessToken"].as_str().unwrap()),
    )
    .await;
    assert_eq!(first.0, 200, "first refresh failed: {first:?}");
    assert_eq!(second.0, 200, "replay failed: {second:?}");
    assert_eq!(first.2, second.2, "replay changed the response bytes");
    assert_eq!(
        second.1.get("idempotent-replay").map(String::as_str),
        Some("true"),
        "replay header is missing"
    );

    let reused_refresh = post(
        &client,
        &base,
        "/api/v1/auth/refresh",
        &rotation_body,
        Some(&uuid::Uuid::new_v4().to_string()),
        None,
    )
    .await;
    assert_eq!(
        reused_refresh.0, 401,
        "a rotated refresh token must be refused: {reused_refresh:?}"
    );
    let reuse_error = &serde_json::from_slice::<Value>(&reused_refresh.2).unwrap()["error"];
    assert_eq!(reuse_error["code"], "reuse_detected");
    assert_eq!(
        reuse_error["message"],
        "This session was ended because its credentials may have been copied. Sign in again."
    );

    // Only successful responses are stored. The anonymous login above owns
    // this key, so a different authenticated user cannot replay or reuse it.
    let replay_caller = sign_in(&client, &base, &username, &password).await;
    let login_body = serde_json::json!({
        "username": username,
        "password": password,
        "deviceLabel": "Rust idempotency smoke"
    });
    let anonymous_key = uuid::Uuid::new_v4().to_string();
    let anonymous_login = post(
        &client,
        &base,
        "/api/v1/auth/login",
        &login_body,
        Some(&anonymous_key),
        None,
    )
    .await;
    assert_eq!(
        anonymous_login.0, 200,
        "anonymous login failed: {anonymous_login:?}"
    );

    let key_reuse = post(
        &client,
        &base,
        "/api/v1/auth/login",
        &serde_json::json!({
            "username": username,
            "password": format!("different-password-{anonymous_key}"),
            "deviceLabel": "same key, different bytes"
        }),
        Some(&anonymous_key),
        Some(replay_caller["accessToken"].as_str().unwrap()),
    )
    .await;
    assert_eq!(
        key_reuse.0, 409,
        "different bytes must be refused: {key_reuse:?}"
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&key_reuse.2).unwrap()["error"]["code"],
        "idempotency_key_reuse"
    );

    let anonymous = post(
        &client,
        &base,
        "/api/v1/auth/login",
        &login_body,
        Some(&anonymous_key),
        None,
    )
    .await;
    assert_eq!(
        anonymous.0, 401,
        "anonymous replay must be refused: {anonymous:?}"
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&anonymous.2).unwrap()["error"]["code"],
        "not_signed_in"
    );

    let anonymous_reuse = post(
        &client,
        &base,
        "/api/v1/auth/login",
        &serde_json::json!({
            "username": username,
            "password": format!("different-password-{anonymous_key}"),
            "deviceLabel": "same key, different bytes"
        }),
        Some(&anonymous_key),
        None,
    )
    .await;
    assert_eq!(
        anonymous_reuse.0, 401,
        "anonymous key reuse must be refused: {anonymous_reuse:?}"
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&anonymous_reuse.2).unwrap()["error"]["code"],
        "not_signed_in"
    );

    logout(&client, &base, &replay_caller).await;
    let anonymous_tokens =
        serde_json::from_slice::<Value>(&anonymous_login.2).expect("anonymous login JSON");
    logout(&client, &base, &anonymous_tokens).await;

    println!("Rust idempotency smoke OK: replay, refresh parity, reuse=409, anonymous=401");
}

async fn sign_in(client: &reqwest::Client, base: &str, username: &str, password: &str) -> Value {
    let response = client
        .post(format!("{base}/api/v1/auth/login"))
        .json(&serde_json::json!({
            "username": username,
            "password": password,
            "deviceLabel": "Rust idempotency smoke"
        }))
        .send()
        .await
        .expect("login request");
    assert!(response.status().is_success(), "login failed: {response:?}");
    response.json().await.expect("login JSON")
}

async fn post(
    client: &reqwest::Client,
    base: &str,
    path: &str,
    body: &Value,
    key: Option<&str>,
    access_token: Option<&str>,
) -> (
    reqwest::StatusCode,
    std::collections::HashMap<String, String>,
    Vec<u8>,
) {
    let mut request = client.post(format!("{base}{path}")).json(body);
    if let Some(key) = key {
        request = request.header("Idempotency-Key", key);
    }
    if let Some(token) = access_token {
        request = request.bearer_auth(token);
    }
    let response = request.send().await.expect("POST request");
    let status = response.status();
    let headers = response
        .headers()
        .iter()
        .filter_map(|(name, value)| {
            value
                .to_str()
                .ok()
                .map(|value| (name.as_str().to_ascii_lowercase(), value.to_string()))
        })
        .collect();
    let bytes = response.bytes().await.expect("response bytes").to_vec();
    (status, headers, bytes)
}

async fn logout(client: &reqwest::Client, base: &str, tokens: &Value) {
    let response = client
        .post(format!("{base}/api/v1/auth/logout"))
        .bearer_auth(tokens["accessToken"].as_str().unwrap())
        .send()
        .await
        .expect("logout request");
    assert!(
        response.status().is_success(),
        "logout failed: {response:?}"
    );
}
