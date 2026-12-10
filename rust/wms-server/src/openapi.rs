//! Pure-Rust OpenAPI catalogue generated directly from the mounted Axum router.
//!
//! <para>The router registers every route through a single `RouteBuilder` so the
//! published `/openapi/v1.json` document can never drift from what this server
//! actually answers. In read-only mode (`WMS_ENABLE_WRITES=false`), write routes
//! are omitted from both the router and this document.</para>

use std::collections::BTreeSet;

use serde_json::{Map, Value, json};

/// One verb mounted on a route template by the router.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountedRoute {
    /// Public URL path documented in OpenAPI (e.g. `/api/v1/tasks/{id}:done`).
    pub public_path: &'static str,
    /// The path template as mounted by Axum (e.g. `/api/v1/tasks/{id}`).
    pub template: &'static str,
    /// Lowercase HTTP verb (`get`, `post`, `patch`, `put`, `delete`).
    pub verb: &'static str,
    /// Domain tag shown in OpenAPI tooling.
    pub tag: &'static str,
    /// True when mounted only while `WMS_ENABLE_WRITES` is enabled.
    pub is_write: bool,
}

/// The OpenAPI 3.1 document published at `GET /openapi/v1.json`.
#[derive(Debug, Clone)]
pub struct Catalogue {
    document: Value,
}

impl Catalogue {
    /// Build an OpenAPI document from the exact list of routes mounted on a
    /// router instance.
    pub fn from_routes(routes: &[MountedRoute]) -> Self {
        let mut paths: Map<String, Value> = Map::new();
        let mut tags: BTreeSet<&'static str> = BTreeSet::new();

        for route in routes {
            tags.insert(route.tag);
            let entry = paths
                .entry(route.public_path.to_string())
                .or_insert_with(|| Value::Object(Map::new()));
            let Some(entry) = entry.as_object_mut() else {
                continue;
            };
            let mut operation = Map::new();
            operation.insert("tags".to_string(), json!([route.tag]));
            operation.insert(
                "x-wms-router-template".to_string(),
                Value::String(route.template.to_string()),
            );
            if route.is_write {
                operation.insert("x-wms-write".to_string(), Value::Bool(true));
            }
            operation.insert(
                "responses".to_string(),
                json!({"200": {"description": "OK"}}),
            );
            entry.insert(route.verb.to_string(), Value::Object(operation));
        }

        let tag_objects: Vec<Value> = tags.into_iter().map(|name| json!({"name": name})).collect();

        let document = json!({
            "openapi": "3.1.1",
            "info": {
                "title": "WMS.Server | v1",
                "version": "1.0.0",
            },
            "servers": [{"url": "http://127.0.0.1:5233/"}],
            "tags": tag_objects,
            "paths": Value::Object(paths),
        });

        Self { document }
    }

    pub fn to_json(&self) -> Value {
        self.document.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routes::router::describe_routes;

    #[test]
    fn full_router_registers_over_one_hundred_unique_operations() {
        let routes = describe_routes(true);
        assert!(
            routes.len() >= 100,
            "expected at least 100 operations, found {}",
            routes.len()
        );
        let mut seen = BTreeSet::new();
        for route in &routes {
            assert!(
                seen.insert((route.verb, route.public_path)),
                "duplicate route registered: {} {}",
                route.verb,
                route.public_path
            );
        }
    }

    #[test]
    fn read_only_catalogue_omits_write_operations() {
        let full = Catalogue::from_routes(&describe_routes(true)).to_json();
        let read_only = Catalogue::from_routes(&describe_routes(false)).to_json();

        let full_qc = full["paths"]["/api/v1/projects/{code}/qc/inspections"]
            .as_object()
            .expect("qc inspections path");
        assert!(full_qc.contains_key("get"));
        assert!(full_qc.contains_key("post"));

        let ro_qc = read_only["paths"]["/api/v1/projects/{code}/qc/inspections"]
            .as_object()
            .expect("qc inspections path stays mounted for reads");
        assert!(ro_qc.contains_key("get"));
        assert!(!ro_qc.contains_key("post"));
    }

    #[test]
    fn catalogue_preserves_data_control_and_qc_paths() {
        let doc = Catalogue::from_routes(&describe_routes(true)).to_json();
        let paths = doc["paths"].as_object().expect("paths object");
        for expected in [
            "/healthz",
            "/readyz",
            "/openapi/v1.json",
            "/api/v1/projects/{code}/data-control:export",
            "/api/v1/projects/{code}/data-control:import",
            "/api/v1/projects/{code}/data-control/rows:batch",
            "/api/v1/projects/{code}/qc/amendments",
            "/api/v1/projects/{code}/qc/amendments/{tail}",
            "/api/v1/projects/{code}/qc/orphan-joints",
            "/api/v1/projects/{code}/wps",
        ] {
            assert!(paths.contains_key(expected), "missing {expected}");
        }
    }
}
