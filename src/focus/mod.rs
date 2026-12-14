//! Gateway REST routes for the focus service (Life OS M6: pomodoro and habits), served at
//! `/api/focus/...`. Proto messages pass through as JSON; ids in the path win over the body.

use std::sync::Arc;

use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post, put},
    Json, Router,
};
use serde::Deserialize;
use tonic::transport::Channel;
use tonic::Request as GrpcRequest;

use crate::pb::service::focus as pb;
use crate::pb::service::focus::focus_service_client::FocusServiceClient;
use crate::portfolio::{api_err, internal_error};
use crate::AppState;
use philand_error::ErrorEnvelope as ErrorResponse;

type ApiResult<T> = Result<T, (StatusCode, Json<ErrorResponse>)>;

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/orgs/{org_id}/sessions",
            get(list_sessions).post(start_session),
        )
        .route("/sessions/current", get(current_session))
        .route("/sessions/{id}/pause", post(pause_session))
        .route("/sessions/{id}/resume", post(resume_session))
        .route("/sessions/{id}/finish", post(finish_session))
        .route("/sessions/{id}/cancel", post(cancel_session))
        .route("/sessions/{id}/abandon", post(abandon_session))
        .route("/sessions/unseen", get(unseen_session))
        .route("/sessions/{id}/seen", post(mark_session_seen))
        .route("/orgs/{org_id}/city", get(get_city))
        .route("/orgs/{org_id}/city/catalog", get(get_catalog))
        .route("/buildings/{id}/plot", put(move_building))
        .route("/buildings/{id}", axum::routing::delete(clear_ruin))
        .route("/prefs", get(get_prefs).put(update_prefs))
        .route("/orgs/{org_id}/stats", get(focus_stats))
        .route("/orgs/{org_id}/habits", get(list_habits).post(create_habit))
        .route("/habits/{id}", put(update_habit).delete(delete_habit))
        .route("/habits/{habit_id}/checkins/{date}", put(checkin))
        .route("/habits/{habit_id}/history", get(habit_history))
}

async fn connect(state: &AppState) -> ApiResult<FocusServiceClient<Channel>> {
    FocusServiceClient::connect(state.focus_grpc_url.clone())
        .await
        .map_err(|e| internal_error(format!("connect: {e}")))
}

/// SECURITY: the focus service trusts `x-user-id`, so the token is verified here first.
fn with_user<T>(state: &AppState, headers: &HeaderMap, body: T) -> ApiResult<GrpcRequest<T>> {
    let mut req = crate::auth::request_with_user(&state.jwt_secret, headers, body)
        .map_err(|e| api_err(tonic::Status::unauthenticated(e.message())))?;
    req.metadata_mut().remove("x-service-actor");
    Ok(req)
}

