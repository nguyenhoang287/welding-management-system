//! Server identity shared by cache keys, queued writes and change cursors.
//!
//! <para>A desktop can be repointed from production to staging or another company.
//! Paths are identical in both places, so a path-only cache or unscoped queue can
//! silently show one server's rows while sending edits to another.</para>

use serde::{Deserialize, Serialize};

/// A canonical scheme/host/port origin. Userinfo, path, query and fragment are
/// deliberately discarded: requests are built by joining API paths onto it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ServerOrigin(String);

impl ServerOrigin {
    pub fn parse(value: &str) -> Result<Self, String> {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            return Err("A server origin is required.".into());
        }
        // The URL parser lowercases scheme and host, removes a default port and
        // normalises an explicit trailing slash. Paths remain case-sensitive.
        let mut url = reqwest::Url::parse(trimmed).map_err(|error| error.to_string())?;
        if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
            return Err("The server origin must be an absolute HTTP(S) URL.".into());
        }
        url.set_path("/");
        url.set_query(None);
        url.set_fragment(None);
        Ok(Self(url.origin().ascii_serialization()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for ServerOrigin {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl TryFrom<&str> for ServerOrigin {
    type Error = String;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        Self::parse(value)
    }
}

impl TryFrom<String> for ServerOrigin {
    type Error = String;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl From<ServerOrigin> for String {
    fn from(origin: ServerOrigin) -> Self {
        origin.0
    }
}

/// `origin|path?query` keeps invalidation a prefix operation. The separator is
/// outside an origin, and the path is left exactly as the API supplied it.
pub fn scoped_cache_key(origin: &ServerOrigin, key: &str) -> String {
    format!("{origin}|{key}")
}

pub fn scoped_prefixes(origin: &ServerOrigin, prefixes: &[String]) -> Vec<String> {
    prefixes
        .iter()
        .map(|prefix| scoped_cache_key(origin, prefix))
        .collect()
}

/// The wire path+query key, with query pairs sorted but otherwise untouched.
/// Percent-encoding is not decoded: the API's encoded path is the resource.
pub fn request_key(path: &str) -> String {
    let (path, query) = path.split_once('?').unwrap_or((path, ""));
    let normalised = normalise_path(path);
    let mut pairs: Vec<&str> = query.split('&').filter(|pair| !pair.is_empty()).collect();
    pairs.sort_unstable();
    if pairs.is_empty() {
        normalised
    } else {
        format!("{normalised}?{}", pairs.join("&"))
    }
}

pub(crate) fn normalise_path(path: &str) -> String {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return "/".into();
    }
    let with_leading = if trimmed.starts_with('/') {
        trimmed.to_string()
    } else {
        format!("/{trimmed}")
    };
    if with_leading.len() > 1 {
        with_leading.trim_end_matches('/').to_string()
    } else {
        with_leading
    }
}

/// Auth and file transfers are not ordinary cached JSON reads. A report download
/// can have `format=` instead of `:export`, so this guard lives beside key
/// construction rather than in every screen.
pub fn is_cacheable_get(path: &str) -> bool {
    let path = request_key(path);
    let route = path.split('?').next().unwrap_or(&path);
    let lower = route.to_ascii_lowercase();
    !lower.starts_with("/api/v1/auth/")
        && !lower.starts_with("/api/v1/auth")
        && !matches!(
            lower.as_str(),
            "/readyz" | "/healthz" | "/api/v1/readyz" | "/api/v1/healthz" | "/api/v1/me"
        )
        && !lower.contains(":export")
        && !lower.contains(":import")
        && !lower.contains(":report")
        && !lower.contains("/download")
        && !lower.contains("/content")
        && !lower.contains("/attachments/")
}

/// Only business JSON writes belong in the outbox. Authentication and multipart
/// imports have connection/file semantics that cannot survive a restart safely.
pub fn is_queueable_write(method: &str, path: &str) -> bool {
    if !matches!(
        method.to_ascii_uppercase().as_str(),
        "POST" | "PATCH" | "PUT" | "DELETE"
    ) {
        return false;
    }
    let route = request_key(path);
    let lower = route
        .split('?')
        .next()
        .unwrap_or(&route)
        .to_ascii_lowercase();
    !lower.starts_with("/api/v1/auth/")
        && !lower.starts_with("/api/v1/auth")
        && !lower.contains(":import")
        && !lower.contains(":export")
        && !lower.contains(":report")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_normalises_only_the_authority() {
        let a = ServerOrigin::parse("HTTP://LOCALHOST:80/").unwrap();
        let b = ServerOrigin::parse("http://localhost").unwrap();
        assert_eq!(a, b);
        assert_eq!(
            ServerOrigin::parse("https://EXAMPLE.com:443/a?q=1#x").unwrap(),
            ServerOrigin::parse("https://example.com").unwrap()
        );
        assert_ne!(
            ServerOrigin::parse("http://localhost:5232").unwrap(),
            ServerOrigin::parse("http://localhost:5233").unwrap()
        );
        assert!(ServerOrigin::parse("file:///tmp/wms").is_err());
    }

    #[test]
    fn cache_keys_are_path_and_sorted_query_inside_the_origin() {
        assert_eq!(
            request_key("/api/v1/welders?page=2&status=Open"),
            request_key("api/v1/welders/?status=Open&page=2")
        );
        let origin = ServerOrigin::parse("http://a").unwrap();
        assert_eq!(
            scoped_cache_key(&origin, &request_key("/x?b=2&a=1")),
            "http://a|/x?a=1&b=2"
        );
    }

    #[test]
    fn auth_health_and_file_routes_never_enter_the_cache_or_queue() {
        for path in [
            "/api/v1/auth/login",
            "/api/v1/me",
            "/readyz",
            "/healthz",
            "/api/v1/welders:export",
            "/api/v1/projects/P/qc/jobs/1:report?format=pdf",
            "/api/v1/welders/7/attachments/3/download",
        ] {
            assert!(!is_cacheable_get(path), "{path}");
        }
        for path in ["/api/v1/auth/login", "/api/v1/materials:import"] {
            assert!(!is_queueable_write("POST", path), "{path}");
        }
        assert!(is_queueable_write("PATCH", "/api/v1/tasks/17"));
    }
}
