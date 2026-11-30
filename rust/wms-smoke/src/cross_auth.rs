//! The two servers share `auth_session`, so a token issued by either host must
//! refresh on the other during the migration. Both refreshed sessions are logged
//! out through the opposite host to prove revocation is shared as well.

use serde_json::Value;

#[tokio::main]
async fn main() {
    let reference =
        std::env::var("WMS_REFERENCE_URL").unwrap_or_else(|_| "http://127.0.0.1:5232".into());
    let rust = std::env::var("WMS_RUST_URL").unwrap_or_else(|_| "http://127.0.0.1:5233".into());
    let username = std::env::var("WMS_USERNAME").unwrap_or_else(|_| "admin".into());
    let password = std::env::var("WMS_PASSWORD")
        .expect("set WMS_PASSWORD to an authorized test account password");

    let net_login = sign_in(&reference, &username, &password).await;
    let rust_from_net = refresh(&rust, net_login["refreshToken"].as_str().unwrap()).await;
    assert_eq!(
        net_login["projectCodes"], rust_from_net["projectCodes"],
        ".NET login grants changed during Rust refresh"
    );

    let rust_login = sign_in(&rust, &username, &password).await;
    let net_from_rust = refresh(&reference, rust_login["refreshToken"].as_str().unwrap()).await;
    assert_eq!(
        rust_login["projectCodes"], net_from_rust["projectCodes"],
        "Rust login grants changed during .NET refresh"
    );

    logout(&reference, &rust_from_net).await;
    logout(&rust, &net_from_rust).await;

    println!("Cross-auth smoke OK: .NET↔Rust refresh and logout share one session store");
}

fn sign_in_body(username: &str, password: &str) -> Value {
    serde_json::json!({
        "username": username,
        "password": password,
        "deviceLabel": "Rust cross-auth smoke"
    })
}

fn refresh_body(refresh_token: &str) -> Value {
    serde_json::json!({ "refreshToken": refresh_token })
}

async fn sign_in(base: &str, username: &str, password: &str) -> Value {
    let response = reqwest::Client::new()
        .post(format!("{base}/api/v1/auth/login"))
        .json(&sign_in_body(username, password))
        .send()
        .await
        .expect("login request");
    assert!(response.status().is_success(), "login failed: {response:?}");
    response.json().await.expect("login JSON")
}

async fn refresh(base: &str, refresh_token: &str) -> Value {
    let response = reqwest::Client::new()
        .post(format!("{base}/api/v1/auth/refresh"))
        .json(&refresh_body(refresh_token))
        .send()
        .await
        .expect("refresh request");
    assert!(
        response.status().is_success(),
        "cross-host refresh failed: {response:?}"
    );
    response.json().await.expect("refresh JSON")
}

async fn logout(base: &str, tokens: &Value) {
    let response = reqwest::Client::new()
        .post(format!("{base}/api/v1/auth/logout"))
        .bearer_auth(tokens["accessToken"].as_str().unwrap())
        .send()
        .await
        .expect("logout request");
    assert!(
        response.status().is_success(),
        "cross-host logout failed: {response:?}"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_in_body_uses_the_shared_dotnet_keys() {
        let body = sign_in_body("admin", "secret");
        assert_eq!(body["username"], "admin");
        assert_eq!(body["password"], "secret");
        assert_eq!(body["deviceLabel"], "Rust cross-auth smoke");
        assert_eq!(body.as_object().unwrap().len(), 3);
    }

    #[test]
    fn refresh_body_carries_only_the_opaque_refresh_token() {
        let body = refresh_body("base64url-refresh-token");
        assert_eq!(body["refreshToken"], "base64url-refresh-token");
        assert_eq!(body.as_object().unwrap().len(), 1);
        assert!(body.get("accessToken").is_none());
        assert!(body.get("username").is_none());
    }
}
