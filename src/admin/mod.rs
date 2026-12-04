//! Super-admin console endpoints (`/api/admin/*`) and the admin guard
//! middleware that every super-admin mutation passes through.
//!
//! The guard does three things for requests carrying a verified
//! super-admin token with a mutating method (POST/PUT/PATCH/DELETE):
//!   1. rate limit: at most [`RATE_LIMIT_PER_MINUTE`] mutations per admin;
//!   2. step-up: dangerous actions need a fresh `x-admin-step-up` token
//!      (obtained from `POST /api/admin/step-up` with the admin's password);
//!   3. audit: after a 2xx response, one row is written to the identity
//!      audit trail (in the background, so it never slows the response).

pub mod classify;
pub mod session;
pub mod step_up;
pub mod support;

use axum::{
    body::{to_bytes, Body},
    extract::{Path, Query, Request, State},
    http::{HeaderMap, Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    routing::{delete, get, patch, post},
    Json, Router,
};
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tonic::metadata::MetadataValue;
use tonic::transport::Channel;
use tonic::{Request as GrpcRequest, Status};

use crate::pb::service::identity as pb;
use crate::pb::service::identity::identity_service_client::IdentityServiceClient;
use crate::AppState;

pub use classify::{classify, sanitize_payload, Classified};

/// Mutations allowed per admin per rolling minute.
pub const RATE_LIMIT_PER_MINUTE: u32 = 60;
/// Request bodies larger than this are not buffered (and not audited in full).
const MAX_AUDIT_BODY: usize = 256 * 1024;
/// Header carrying the step-up token.
pub const STEP_UP_HEADER: &str = "x-admin-step-up";

type ApiError = (StatusCode, Json<serde_json::Value>);

fn error(status: StatusCode, code: &str, message: &str) -> ApiError {
    (
        status,
        Json(serde_json::json!({ "code": code, "message": message })),
    )
}

fn map_status(status: Status) -> ApiError {
    let (http, envelope) = philand_error::http_error_from_tonic_status(&status);
    (
        http,
        Json(serde_json::to_value(envelope).unwrap_or_default()),
    )
}

async fn identity_client(state: &AppState) -> Result<IdentityServiceClient<Channel>, ApiError> {
    IdentityServiceClient::connect(state.identity_grpc_url.clone())
        .await
        .map_err(|e| map_status(Status::unavailable(e.to_string())))
}

fn with_auth<T>(auth: &str, req: T) -> Result<GrpcRequest<T>, ApiError> {
    let mut grpc_req = GrpcRequest::new(req);
    let value = MetadataValue::try_from(auth).map_err(|_| {
        error(
            StatusCode::UNAUTHORIZED,
            "UNAUTHENTICATED",
            "Invalid Authorization header",
        )
    })?;
    grpc_req.metadata_mut().insert("authorization", value);
    Ok(grpc_req)
}

/// Refuse unless the request carries a verified super-admin token.
fn require_super_admin(state: &AppState, headers: &HeaderMap) -> Result<(), ApiError> {
    let auth = bearer(headers)?;
    match crate::auth::verify_bearer(auth, &state.jwt_secret) {
        Some(c) if c.is_super_admin() => Ok(()),
        Some(_) => Err(error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Super admin permission required",
        )),
        None => Err(error(
            StatusCode::UNAUTHORIZED,
            "UNAUTHENTICATED",
            "Invalid or expired token",
        )),
    }
}

fn bearer(headers: &HeaderMap) -> Result<&str, ApiError> {
    headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| {
            error(
                StatusCode::UNAUTHORIZED,
                "UNAUTHENTICATED",
                "Missing Authorization header",
            )
        })
}

// ---------------------------------------------------------------------------
// Router
// ---------------------------------------------------------------------------

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/audit-logs", get(list_audit_logs))
        .route("/users/{user_id}/memberships", get(list_user_memberships))
        .route("/step-up", post(create_step_up))
        .route("/search", get(support::search))
        .route("/users/{user_id}/sign-out", post(support::force_sign_out))
        .route(
            "/users/{user_id}/password-reset",
            post(support::send_password_reset),
        )
        .route("/users/{user_id}/email", patch(support::change_email))
        .route(
            "/users/{user_id}/unlink-google",
            post(support::unlink_google),
        )
        .route(
            "/organizations/{org_id}/impact",
            get(support::organization_impact),
        )
        .route(
            "/organizations/{org_id}/transfer-owner",
            post(support::transfer_owner),
        )
        .route("/organizations/{org_id}/members", post(support::add_member))
        .route(
            "/organizations/{org_id}/members/{user_id}",
            patch(support::change_member_role).delete(support::remove_member),
        )
        .route(
            "/organizations/{org_id}/invitations/{invitation_id}",
            delete(support::revoke_invitation),
        )
}

