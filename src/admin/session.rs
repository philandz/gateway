//! Session guard: makes "sign out everywhere", disabling an account and
//! normal sign-out take effect at the gateway for every service, not only
//! for identity's own endpoints.
//!
//! The gateway already verifies JWT signatures locally. On top of that, the
//! first request of each token (and then once a minute) asks identity's
//! `CheckSession` whether the token is still allowed. Results are cached in
//! memory per token. If identity cannot be reached the request is let
//! through (signature already checked) so an identity outage does not take
//! the whole product down.

use axum::{
    extract::{Request, State},
    http::StatusCode,
    middleware::Next,
    response::{IntoResponse, Response},
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tonic::Code;

use crate::pb::service::identity as pb;
use crate::AppState;

/// How long a verdict is trusted before asking identity again.
pub const SESSION_CACHE_TTL: Duration = Duration::from_secs(60);
const MAX_ENTRIES: usize = 50_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Valid,
    Ended,
}

type Cache = Mutex<HashMap<String, (Instant, Verdict, String)>>;

fn cache() -> &'static Cache {
    static CACHE: OnceLock<Cache> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Cached verdict for a token key, if still fresh.
pub fn cached(key: &str, now: Instant) -> Option<Verdict> {
    let map = cache().lock().unwrap_or_else(|p| p.into_inner());
    map.get(key)
        .filter(|(at, _, _)| now.duration_since(*at) < SESSION_CACHE_TTL)
        .map(|(_, v, _)| *v)
}

/// Drop every cached verdict for a user, so an admin change to that account
/// (sign-out, disable, type or e-mail change) applies on the next request
/// handled by this gateway instead of up to a minute later.
pub fn forget_user(user_id: &str) {
    if user_id.is_empty() {
        return;
    }
    let mut map = cache().lock().unwrap_or_else(|p| p.into_inner());
    map.retain(|_, (_, _, uid)| uid != user_id);
}

pub fn remember(key: &str, verdict: Verdict, now: Instant, user_id: &str) {
    let mut map = cache().lock().unwrap_or_else(|p| p.into_inner());
    if map.len() >= MAX_ENTRIES {
        map.retain(|_, (at, _, _)| now.duration_since(*at) < SESSION_CACHE_TTL);
        if map.len() >= MAX_ENTRIES {
            map.clear();
        }
    }
    map.insert(key.to_string(), (now, verdict, user_id.to_string()));
}

/// Paths that must work without (or with an ending) session.
fn exempt(path: &str) -> bool {
    matches!(
        path,
        "/api/identity/login"
            | "/api/identity/login/google"
            | "/api/identity/register"
            | "/api/identity/forgot"
            | "/api/identity/reset"
            | "/api/identity/logout"
    ) || !path.starts_with("/api/")
}

fn ended() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        axum::Json(serde_json::json!({
            "code": "SESSION_ENDED",
            "message": "Your session has ended. Please sign in again."
        })),
    )
        .into_response()
}

pub async fn session_guard(
    State(state): State<Arc<AppState>>,
    request: Request,
    next: Next,
) -> Response {
    let path = request.uri().path();
    if path == "/api/identity/logout" {
        // A signed-out token must stop working everywhere at once.
        let key = request
            .headers()
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .map(crate::admin::classify::token_key);
        let response = next.run(request).await;
        if let Some(key) = key.filter(|_| response.status().is_success()) {
            remember(&key, Verdict::Ended, Instant::now(), "");
        }
        return response;
    }
    if exempt(path) {
        return next.run(request).await;
    }
    let Some(auth) = request
        .headers()
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .filter(|v| v.starts_with("Bearer "))
        .map(str::to_string)
    else {
        return next.run(request).await;
    };
    // Unverifiable tokens are left to the downstream handlers, which reject them.
    let Some(claims) = crate::auth::verify_bearer(&auth, &state.jwt_secret) else {
        return next.run(request).await;
    };
    let key = crate::admin::classify::token_key(&auth);
    let now = Instant::now();
    match cached(&key, now) {
        Some(Verdict::Valid) => return next.run(request).await,
        Some(Verdict::Ended) => return ended(),
        None => {}
    }

    let verdict = async {
        let mut c = super::identity_client(&state).await.ok()?;
        let req = super::with_auth(&auth, pb::CheckSessionRequest {}).ok()?;
        match c.check_session(req).await {
            Ok(_) => Some(Verdict::Valid),
            Err(s) if s.code() == Code::Unauthenticated => Some(Verdict::Ended),
            Err(s) => {
                tracing::warn!(user = %claims.sub, "session check failed: {}", s.message());
                None
            }
        }
    };
    // Identity slow or down: fail open (the signature is already verified).
    if let Ok(Some(v)) = tokio::time::timeout(Duration::from_secs(2), verdict).await {
        remember(&key, v, now, &claims.sub);
        if v == Verdict::Ended {
            return ended();
        }
    }
    next.run(request).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_expires_after_ttl() {
        let t0 = Instant::now();
        remember("k-session-test", Verdict::Ended, t0, "u-ttl");
        assert_eq!(cached("k-session-test", t0), Some(Verdict::Ended));
        assert_eq!(cached("k-session-test", t0 + SESSION_CACHE_TTL), None);
        assert_eq!(cached("missing", t0), None);
    }

    #[test]
    fn forget_user_drops_only_that_user() {
        let t0 = Instant::now();
        remember("k-forget-a", Verdict::Valid, t0, "u-forget-a");
        remember("k-forget-b", Verdict::Valid, t0, "u-forget-b");
        forget_user("u-forget-a");
        assert_eq!(cached("k-forget-a", t0), None);
        assert_eq!(cached("k-forget-b", t0), Some(Verdict::Valid));
    }

    #[test]
    fn auth_and_public_paths_are_exempt() {
        assert!(exempt("/api/identity/login"));
        assert!(exempt("/api/identity/logout"));
        assert!(exempt("/health"));
        assert!(!exempt("/api/budget/budgets"));
        assert!(!exempt("/api/identity/profile"));
    }
}
