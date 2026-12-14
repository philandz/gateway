//! Gateway REST routes for the notes service (Life OS M7), served at `/api/notes/...`.
//! Proto messages pass through as JSON; ids in the path win over the body.

use std::sync::Arc;

use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;
use tonic::transport::Channel;
use tonic::Request as GrpcRequest;

use crate::pb::service::notes as pb;
use crate::pb::service::notes::notes_service_client::NotesServiceClient;
use crate::portfolio::{api_err, internal_error};
use crate::AppState;
use philand_error::ErrorEnvelope as ErrorResponse;

type ApiResult<T> = Result<T, (StatusCode, Json<ErrorResponse>)>;

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/orgs/{org_id}/notes", get(list_notes).post(create_note))
        .route("/orgs/{org_id}/tags", get(list_tags))
        .route(
            "/notes/{id}",
            get(get_note).put(update_note).delete(delete_note),
        )
        .route("/notes/{note_id}/versions", get(list_versions))
        .route("/notes/{note_id}/versions/{version}", get(get_version))
        .route(
            "/notes/{note_id}/versions/{version}/restore",
            post(restore_version),
        )
}

async fn connect(state: &AppState) -> ApiResult<NotesServiceClient<Channel>> {
    NotesServiceClient::connect(state.notes_grpc_url.clone())
        .await
        .map_err(|e| internal_error(format!("connect: {e}")))
}

/// SECURITY: the notes service trusts `x-user-id`, so the token is verified here first.
fn with_user<T>(state: &AppState, headers: &HeaderMap, body: T) -> ApiResult<GrpcRequest<T>> {
    let mut req = crate::auth::request_with_user(&state.jwt_secret, headers, body)
        .map_err(|e| api_err(tonic::Status::unauthenticated(e.message())))?;
    req.metadata_mut().remove("x-service-actor");
    Ok(req)
}

#[derive(Debug, Deserialize, Default)]
struct ListQuery {
    #[serde(default)]
    q: Option<String>,
    #[serde(default)]
    tag: Option<String>,
    #[serde(default)]
    link_kind: Option<String>,
    #[serde(default)]
    link_id: Option<String>,
    #[serde(default)]
    include_archived: Option<bool>,
    #[serde(default)]
    limit: Option<i32>,
}

async fn list_notes(
    State(state): State<Arc<AppState>>,
    Path(org_id): Path<String>,
    headers: HeaderMap,
    Query(q): Query<ListQuery>,
) -> ApiResult<Json<pb::ListNotesResponse>> {
    let req = with_user(
        &state,
        &headers,
        pb::ListNotesRequest {
            org_id,
            q: q.q.unwrap_or_default(),
            tag: q.tag.unwrap_or_default(),
            link_kind: q.link_kind.unwrap_or_default(),
            link_id: q.link_id.unwrap_or_default(),
            include_archived: q.include_archived.unwrap_or(false),
            limit: q.limit.unwrap_or(0),
        },
    )?;
    let resp = connect(&state)
        .await?
        .list_notes(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn create_note(
    State(state): State<Arc<AppState>>,
    Path(org_id): Path<String>,
    headers: HeaderMap,
    Json(note): Json<pb::NoteInput>,
) -> ApiResult<Json<pb::Note>> {
    let req = with_user(
        &state,
        &headers,
        pb::CreateNoteRequest {
            org_id,
            note: Some(note),
        },
    )?;
    let resp = connect(&state)
        .await?
        .create_note(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn get_note(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<pb::Note>> {
    let req = with_user(&state, &headers, pb::GetNoteRequest { id })?;
    let resp = connect(&state)
        .await?
        .get_note(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn update_note(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(mut body): Json<pb::UpdateNoteRequest>,
) -> ApiResult<Json<pb::Note>> {
    let req = with_user(&state, &headers, {
        body.id = id;
        body
    })?;
    let resp = connect(&state)
        .await?
        .update_note(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn delete_note(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<pb::DeleteNoteResponse>> {
    let req = with_user(&state, &headers, pb::DeleteNoteRequest { id })?;
    let resp = connect(&state)
        .await?
        .delete_note(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn list_versions(
    State(state): State<Arc<AppState>>,
    Path(note_id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<pb::ListVersionsResponse>> {
    let req = with_user(&state, &headers, pb::ListVersionsRequest { note_id })?;
    let resp = connect(&state)
        .await?
        .list_versions(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn get_version(
    State(state): State<Arc<AppState>>,
    Path((note_id, version)): Path<(String, i32)>,
    headers: HeaderMap,
) -> ApiResult<Json<pb::NoteVersion>> {
    let req = with_user(&state, &headers, pb::GetVersionRequest { note_id, version })?;
    let resp = connect(&state)
        .await?
        .get_version(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn restore_version(
    State(state): State<Arc<AppState>>,
    Path((note_id, version)): Path<(String, i32)>,
    headers: HeaderMap,
    body: Option<Json<pb::RestoreVersionRequest>>,
) -> ApiResult<Json<pb::Note>> {
    let req = with_user(&state, &headers, {
        let mut b = body.map(|Json(b)| b).unwrap_or_default();
        b.note_id = note_id;
        b.version = version;
        b
    })?;
    let resp = connect(&state)
        .await?
        .restore_version(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn list_tags(
    State(state): State<Arc<AppState>>,
    Path(org_id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<pb::ListTagsResponse>> {
    let req = with_user(&state, &headers, pb::ListTagsRequest { org_id })?;
    let resp = connect(&state)
        .await?
        .list_tags(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}
