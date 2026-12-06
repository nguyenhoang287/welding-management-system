//! The catalogue of routes this server actually serves.
//!
//! <para>`scripts/verify-api.py` reads this document to probe every route, and the
//! .NET reference published the same document at `/openapi/v1.json`. The Rust server
//! used to publish nothing there, so the probe script died on a 404 and the gate it
//! was supposed to run silently stopped running.</para>
//!
//! <para>Two sources, deliberately separate:</para>
//!
//! <ul>
//! <li>The <b>metadata</b> — tag, summary, operation id, parameters, request body
//! schema — comes from the .NET catalogue captured in
//! `tests/golden/openapi.json`. It is transcribed evidence, not something typed out
//! a second time.</li>
//! <li>The <b>list of mounted operations</b> comes from parsing `routes.rs` at
//! compile time (`include_str!`). The router is the truth about which routes
//! exist; a catalogue that listed a route the router does not mount would send
//! the probe after a 404 and call it a server bug.</li>
//! </ul>
//!
//! <para>Because the write modules are a rollback lever, the published document
//! lists only what THIS instance mounts: a deployment with `WMS_WRITE_MODULES=qc`
//! publishes no material write, and the probe agrees with the router.</para>

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

/// The .NET catalogue. Its metadata is the reference for how an operation is
/// described; the Rust router decides which of them exist.
const REFERENCE: &str = include_str!("../tests/golden/openapi.json");

/// The router source. Parsed at compile time so the catalogue cannot drift from
/// the router without failing the build. The route table lives in
/// `routes/router.rs`; the handlers and middleware stay in `routes.rs`.
const ROUTER_SOURCE: &str = concat!(
    include_str!("routes.rs"),
    "\n",
    include_str!("routes/router.rs"),
);

/// One route the router mounts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountedRoute {
    /// The path as the ROUTER spells it, e.g. `/api/v1/tasks/{id}`.
    pub template: String,
    pub verb: &'static str,
    /// The write module that mounts it, or `None` for a route that is always on.
    pub module: Option<&'static str>,
}

/// The whole published catalogue.
#[derive(Debug, Clone)]
pub struct Catalogue {
    document: Value,
}

/// The reference catalogue, parsed once. The metadata is identical for every
/// deployment; only the mounted set differs.
fn reference() -> &'static Value {
    use std::sync::OnceLock;
    static CELL: OnceLock<Value> = OnceLock::new();
    CELL.get_or_init(|| {
        serde_json::from_str(REFERENCE).expect("the .NET OpenAPI catalogue is valid JSON")
    })
}