#[derive(Deserialize, Default)]
pub struct AuditLogParams {
    pub actor_id: Option<String>,
    pub action: Option<String>,
    pub target_type: Option<String>,
    pub target_id: Option<String>,
    pub q: Option<String>,
    /// Unix milliseconds.
    pub from: Option<i64>,
    /// Unix milliseconds.
    pub to: Option<i64>,
    pub page: Option<i32>,
    pub page_size: Option<i32>,
}

async fn list_audit_logs(
    State(state): State<Arc<AppState>>,
    Query(p): Query<AuditLogParams>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    let auth = bearer(&headers)?;
    let mut c = identity_client(&state).await?;
    let resp = c
        .list_audit_logs(with_auth(
            auth,
            pb::ListAuditLogsRequest {
                actor_id: p.actor_id,
                action: p.action,
                target_type: p.target_type,
                target_id: p.target_id,
                from: p.from,
                to: p.to,
                page: p.page,
                page_size: p.page_size,
                query: p.q,
            },
        )?)
        .await
        .map_err(map_status)?
        .into_inner();
    let logs: Vec<serde_json::Value> = resp
        .logs
        .into_iter()
        .map(|l| {
            serde_json::json!({
                "id": l.id,
                "actor_id": l.actor_id,
                "actor_email": l.actor_email,
                "action": l.action,
                "method": l.method,
                "path": l.path,
                "target_type": l.target_type,
                "target_id": l.target_id,
                "status_code": l.status_code,
                "payload": l.payload,
                "ip": l.ip,
                "user_agent": l.user_agent,
                "request_id": l.request_id,
                "created_at": l.created_at,
            })
        })
        .collect();
    let meta = resp.meta.unwrap_or_default();
    Ok(Json(serde_json::json!({
        "logs": logs,
        "meta": {
            "page": meta.page,
            "page_size": meta.page_size,
            "total_pages": meta.total_pages,
            "total_rows": meta.total_rows,
        }
    })))
}

fn org_role_name(role: i32) -> &'static str {
    use crate::pb::shared::organization::OrgRole;
    match OrgRole::try_from(role).unwrap_or(OrgRole::OrNone) {
        OrgRole::OrOwner => "owner",
        OrgRole::OrAdmin => "admin",
        OrgRole::OrMember => "member",
        OrgRole::OrNone => "",
    }
}

async fn list_user_memberships(
    State(state): State<Arc<AppState>>,
    Path(user_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    let auth = bearer(&headers)?;
    let mut c = identity_client(&state).await?;
    let resp = c
        .list_user_memberships_admin(with_auth(
            auth,
            pb::ListUserMembershipsAdminRequest { user_id },
        )?)
        .await
        .map_err(map_status)?
        .into_inner();
    let memberships: Vec<serde_json::Value> = resp
        .memberships
        .into_iter()
        .map(|m| {
            serde_json::json!({
                "org_id": m.org_id,
                "org_name": m.org_name,
                "role": org_role_name(m.role),
                "status": m.status,
                "joined_at": m.joined_at,
                "org_status": m.org_status,
            })
        })
        .collect();
    Ok(Json(serde_json::json!({ "memberships": memberships })))
}

#[derive(Deserialize)]
struct StepUpBody {
    password: String,
}

async fn create_step_up(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<StepUpBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let auth = bearer(&headers)?;
    let claims = crate::auth::verify_bearer(auth, &state.jwt_secret).ok_or_else(|| {
        error(
            StatusCode::UNAUTHORIZED,
            "UNAUTHENTICATED",
            "Invalid or expired token",
        )
    })?;
    if !claims.is_super_admin() {
        return Err(error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Super admin permission required",
        ));
    }
    let mut c = identity_client(&state).await?;
    c.verify_admin_password(with_auth(
        auth,
        pb::VerifyAdminPasswordRequest {
            password: body.password,
        },
    )?)
    .await
    .map_err(map_status)?;
    let (token, expires_at) = step_up::issue(&claims.sub, &state.jwt_secret)
        .map_err(|e| error(StatusCode::INTERNAL_SERVER_ERROR, "INTERNAL", &e))?;
    Ok(Json(serde_json::json!({
        "step_up_token": token,
        "expires_at": expires_at,
    })))
}

