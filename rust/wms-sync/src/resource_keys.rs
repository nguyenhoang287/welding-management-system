//! Which row a queued write touches, so the queue can keep order where order
//! matters — a direct port of `WMS.Web.UI/Services/Sync/ResourceKeys.cs`.
//!
//! <para>Derived from the PATH rather than supplied by each screen: a screen that
//! passed its own label would eventually pass two labels for one row, and the "a
//! failed edit blocks later edits" rule would silently stop applying.</para>

/// `"tasks:17"` for a write to a row, `"tasks:new"` for a create.
///
/// <para>A create is its own bucket on purpose: two creates are independent, while
/// a create and a later edit of the same row are not — and the second one cannot
/// exist anyway until the first has an id.</para>
pub fn for_write(method: &str, path: &str) -> String {
    let clean = path.split('?').next().unwrap_or(path).trim_end_matches('/');
    let mut segments: Vec<&str> = clean.split('/').filter(|s| !s.is_empty()).collect();

    // Drop the "/api/v1" prefix: the version is the same for every route in this
    // app, and keeping it in the key would split one row's queue in two if the API
    // ever moved to v2.
    if segments.len() >= 2 && segments[0].eq_ignore_ascii_case("api") {
        segments = segments[2..].to_vec();
    }
    if segments.is_empty() {
        return clean.to_string();
    }

    let area = segments[0].to_ascii_lowercase();

    // Project-scoped writes: /projects/{code}/{collection}[/{id}]
    if area == "projects" && segments.len() >= 3 {
        let code = segments[1];
        let collection = segments[2].to_ascii_lowercase();
        let id = row_identity(segments.get(3).copied()).unwrap_or("new");
        return format!("{code}/{collection}:{id}");
    }

    // Workforce rows live below a welder: /welders/7/employment/3,
    // /welders/7/training/2 and /welders/7/availability. The welder id is part of
    // the nested row's identity; the immediate tail alone would merge employment,
    // training and availability into "welders:new".
    if area == "welders" && segments.len() >= 3 {
        let welder = segments[1];
        let collection = segments[2].to_ascii_lowercase();
        let id = row_identity(segments.get(3).copied()).unwrap_or("new");
        return format!("welders:{welder}/{collection}:{id}");
    }

    // A create carries no id. A :verb suffix names an action ON the row before
    // the colon, so it must share that row's ordering bucket with its edit.
    // Otherwise a refused mark-done can be overtaken by an edit typed on the
    // state that action never established.
    //
    // Known limit: /projects/{code}/joint-production:record names its joint only
    // in the BODY, so path-only writes still share one bucket per project.
    let tail = segments.get(1).copied();
    let is_create = method.eq_ignore_ascii_case("POST")
        && segments.len() == 2
        && tail.is_some_and(|tail| !tail.contains(':'));

    match tail {
        Some(tail) if !is_create => format!("{area}:{}", row_identity(Some(tail)).unwrap_or(tail)),
        _ => format!("{area}:new"),
    }
}

/// `17:done` and `17` are the same ordered row. A collection-level `:verb`
/// (`joint-production:record`) is not a row id and keeps its own honest bucket.
fn row_identity(tail: Option<&str>) -> Option<&str> {
    tail.and_then(|tail| {
        if tail.is_empty() || tail.starts_with(':') {
            None
        } else {
            Some(tail.split_once(':').map_or(tail, |(id, _)| id))
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_write_names_the_project_the_collection_and_the_row() {
        assert_eq!(
            for_write("PATCH", "/api/v1/projects/W2M/materials/17"),
            "W2M/materials:17"
        );
        assert_eq!(
            for_write("POST", "/api/v1/projects/W2M/drawings"),
            "W2M/drawings:new"
        );
        // A query string must not fork the bucket.
        assert_eq!(
            for_write("POST", "/api/v1/projects/W2M/welders?force=1"),
            "W2M/welders:new"
        );
    }

    #[test]
    fn a_row_action_lands_in_that_rows_bucket_not_in_one_shared_bucket() {
        // The bug this prevents: every ":done" in one bucket means one refused
        // action blocks all the others, while the row's own later edits — which
        // sat in a different bucket — were not blocked at all.
        assert_eq!(
            for_write("POST", "/api/v1/projects/W2M/tasks/42:done"),
            "W2M/tasks:42"
        );
        assert_eq!(
            for_write("PATCH", "/api/v1/projects/W2M/tasks/42"),
            for_write("POST", "/api/v1/projects/W2M/tasks/42:done")
        );
        assert_ne!(
            for_write("POST", "/api/v1/projects/W2M/tasks/42:done"),
            for_write("POST", "/api/v1/projects/W2M/tasks/99:done"),
        );
    }

    #[test]
    fn a_company_wide_write_buckets_by_area_and_id() {
        assert_eq!(for_write("PATCH", "/api/v1/welders/7"), "welders:7");
        assert_eq!(for_write("DELETE", "/api/v1/welders/7"), "welders:7");
        assert_eq!(for_write("POST", "/api/v1/welders"), "welders:new");
        assert_eq!(
            for_write("POST", "/api/v1/certificates"),
            "certificates:new"
        );
    }

    #[test]
    fn nested_workforce_rows_keep_their_welder_collection_and_id() {
        assert_eq!(
            for_write("PATCH", "/api/v1/welders/7/employment/3"),
            "welders:7/employment:3"
        );
        assert_eq!(
            for_write("DELETE", "/api/v1/welders/7/availability/9"),
            "welders:7/availability:9"
        );
        assert_eq!(
            for_write("POST", "/api/v1/welders/7/training"),
            "welders:7/training:new"
        );
        assert_ne!(
            for_write("PATCH", "/api/v1/welders/7/employment/3"),
            for_write("PATCH", "/api/v1/welders/7/training/3")
        );
        assert_ne!(
            for_write("PATCH", "/api/v1/welders/7/employment/3"),
            for_write("PATCH", "/api/v1/welders/8/employment/3")
        );
    }

    #[test]
    fn an_edit_and_a_delete_of_the_same_row_share_a_bucket() {
        // Otherwise a queued delete could overtake the edit typed before it and
        // the edit would then land on a row that no longer exists.
        assert_eq!(
            for_write("PATCH", "/api/v1/welders/7"),
            for_write("DELETE", "/api/v1/welders/7")
        );
    }
}
