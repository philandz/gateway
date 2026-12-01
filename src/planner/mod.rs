//! Gateway REST routes for the planner service (Life OS M2), served at `/api/planner/...`.
//! Proto messages pass through as JSON; ids in the path win over anything in the body.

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

use crate::pb::service::planner as pb;
use crate::pb::service::planner::planner_service_client::PlannerServiceClient;
use crate::portfolio::{api_err, internal_error};
use crate::AppState;
use philand_error::ErrorEnvelope as ErrorResponse;

type ApiResult<T> = Result<T, (StatusCode, Json<ErrorResponse>)>;

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/orgs/{org_id}/dates", get(list_dates).post(create_date))
        .route(
            "/dates/{id}",
            get(get_date).put(update_date).delete(delete_date),
        )
        .route("/orgs/{org_id}/occurrences", get(list_occurrences))
        .route("/lunar/convert", post(convert_date))
        .route(
            "/orgs/{org_id}/contacts",
            get(list_contacts).post(create_contact),
        )
        .route("/contacts/{id}", put(update_contact).delete(delete_contact))
}

async fn connect(state: &AppState) -> ApiResult<PlannerServiceClient<Channel>> {
    PlannerServiceClient::connect(state.planner_grpc_url.clone())
        .await
        .map_err(|e| internal_error(format!("connect: {e}")))
}

/// SECURITY: the planner service trusts `x-user-id`, so the token is verified here first.
fn with_user<T>(state: &AppState, headers: &HeaderMap, body: T) -> ApiResult<GrpcRequest<T>> {
    let mut req = crate::auth::request_with_user(&state.jwt_secret, headers, body)
        .map_err(|e| api_err(tonic::Status::unauthenticated(e.message())))?;
    req.metadata_mut().remove("x-service-actor");
    Ok(req)
}

#[derive(Debug, Deserialize, Default)]
struct ListDatesQuery {
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    q: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
struct WindowQuery {
    #[serde(default)]
    from: Option<String>,
    #[serde(default)]
    to: Option<String>,
}

async fn list_dates(
    State(state): State<Arc<AppState>>,
    Path(org_id): Path<String>,
    Query(q): Query<ListDatesQuery>,
    headers: HeaderMap,
) -> ApiResult<Json<pb::ListDatesResponse>> {
    let req = with_user(
        &state,
        &headers,
        pb::ListDatesRequest {
            org_id,
            kind: q.kind.unwrap_or_default(),
            q: q.q.unwrap_or_default(),
        },
    )?;
    let resp = connect(&state)
        .await?
        .list_dates(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn create_date(
    State(state): State<Arc<AppState>>,
    Path(org_id): Path<String>,
    headers: HeaderMap,
    Json(date): Json<pb::ImportantDateInput>,
) -> ApiResult<Json<pb::ImportantDate>> {
    let req = with_user(
        &state,
        &headers,
        pb::CreateDateRequest {
            org_id,
            date: Some(date),
        },
    )?;
    let resp = connect(&state)
        .await?
        .create_date(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn get_date(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<pb::ImportantDate>> {
    let req = with_user(&state, &headers, pb::GetDateRequest { id })?;
    let resp = connect(&state)
        .await?
        .get_date(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn update_date(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(date): Json<pb::ImportantDateInput>,
) -> ApiResult<Json<pb::ImportantDate>> {
    let req = with_user(
        &state,
        &headers,
        pb::UpdateDateRequest {
            id,
            date: Some(date),
        },
    )?;
    let resp = connect(&state)
        .await?
        .update_date(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn delete_date(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<pb::DeleteDateResponse>> {
    let req = with_user(&state, &headers, pb::DeleteDateRequest { id })?;
    let resp = connect(&state)
        .await?
        .delete_date(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn list_occurrences(
    State(state): State<Arc<AppState>>,
    Path(org_id): Path<String>,
    Query(q): Query<WindowQuery>,
    headers: HeaderMap,
) -> ApiResult<Json<pb::ListOccurrencesResponse>> {
    let req = with_user(
        &state,
        &headers,
        pb::ListOccurrencesRequest {
            org_id,
            from: q.from.unwrap_or_default(),
            to: q.to.unwrap_or_default(),
        },
    )?;
    let resp = connect(&state)
        .await?
        .list_occurrences(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn convert_date(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<pb::ConvertDateRequest>,
) -> ApiResult<Json<pb::ConvertDateResponse>> {
    let req = with_user(&state, &headers, body)?;
    let resp = connect(&state)
        .await?
        .convert_date(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn list_contacts(
    State(state): State<Arc<AppState>>,
    Path(org_id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<pb::ListContactsResponse>> {
    let req = with_user(&state, &headers, pb::ListContactsRequest { org_id })?;
    let resp = connect(&state)
        .await?
        .list_contacts(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn create_contact(
    State(state): State<Arc<AppState>>,
    Path(org_id): Path<String>,
    headers: HeaderMap,
    Json(contact): Json<pb::ContactInput>,
) -> ApiResult<Json<pb::Contact>> {
    let req = with_user(
        &state,
        &headers,
        pb::CreateContactRequest {
            org_id,
            contact: Some(contact),
        },
    )?;
    let resp = connect(&state)
        .await?
        .create_contact(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn update_contact(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(contact): Json<pb::ContactInput>,
) -> ApiResult<Json<pb::Contact>> {
    let req = with_user(
        &state,
        &headers,
        pb::UpdateContactRequest {
            id,
            contact: Some(contact),
        },
    )?;
    let resp = connect(&state)
        .await?
        .update_contact(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn delete_contact(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<pb::DeleteContactResponse>> {
    let req = with_user(&state, &headers, pb::DeleteContactRequest { id })?;
    let resp = connect(&state)
        .await?
        .delete_contact(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn date_input_accepts_partial_json() {
        let d: pb::ImportantDateInput = serde_json::from_value(serde_json::json!({
            "title": "Giỗ ông",
            "kind": "death_anniversary",
            "calendar": "lunar",
            "lunar": {"month": 3, "day": 10},
            "remind_days_before": [7, 1]
        }))
        .unwrap();
        assert_eq!(d.lunar.unwrap().month, 3);
        assert_eq!(d.repeat, "");
        assert_eq!(d.remind_days_before, vec![7, 1]);
    }
}