// ---------------------------------------------------------------------------
// Rate limiting (per admin, fixed one-minute window, in-process)
// ---------------------------------------------------------------------------

fn limiter() -> &'static Mutex<HashMap<String, (Instant, u32)>> {
    static LIMITER: OnceLock<Mutex<HashMap<String, (Instant, u32)>>> = OnceLock::new();
    LIMITER.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Count one mutation for `actor`; `false` when over the limit.
pub fn rate_limit_allow(actor: &str, now: Instant) -> bool {
    let mut map = limiter().lock().unwrap_or_else(|p| p.into_inner());
    // Drop stale windows so the map cannot grow without bound.
    if map.len() > 1024 {
        map.retain(|_, (start, _)| now.duration_since(*start) < Duration::from_secs(60));
    }
    let entry = map.entry(actor.to_string()).or_insert((now, 0));
    if now.duration_since(entry.0) >= Duration::from_secs(60) {
        *entry = (now, 0);
    }
    if entry.1 >= RATE_LIMIT_PER_MINUTE {
        return false;
    }
    entry.1 += 1;
    true
}

// ---------------------------------------------------------------------------
// Guard middleware
// ---------------------------------------------------------------------------

fn is_mutation(method: &Method) -> bool {
    matches!(
        *method,
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    )
}

fn client_ip(headers: &HeaderMap) -> String {
    for name in ["x-forwarded-for", "x-real-ip"] {
        if let Some(v) = headers.get(name).and_then(|v| v.to_str().ok()) {
            if let Some(first) = v.split(',').next() {
                let ip = first.trim();
                if !ip.is_empty() {
                    return ip.to_string();
                }
            }
        }
    }
    String::new()
}

fn header_str(headers: &HeaderMap, name: &str) -> String {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string()
}

/// Pull a created object's id out of a JSON response body.
fn created_id(body: &[u8]) -> Option<String> {
    let v: serde_json::Value = serde_json::from_slice(body).ok()?;
    let candidates: [&[&str]; 6] = [
        &["user", "base", "id"],
        &["organization", "base", "id"],
        &["broadcast", "id"],
        &["base", "id"],
        &["id"],
        &["data", "id"],
    ];
    for path in candidates {
        let mut cur = &v;
        let mut ok = true;
        for key in path {
            match cur.get(key) {
                Some(next) => cur = next,
                None => {
                    ok = false;
                    break;
                }
            }
        }
        if ok {
            if let Some(s) = cur.as_str().filter(|s| !s.is_empty()) {
                return Some(s.to_string());
            }
        }
    }
    None
}