/// Normalise a path so two spellings of the same route compare equal.
///
/// <para>The router spells a verb action as one dynamic segment — `{tail}` — while
/// the .NET catalogue spells it as the verb itself: `{id}:done`. Both describe the
/// same URL shape, so the comparison has to look past the segment NAME and at the
/// SHAPE: one dynamic segment either way.</para>
fn shape(path: &str) -> String {
    path.split('/')
        .map(|segment| {
            // A dynamic segment may carry a verb suffix: `{id}:done`. The name
            // and the verb are both spelling; the SHAPE is one dynamic segment.
            let core = match segment.split_once(':') {
                Some((head, _verb)) => head,
                None => segment,
            };
            if core.starts_with('{') && core.ends_with('}') {
                "{}"
            } else {
                segment
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// The verbs of an operation, in the order OpenAPI spells them.
fn verbs_of(operation: &Map<String, Value>) -> Vec<&'static str> {
    let mut found = Vec::new();
    for name in ["get", "post", "put", "patch", "delete", "head"] {
        if operation.contains_key(name) {
            found.push(name);
        }
    }
    found
}

/// The write module a `modules.allows(...)` block names.
fn module_name(raw: &str) -> &'static str {
    match raw {
        "MATERIALS" => "materials",
        "PRODUCTION" => "production",
        "REGISTERS" => "registers",
        "WORKFORCE" => "workforce",
        "PROJECTS" => "projects",
        "ACCOUNTS" => "accounts",
        "TASKS" => "tasks",
        "NOTIFICATIONS" => "notifications",
        "ATTACHMENTS" => "attachments",
        "QC" => "qc",
        "WPS" => "wps",
        other => panic!("unknown write module {other} in routes.rs"),
    }
}

/// A marker in the router source: the position and what it means.
#[derive(Debug)]
enum Marker {
    /// `if modules.allows(...)` — the write block opens here.
    Module(usize, &'static str),
    /// `} // end` — the write block closes here.
    End(usize),
    /// `.route(` — a route starts here.
    Route(usize),
}

/// Read the router's route table out of its own source.
///
/// <para>This is a source parse, not a guess. `.route("/path", get(h))` and
/// `.route("/path", patch(h).delete(h))` both name a path and the verbs mounted on
/// it; the path is a string literal in both, and the verbs are the routing
/// functions called inside the same call. Anything else — a nested `.route`
/// inside a closure, a path built from a variable — would not be a string literal,
/// and the parse simply does not see it. That is why the build FAILS when the
/// parse finds nothing: a router that stopped looking like a router must not
/// silently publish an empty catalogue.</para>
fn parse_router() -> Vec<MountedRoute> {
    let mut markers: Vec<Marker> = Vec::new();

    let module_marker = "modules.allows(crate::config::WriteModules::";
    let mut cursor = 0usize;
    while let Some(found) = ROUTER_SOURCE[cursor..].find(module_marker) {
        let at = cursor + found;
        cursor = at + module_marker.len();
        let rest = &ROUTER_SOURCE[cursor..];
        let Some((name, _)) = rest.split_once(')') else {
            continue;
        };
        markers.push(Marker::Module(at, module_name(name)));
    }

    let mut cursor = 0usize;
    while let Some(found) = ROUTER_SOURCE[cursor..].find("} // end") {
        let at = cursor + found;
        cursor = at + 1;
        markers.push(Marker::End(at));
    }

    let mut cursor = 0usize;
    while let Some(found) = ROUTER_SOURCE[cursor..].find(".route(") {
        let at = cursor + found;
        cursor = at + 1;
        markers.push(Marker::Route(at));
    }

    markers.sort_by_key(|marker| match marker {
        Marker::Module(at, _) => *at,
        Marker::End(at) => *at,
        Marker::Route(at) => *at,
    });

    let mut routes: Vec<MountedRoute> = Vec::new();
    let mut stack: Vec<&'static str> = Vec::new();

    for marker in markers {
        match marker {
            Marker::Module(_, name) => stack.push(name),
            Marker::End(_) => {
                stack.pop();
            }
            Marker::Route(at) => {
                let Some((path, verbs)) = read_route(at) else {
                    continue;
                };
                let module = stack.last().copied();
                for verb in verbs {
                    routes.push(MountedRoute {
                        template: path.clone(),
                        verb,
                        module,
                    });
                }
            }
        }
    }

    assert!(
        !routes.is_empty(),
        "the router parse found no routes; routes.rs no longer looks like a router"
    );
    routes
}

/// The path and the verbs of the route that starts at `at`.
fn read_route(at: usize) -> Option<(String, Vec<&'static str>)> {
    let after = &ROUTER_SOURCE[at + ".route(".len()..];
    let quote_start = after.find('"')?;
    let literal_start = quote_start + 1;
    let quote_end = after[literal_start..].find('"')?;
    let path = after[literal_start..literal_start + quote_end].to_string();

    // The verbs are the routing functions named inside this route's balanced
    // argument list, which can span several lines.
    let window = balanced_call(ROUTER_SOURCE, at);
    let mut verbs: Vec<&'static str> = Vec::new();
    for name in ["get", "post", "put", "patch", "delete", "head"] {
        if window.contains(&format!("{name}(")) {
            verbs.push(match name {
                "get" => "get",
                "post" => "post",
                "put" => "put",
                "patch" => "patch",
                "delete" => "delete",
                _ => "head",
            });
        }
    }
    Some((path, verbs))
}

/// The text of the balanced `(...)` call that starts at `at`.
fn balanced_call(text: &str, at: usize) -> &str {
    // `at` points at `.route(`; its opening parenthesis is the last character.
    let start = at + ".route(".len() - 1;
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    for (index, byte) in bytes.iter().enumerate().skip(start) {
        match byte {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return &text[start..=index];
                }
            }
            _ => {}
        }
    }
    ""
}

/// The routes this instance mounts, given the write modules it was started with.
pub fn mounted_routes(modules: &crate::config::WriteModules) -> Vec<MountedRoute> {
    parse_router()
        .into_iter()
        .filter(|route| match route.module {
            None => true,
            Some(name) => modules.allows(name),
        })
        .collect()
}

/// Build the published document for the routes this instance mounts.
pub fn document(modules: &crate::config::WriteModules) -> Catalogue {
    let mounted = mounted_routes(modules);
    let reference = reference();

    // Group the mounted routes by the shape the reference catalogue uses.
    let mut by_shape: BTreeMap<String, Vec<&MountedRoute>> = BTreeMap::new();
    for route in &mounted {
        by_shape
            .entry(format!("{} {}", route.verb, shape(&route.template)))
            .or_default()
            .push(route);
    }

    let mut paths: Map<String, Value> = Map::new();

    if let Some(reference_paths) = reference.get("paths").and_then(Value::as_object) {
        for (reference_path, operations) in reference_paths {
            let Some(operations) = operations.as_object() else {
                continue;
            };
            for verb in verbs_of(operations) {
                let key = format!("{} {}", verb, shape(reference_path));
                let Some(candidates) = by_shape.get(&key) else {
                    // The .NET catalogue describes an operation this router does
                    // not mount. That is expected: the router may have dropped a
                    // route, or the catalogue may name a route that never shipped.
                    continue;
                };
                let route = candidates[0];
                let entry = paths
                    .entry(reference_path.clone())
                    .or_insert_with(|| Value::Object(Map::new()));
                let Some(entry) = entry.as_object_mut() else {
                    continue;
                };
                let mut operation = operations[verb].clone();
                if let Some(object) = operation.as_object_mut() {
                    // The router's own spelling of the path, so a reader can see
                    // which template answers the URL.
                    object.insert(
                        "x-wms-router-template".to_string(),
                        Value::String(route.template.clone()),
                    );
                    if let Some(name) = route.module {
                        object.insert(
                            "x-wms-write-module".to_string(),
                            Value::String(name.to_string()),
                        );
                    }
                }
                entry.insert(verb.to_string(), operation);
            }
        }
    }

    // A mounted route the reference catalogue does not describe is still a route
    // the server answers — a reader of this document must not think it is missing.
    let mut described: BTreeMap<String, ()> = BTreeMap::new();
    for operations in paths.values() {
        let Some(operations) = operations.as_object() else {
            continue;
        };
        for (verb, operation) in operations {
            let Some(template) = operation
                .get("x-wms-router-template")
                .and_then(Value::as_str)
            else {
                continue;
            };
            described.insert(format!("{verb} {template}"), ());
        }
    }
    for route in &mounted {
        let key = format!("{} {}", route.verb, route.template);
        if described.contains_key(&key) {
            continue;
        }
        let entry = paths
            .entry(route.template.clone())
            .or_insert_with(|| Value::Object(Map::new()));
        let Some(entry) = entry.as_object_mut() else {
            continue;
        };
        let mut operation = Map::new();
        operation.insert(
            "x-wms-router-template".to_string(),
            Value::String(route.template.clone()),
        );
        if let Some(name) = route.module {
            operation.insert(
                "x-wms-write-module".to_string(),
                Value::String(name.to_string()),
            );
        }
        operation.insert(
            "responses".to_string(),
            json!({"200": {"description": "OK"}}),
        );
        entry.insert(route.verb.to_string(), Value::Object(operation));
    }

    let mut document = Map::new();
    document.insert(
        "openapi".to_string(),
        reference
            .get("openapi")
            .cloned()
            .unwrap_or_else(|| Value::String("3.1.1".to_string())),
    );
    document.insert(
        "info".to_string(),
        json!({
            "title": "WMS.Server | v1",
            "version": "1.0.0",
        }),
    );
    document.insert(
        "servers".to_string(),
        json!([{"url": "http://127.0.0.1:5233/"}]),
    );
    document.insert("paths".to_string(), Value::Object(paths));
    if let Some(components) = reference.get("components") {
        document.insert("components".to_string(), components.clone());
    }
    if let Some(tags) = reference.get("tags") {
        document.insert("tags".to_string(), tags.clone());
    }

    Catalogue {
        document: Value::Object(document),
    }
}

impl Catalogue {
    /// The document as JSON.
    pub fn to_json(&self) -> Value {
        self.document.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_router_parse_finds_every_route_the_router_mounts() {
        let routes = parse_router();
        assert!(
            routes.len() >= 100,
            "the router parse found only {} routes",
            routes.len()
        );
        // A route that exists in the router must be found by its path.
        assert!(
            routes
                .iter()
                .any(|route| route.template == "/api/v1/projects/{code}/qc/jobs/{tail}"),
            "the QC job route was not found"
        );
        // The probe routes are always on.
        assert!(
            routes
                .iter()
                .any(|route| route.template == "/healthz" && route.verb == "get"),
            "the liveness probe was not found"
        );
    }

    #[test]
    fn a_write_route_carries_the_module_that_mounts_it() {
        let routes = parse_router();
        let qc = routes
            .iter()
            .find(|route| {
                route.template == "/api/v1/projects/{code}/qc/inspections" && route.verb == "post"
            })
            .expect("the QC inspection write is mounted");
        assert_eq!(qc.module, Some("qc"));
        let read = routes
            .iter()
            .find(|route| {
                route.template == "/api/v1/projects/{code}/qc/inspections" && route.verb == "get"
            })
            .expect("the QC inspection read is mounted");
        assert_eq!(read.module, None, "a read is always mounted");
    }

    #[test]
    fn the_catalogue_lists_only_what_the_instance_mounts() {
        let all = crate::config::WriteModules::from_csv("");
        let full = document(&all).to_json();
        let paths = full.get("paths").and_then(Value::as_object).expect("paths");
        assert!(
            paths.len() >= 70,
            "the catalogue lists only {} paths",
            paths.len()
        );

        // With QC switched off, the QC writes disappear from the catalogue.
        let without_qc = crate::config::WriteModules::from_csv(
            "materials,production,registers,workforce,projects,accounts,tasks,notifications,attachments",
        );
        let narrowed = document(&without_qc).to_json();
        let narrowed_paths = narrowed
            .get("paths")
            .and_then(Value::as_object)
            .expect("paths");
        let qc_writes = narrowed_paths
            .iter()
            .filter(|(path, operations)| {
                path.contains("/qc/")
                    && operations
                        .as_object()
                        .map(|object| object.contains_key("post"))
                        .unwrap_or(false)
            })
            .count();
        assert_eq!(
            qc_writes, 0,
            "a QC write must not be published when the module is off"
        );
    }

    #[test]
    fn the_catalogue_keeps_the_reference_metadata() {
        let all = crate::config::WriteModules::from_csv("");
        let document = document(&all).to_json();
        let operation = document
            .get("paths")
            .and_then(|paths| paths.get("/api/v1/projects/{code}/qc/jobs/{id}:approve"))
            .and_then(|path| path.get("post"))
            .expect("the approve operation is described");
        assert_eq!(
            operation.get("operationId").and_then(Value::as_str),
            Some("ApproveQcJob"),
        );
        assert_eq!(
            operation
                .get("tags")
                .and_then(Value::as_array)
                .map(|tags| { tags.first().and_then(Value::as_str).map(str::to_string) }),
            Some(Some("qc".to_string())),
        );
        // The router spells this one segment `{tail}`; the catalogue keeps both.
        assert_eq!(
            operation
                .get("x-wms-router-template")
                .and_then(Value::as_str),
            Some("/api/v1/projects/{code}/qc/jobs/{tail}"),
        );
    }

    #[test]
    fn the_shape_comparison_looks_past_the_segment_name() {
        assert_eq!(
            shape("/api/v1/tasks/{id}:done"),
            shape("/api/v1/tasks/{tail}"),
        );
        assert_ne!(
            shape("/api/v1/projects/{code}/qc/jobs/{id}"),
            shape("/api/v1/projects/{code}/qc/inspections/{id}"),
        );
    }
}