#[derive(Debug, Deserialize, Default)]
struct WindowQuery {
    #[serde(default)]
    from: Option<String>,
    #[serde(default)]
    to: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
struct HabitsQuery {
    #[serde(default)]
    include_archived: Option<bool>,
}

async fn start_session(
    State(state): State<Arc<AppState>>,
    Path(org_id): Path<String>,
    headers: HeaderMap,
    Json(mut body): Json<pb::StartSessionRequest>,
) -> ApiResult<Json<pb::Session>> {
    let req = with_user(&state, &headers, {
        body.org_id = org_id;
        body
    })?;
    let resp = connect(&state)
        .await?
        .start_session(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn current_session(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<Json<pb::CurrentSessionResponse>> {
    let req = with_user(&state, &headers, pb::GetCurrentSessionRequest {})?;
    let resp = connect(&state)
        .await?
        .get_current_session(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn pause_session(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<pb::Session>> {
    let req = with_user(&state, &headers, pb::SessionIdRequest { id })?;
    let resp = connect(&state)
        .await?
        .pause_session(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn resume_session(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<pb::Session>> {
    let req = with_user(&state, &headers, pb::SessionIdRequest { id })?;
    let resp = connect(&state)
        .await?
        .resume_session(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn finish_session(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Option<Json<pb::FinishSessionRequest>>,
) -> ApiResult<Json<pb::Session>> {
    let req = with_user(&state, &headers, {
        let mut b = body.map(|Json(b)| b).unwrap_or_default();
        b.id = id;
        b
    })?;
    let resp = connect(&state)
        .await?
        .finish_session(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn cancel_session(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<pb::Session>> {
    let req = with_user(&state, &headers, pb::SessionIdRequest { id })?;
    let resp = connect(&state)
        .await?
        .cancel_session(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn list_sessions(
    State(state): State<Arc<AppState>>,
    Path(org_id): Path<String>,
    headers: HeaderMap,
    Query(q): Query<WindowQuery>,
) -> ApiResult<Json<pb::ListSessionsResponse>> {
    let req = with_user(
        &state,
        &headers,
        pb::ListSessionsRequest {
            org_id,
            from: q.from.unwrap_or_default(),
            to: q.to.unwrap_or_default(),
        },
    )?;
    let resp = connect(&state)
        .await?
        .list_sessions(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn focus_stats(
    State(state): State<Arc<AppState>>,
    Path(org_id): Path<String>,
    headers: HeaderMap,
    Query(q): Query<WindowQuery>,
) -> ApiResult<Json<pb::GetFocusStatsResponse>> {
    let req = with_user(
        &state,
        &headers,
        pb::GetFocusStatsRequest {
            org_id,
            from: q.from.unwrap_or_default(),
            to: q.to.unwrap_or_default(),
        },
    )?;
    let resp = connect(&state)
        .await?
        .get_focus_stats(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn list_habits(
    State(state): State<Arc<AppState>>,
    Path(org_id): Path<String>,
    headers: HeaderMap,
    Query(q): Query<HabitsQuery>,
) -> ApiResult<Json<pb::ListHabitsResponse>> {
    let req = with_user(
        &state,
        &headers,
        pb::ListHabitsRequest {
            org_id,
            include_archived: q.include_archived.unwrap_or(false),
        },
    )?;
    let resp = connect(&state)
        .await?
        .list_habits(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn create_habit(
    State(state): State<Arc<AppState>>,
    Path(org_id): Path<String>,
    headers: HeaderMap,
    Json(habit): Json<pb::HabitInput>,
) -> ApiResult<Json<pb::Habit>> {
    let req = with_user(
        &state,
        &headers,
        pb::CreateHabitRequest {
            org_id,
            habit: Some(habit),
        },
    )?;
    let resp = connect(&state)
        .await?
        .create_habit(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn update_habit(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(habit): Json<pb::HabitInput>,
) -> ApiResult<Json<pb::Habit>> {
    let req = with_user(
        &state,
        &headers,
        pb::UpdateHabitRequest {
            id,
            habit: Some(habit),
        },
    )?;
    let resp = connect(&state)
        .await?
        .update_habit(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn delete_habit(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<pb::DeleteHabitResponse>> {
    let req = with_user(&state, &headers, pb::DeleteHabitRequest { id })?;
    let resp = connect(&state)
        .await?
        .delete_habit(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn checkin(
    State(state): State<Arc<AppState>>,
    Path((habit_id, date)): Path<(String, String)>,
    headers: HeaderMap,
    Json(mut body): Json<pb::CheckinRequest>,
) -> ApiResult<Json<pb::Habit>> {
    let req = with_user(&state, &headers, {
        body.habit_id = habit_id;
        body.date = date;
        body
    })?;
    let resp = connect(&state).await?.checkin(req).await.map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn habit_history(
    State(state): State<Arc<AppState>>,
    Path(habit_id): Path<String>,
    headers: HeaderMap,
    Query(q): Query<WindowQuery>,
) -> ApiResult<Json<pb::GetHabitHistoryResponse>> {
    let req = with_user(
        &state,
        &headers,
        pb::GetHabitHistoryRequest {
            habit_id,
            from: q.from.unwrap_or_default(),
            to: q.to.unwrap_or_default(),
        },
    )?;
    let resp = connect(&state)
        .await?
        .get_habit_history(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn abandon_session(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<pb::Session>> {
    let req = with_user(&state, &headers, pb::SessionIdRequest { id })?;
    let resp = connect(&state)
        .await?
        .abandon_session(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn unseen_session(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<Json<pb::UnseenSessionResponse>> {
    let req = with_user(&state, &headers, pb::GetUnseenSessionRequest {})?;
    let resp = connect(&state)
        .await?
        .get_unseen_session(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn mark_session_seen(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<pb::MarkSessionSeenResponse>> {
    let req = with_user(&state, &headers, pb::SessionIdRequest { id })?;
    let resp = connect(&state)
        .await?
        .mark_session_seen(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

#[derive(Debug, Deserialize, Default)]
struct CityQuery {
    #[serde(default)]
    user_id: Option<String>,
    #[serde(default)]
    from: Option<String>,
    #[serde(default)]
    to: Option<String>,
}

async fn get_city(
    State(state): State<Arc<AppState>>,
    Path(org_id): Path<String>,
    Query(q): Query<CityQuery>,
    headers: HeaderMap,
) -> ApiResult<Json<pb::GetCityResponse>> {
    let req = with_user(
        &state,
        &headers,
        pb::GetCityRequest {
            org_id,
            user_id: q.user_id.unwrap_or_default(),
            from: q.from.unwrap_or_default(),
            to: q.to.unwrap_or_default(),
        },
    )?;
    let resp = connect(&state)
        .await?
        .get_city(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn get_catalog(
    State(state): State<Arc<AppState>>,
    Path(org_id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<pb::GetCatalogResponse>> {
    let req = with_user(&state, &headers, pb::GetCatalogRequest { org_id })?;
    let resp = connect(&state)
        .await?
        .get_catalog(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn move_building(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(mut body): Json<pb::MoveBuildingRequest>,
) -> ApiResult<Json<pb::Building>> {
    body.id = id;
    let req = with_user(&state, &headers, body)?;
    let resp = connect(&state)
        .await?
        .move_building(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn clear_ruin(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<pb::ClearRuinResponse>> {
    let req = with_user(&state, &headers, pb::ClearRuinRequest { id })?;
    let resp = connect(&state)
        .await?
        .clear_ruin(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn get_prefs(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<Json<pb::FocusPrefs>> {
    let req = with_user(&state, &headers, pb::GetPrefsRequest {})?;
    let resp = connect(&state)
        .await?
        .get_prefs(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn update_prefs(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(prefs): Json<pb::FocusPrefs>,
) -> ApiResult<Json<pb::FocusPrefs>> {
    let req = with_user(
        &state,
        &headers,
        pb::UpdatePrefsRequest { prefs: Some(prefs) },
    )?;
    let resp = connect(&state)
        .await?
        .update_prefs(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}
