//! Reads one request's project-role permission map and enforces the catalogue rule.
//!
//! <para>The map is read ONCE per request, matching the .NET gate. A singleton would
//! share one person's grants with everyone; a fresh reader per check would issue the
//! same query three times for a page that checks three permissions. The caller puts
//! the loaded map in request extensions, so the rule stays pure and testable while the
//! database read remains one place.</para>

use std::collections::{BTreeMap, BTreeSet};

use crate::auth::CurrentUser;
use crate::db::{PgPool, Row};
use crate::error::ApiError;
use crate::permissions;
use axum::extract::Request;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

#[derive(Debug, Clone, Default)]
pub struct PermissionMap(pub BTreeMap<String, BTreeSet<String>>);

/// Loads the role permissions AFTER authentication but BEFORE the handler. A project
/// code is taken from `/api/v1/projects/{code}/…`; company-wide endpoints have no such
/// code and need no map.
pub async fn load_for_request(
    axum::extract::State(pool): axum::extract::State<PgPool>,
    mut request: Request,
    next: Next,
) -> Response {
    let project_code = project_code_from_path(request.uri().path());
    request.extensions_mut().insert(PermissionMap::default());
    let caller = request
        .extensions()
        .get::<Option<CurrentUser>>()
        .cloned()
        .flatten();
    if let (Some(user), Some(project_code)) = (caller.as_ref(), project_code.as_deref()) {
        // An Admin bypasses the project-role map. Avoid loading thousands of grants
        // for the common server-admin request; the handler still enforces membership
        // and permission through the same pure rule.
        if !user.is_admin() {
            match load(&pool, user.id, user.org_id, project_code).await {
                Ok(map) => {
                    request.extensions_mut().insert(PermissionMap(map));
                }
                Err(error) => return error.into_response(),
            }
        }
    }
    next.run(request).await
}

/// `pub(crate)`: the id-addressed endpoints (`/api/v1/materials/{id}`) load
/// the map themselves — the middleware can only preload it when the PATH names
/// a project.
pub async fn load(
    pool: &PgPool,
    user_id: i64,
    org_id: i64,
    project_code: &str,
) -> Result<BTreeMap<String, BTreeSet<String>>, ApiError> {
    let rows = crate::db::query(
        "SELECT p.code, rp.permission_key
         FROM project_member pm
         JOIN project p ON p.id = pm.project_id
         JOIN app_role r ON r.id = pm.role_id
         JOIN app_role_permission rp ON rp.role_id = pm.role_id
         WHERE pm.user_id = $1 AND pm.org_id = $3 AND p.org_id = $3 AND r.is_active
           AND p.deleted_at IS NULL AND p.code = $2
         ORDER BY p.code",
    )
    .bind(user_id)
    .bind(project_code)
    .bind(org_id)
    .fetch_all(pool)
    .await?;

    let mut map: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for row in rows {
        let code: String = Row::get(&row, "code");
        let key: String = crate::db::Row::get(&row, "permission_key");
        map.entry(code).or_default().insert(key);
    }
    Ok(map)
}

/// Membership first: an Operator outside the project gets the same 403 as the
/// reference `ProjectsService.EnsureCanAccess`. Missing or cross-org projects have
/// already been refused with 404 by `RequireProject`. Then the finer "may they do
/// THIS here" gate returns a 403 naming the missing permission.
pub fn ensure(
    user: &CurrentUser,
    map: &PermissionMap,
    project_code: &str,
    permission: &str,
) -> Result<(), ApiError> {
    user.ensure_can_access(project_code)?;
    if permissions::allowed(user.is_admin(), &map.0, project_code, permission) {
        return Ok(());
    }
    Err(ApiError::forbidden(format!(
        "Your role in project '{project_code}' does not include '{permission}'. \
         Ask your project manager or an administrator."
    )))
}

pub(crate) fn project_code_from_path(path: &str) -> Option<String> {
    let segments: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    match segments.as_slice() {
        ["api", "v1", "projects", code, ..] => {
            // The handler receives a percent-decoded code from `Path<String>`;
            // this middleware sees the raw URI. Without decoding here, a project
            // whose code needs escaping (a space, a `%`, a non-ASCII letter)
            // loads an empty permission map and refuses every Operator who is in
            // fact a member. A NUL cannot be a project code and would make
            // PostgreSQL reject the bind, so it stays an unknown route.
            let decoded = percent_encoding::percent_decode_str(code)
                .decode_utf8()
                .ok()?;
            if decoded.is_empty() || decoded.contains('\0') {
                return None;
            }
            Some(decoded.into_owned())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_code_is_read_from_the_only_place_the_path_names_it() {
        assert_eq!(
            project_code_from_path("/api/v1/projects/W2M/materials"),
            Some("W2M".into())
        );
        assert_eq!(project_code_from_path("/api/v1/welders"), None);
        assert_eq!(project_code_from_path("/api/v1/projects"), None);
        // The handler gets the decoded code, so the middleware must too. A raw
        // "%20" here used to load an empty map and 403 a real member.
        assert_eq!(
            project_code_from_path("/api/v1/projects/A%20B/materials"),
            Some("A B".into())
        );
        assert_eq!(
            project_code_from_path("/api/v1/projects/100%25/materials"),
            Some("100%".into())
        );
        // A NUL cannot name a project; leaving it encoded keeps the lookup a
        // clean "no such project" instead of a database bind error.
        assert_eq!(
            project_code_from_path("/api/v1/projects/%00/materials"),
            None
        );
    }

    #[test]
    fn membership_is_checked_before_the_finer_permission() {
        let outsider = CurrentUser {
            id: 2,
            org_id: 1,
            username: "operator".into(),
            display_name: "Operator".into(),
            role: "Operator".into(),
            project_codes: vec!["OTHER".into()],
        };
        let error = ensure(
            &outsider,
            &PermissionMap::default(),
            "W2M",
            permissions::MATERIAL_VIEW,
        )
        .expect_err("an outsider must be refused");
        // Not a permission refusal: membership is checked before the finer key.
        assert_eq!(error.status, axum::http::StatusCode::FORBIDDEN);
        assert_eq!(error.code, "forbidden");

        let member = CurrentUser {
            project_codes: vec!["W2M".into()],
            ..outsider
        };
        let error = ensure(
            &member,
            &PermissionMap::default(),
            "W2M",
            permissions::MATERIAL_VIEW,
        )
        .expect_err("a member without the key must be refused");
        assert_eq!(error.status, axum::http::StatusCode::FORBIDDEN);
        assert!(error.message.contains("material.view"));
    }
}
