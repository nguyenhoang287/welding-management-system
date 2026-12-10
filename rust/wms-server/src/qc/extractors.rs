use super::*;

// ================================================================= handlers

pub(super) fn require_user(user: Option<axum::Extension<CurrentUser>>) -> ApiResult<CurrentUser> {
    user.map(|axum::Extension(user)| user)
        .ok_or_else(ApiError::not_signed_in)
}

/// The project the URL names, found in the CALLER's org only — the org fence
/// every project-scoped endpoint crosses first. Cross-org, deleted and
/// never-created codes are all "no such project": a 403 here would confirm
/// the existence of something the caller may not know about.
pub(super) async fn project_of(
    pool: &PgPool,
    code: &str,
    user: &CurrentUser,
) -> ApiResult<ProjectRef> {
    crate::materials::find_project_by_code(pool, code, user.org_id).await
}

/// The route's path parameters, in route order. Every id-addressed QC route
/// carries at least `{code}` plus one more parameter, and axum's `Path<String>`
/// refuses a map of MORE THAN ONE parameter ("invalid type: map"), so the
/// extractors below read the ordered list — not the last URL segment, because
/// `/inspections/{id}/defects` ends in the literal `defects` while the id is
/// the final parameter.
pub(super) async fn path_params<S>(
    parts: &mut axum::http::request::Parts,
    state: &S,
) -> Option<Vec<String>>
where
    S: Send + Sync,
{
    axum::extract::Path::<Vec<String>>::from_request_parts(parts, state)
        .await
        .ok()
        .map(|path| path.0)
}

/// `{code}` from a route that may also carry `{tail}`, `{id}` or `{jointNo}`.
/// `ApiPath<String>` rejects a multi-parameter map with 400, which is the wrong
/// refusal for a perfectly valid route.
pub struct QcCode(pub String);

/// The `{drawingNo}/{jointNo}` pair after `{code}`. A tuple `Path` extractor
/// cannot skip the project code, and the ordered vector is the only shape axum
/// gives when more than one parameter is present.
pub struct QcJointTail(pub String, pub String);

impl<S> axum::extract::FromRequestParts<S> for QcJointTail
where
    S: Send + Sync,
{
    type Rejection = axum::response::Response;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &S,
    ) -> Result<Self, Self::Rejection> {
        path_params(parts, state)
            .await
            .and_then(|params| {
                let mut iter = params.into_iter().skip(1);
                Some((iter.next()?, iter.next()?))
            })
            .map(|(drawing, joint)| Self(drawing, joint))
            .ok_or_else(|| StatusCode::NOT_FOUND.into_response())
    }
}

impl<S> axum::extract::FromRequestParts<S> for QcCode
where
    S: Send + Sync,
{
    type Rejection = axum::response::Response;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &S,
    ) -> Result<Self, Self::Rejection> {
        path_params(parts, state)
            .await
            .and_then(|params| params.first().cloned())
            .map(Self)
            .ok_or_else(|| StatusCode::NOT_FOUND.into_response())
    }
}

pub(super) async fn last_param<S>(
    parts: &mut axum::http::request::Parts,
    state: &S,
) -> Option<String>
where
    S: Send + Sync,
{
    path_params(parts, state)
        .await
        .and_then(|mut params| params.pop())
}

/// The `…/{id}:{verb}` tail of a QC action route. matchit (axum's router)
/// cannot put a static suffix in the same segment as a parameter — "Dynamic
/// suffixes are not currently supported" — so the route captures the WHOLE
/// segment (`{tail}`) and this extractor reads it apart. A non-numeric id or
/// a verb the route does not serve is the same "unknown route" 404 the .NET
/// `{id}:result` route template gives, including the empty body.
macro_rules! qc_action_tail {
    ($name:ident, $verb:literal) => {
        pub struct $name(pub i64);

        impl<S> axum::extract::FromRequestParts<S> for $name
        where
            S: Send + Sync,
        {
            type Rejection = axum::response::Response;

            async fn from_request_parts(
                parts: &mut axum::http::request::Parts,
                state: &S,
            ) -> Result<Self, Self::Rejection> {
                let Some(tail) = last_param(parts, state).await else {
                    return Err(StatusCode::NOT_FOUND.into_response());
                };
                let Some((id, verb)) = tail.split_once(':') else {
                    return Err(StatusCode::NOT_FOUND.into_response());
                };
                if verb != $verb {
                    return Err(StatusCode::NOT_FOUND.into_response());
                }
                id.parse::<i64>()
                    .map(Self)
                    .map_err(|_| StatusCode::NOT_FOUND.into_response())
            }
        }
    };
}

qc_action_tail!(QcResultTail, "result");
qc_action_tail!(QcReleaseTail, "release");
qc_action_tail!(QcQualificationTail, "qualification");
qc_action_tail!(QcApproveTail, "approve");
qc_action_tail!(QcAmendmentApplyTail, "apply");

/// The plain `{id}` tail — the defect and repair sub-routes, whose last
/// PARAMETER is the row id even when the last URL SEGMENT is the literal
/// `defects`. Same refusal as the framework's `NumericId`: an empty 404 that
/// matches the .NET `{id:long}` route constraint.
pub struct QcRawId(pub i64);

impl<S> axum::extract::FromRequestParts<S> for QcRawId
where
    S: Send + Sync,
{
    type Rejection = axum::response::Response;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &S,
    ) -> Result<Self, Self::Rejection> {
        let Some(tail) = last_param(parts, state).await else {
            return Err(StatusCode::NOT_FOUND.into_response());
        };
        tail.parse::<i64>()
            .map(Self)
            .map_err(|_| StatusCode::NOT_FOUND.into_response())
    }
}

/// The one job route that serves BOTH `…/jobs/{id}` and `…/jobs/{id}:report`:
/// the same single-segment shape, so one handler dispatches on the tail.
pub struct QcJobTail {
    pub id: i64,
    pub is_report: bool,
}

impl<S> axum::extract::FromRequestParts<S> for QcJobTail
where
    S: Send + Sync,
{
    type Rejection = axum::response::Response;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &S,
    ) -> Result<Self, Self::Rejection> {
        let Some(tail) = last_param(parts, state).await else {
            return Err(StatusCode::NOT_FOUND.into_response());
        };
        match tail.split_once(':') {
            None => tail
                .parse::<i64>()
                .map(|id| Self {
                    id,
                    is_report: false,
                })
                .map_err(|_| StatusCode::NOT_FOUND.into_response()),
            Some((id, "report")) => id
                .parse::<i64>()
                .map(|id| Self {
                    id,
                    is_report: true,
                })
                .map_err(|_| StatusCode::NOT_FOUND.into_response()),
            Some(_) => Err(StatusCode::NOT_FOUND.into_response()),
        }
    }
}