pub async fn admin_guard(
    State(state): State<Arc<AppState>>,
    request: Request,
    next: Next,
) -> Response {
    let method = request.method().clone();
    let path = request.uri().path().to_string();
    if !path.starts_with("/api/") || !is_mutation(&method) {
        return next.run(request).await;
    }
    let Some(auth) = request
        .headers()
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
    else {
        return next.run(request).await;
    };
    let Some(claims) = crate::auth::verify_bearer(&auth, &state.jwt_secret) else {
        return next.run(request).await;
    };
    if !claims.is_super_admin() {
        return next.run(request).await;
    }

    if !rate_limit_allow(&claims.sub, Instant::now()) {
        return error(
            StatusCode::TOO_MANY_REQUESTS,
            "RATE_LIMITED",
            "Too many admin changes in a minute; wait a moment and try again",
        )
        .into_response();
    }

    // Buffer the body so it can be inspected (step-up rules) and audited.
    let (parts, body) = request.into_parts();
    let bytes = match to_bytes(body, MAX_AUDIT_BODY).await {
        Ok(b) => b,
        Err(_) => {
            return error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "PAYLOAD_TOO_LARGE",
                "Request body too large",
            )
            .into_response()
        }
    };
    let body_json: Option<serde_json::Value> = serde_json::from_slice(&bytes).ok();

    let classified = classify(&method, &path, body_json.as_ref());

    if classified.requires_step_up {
        let token = header_str(&parts.headers, STEP_UP_HEADER);
        if step_up::verify(&token, &claims.sub, &state.jwt_secret).is_err() {
            // 428 so the web client can ask for the password without
            // mistaking it for an expired session (401).
            return error(
                StatusCode::PRECONDITION_REQUIRED,
                "STEP_UP_REQUIRED",
                "Confirm your password to continue",
            )
            .into_response();
        }
    }

    let ip = client_ip(&parts.headers);
    let user_agent = header_str(&parts.headers, "user-agent");
    let request_id = header_str(&parts.headers, "x-request-id");
    let payload = body_json
        .as_ref()
        .map(|v| sanitize_payload(v).to_string())
        .unwrap_or_default();

    let request = Request::from_parts(parts, Body::from(bytes));
    let response = next.run(request).await;
    let status = response.status();
    if !status.is_success() {
        return response;
    }

    // For creations, read the id of the new object from the response.
    let (response, target_id) = if classified.target_id.is_empty() && method == Method::POST {
        let (rparts, rbody) = response.into_parts();
        match to_bytes(rbody, MAX_AUDIT_BODY).await {
            Ok(rbytes) => {
                let id = created_id(&rbytes).unwrap_or_default();
                (Response::from_parts(rparts, Body::from(rbytes)), id)
            }
            Err(_) => (
                error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL",
                    "Response too large",
                )
                .into_response(),
                String::new(),
            ),
        }
    } else {
        (response, classified.target_id.clone())
    };

    // Any successful change to a user ends their cached session verdicts here.
    if classified.target_type == "user" && !target_id.is_empty() {
        session::forget_user(&target_id);
    }

    let state = state.clone();
    let record = pb::RecordAuditLogRequest {
        action: classified.action,
        method: method.to_string(),
        path,
        target_type: classified.target_type,
        target_id,
        status_code: i32::from(status.as_u16()),
        payload,
        ip,
        user_agent,
        request_id,
    };
    tokio::spawn(async move {
        let result = async {
            let mut c = identity_client(&state)
                .await
                .map_err(|e| e.1 .0.to_string())?;
            let req = with_auth(&auth, record).map_err(|e| e.1 .0.to_string())?;
            c.record_audit_log(req)
                .await
                .map_err(|s| s.message().to_string())
        }
        .await;
        if let Err(e) = result {
            tracing::warn!(target: "admin_audit", "failed to record audit log: {e}");
        }
    });

    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_limit_blocks_after_limit_and_resets() {
        let t0 = Instant::now();
        let actor = "rate-limit-test-actor";
        for _ in 0..RATE_LIMIT_PER_MINUTE {
            assert!(rate_limit_allow(actor, t0));
        }
        assert!(!rate_limit_allow(actor, t0));
        assert!(rate_limit_allow(actor, t0 + Duration::from_secs(61)));
    }

    #[test]
    fn created_id_reads_common_shapes() {
        assert_eq!(
            created_id(br#"{"user":{"base":{"id":"u1"}}}"#).as_deref(),
            Some("u1")
        );
        assert_eq!(
            created_id(br#"{"organization":{"base":{"id":"o1"}}}"#).as_deref(),
            Some("o1")
        );
        assert_eq!(created_id(br#"{"id":"b1"}"#).as_deref(), Some("b1"));
        assert_eq!(created_id(br#"{"message":"ok"}"#), None);
        assert_eq!(created_id(b"not json"), None);
    }

    #[test]
    fn client_ip_prefers_forwarded_for() {
        let mut h = HeaderMap::new();
        h.insert("x-forwarded-for", "1.2.3.4, 10.0.0.1".parse().unwrap());
        assert_eq!(client_ip(&h), "1.2.3.4");
        let mut h2 = HeaderMap::new();
        h2.insert("x-real-ip", "5.6.7.8".parse().unwrap());
        assert_eq!(client_ip(&h2), "5.6.7.8");
        assert_eq!(client_ip(&HeaderMap::new()), "");
    }
}
