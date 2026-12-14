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
        .route("/orgs/{org_id}/tasks", get(list_tasks).post(create_task))
        .route("/orgs/{org_id}/tasks/reorder", post(reorder_tasks))
        .route(
            "/tasks/{id}",
            get(get_task).put(update_task).delete(delete_task),
        )
        .route("/tasks/{id}/complete", post(complete_task))
        .route(
            "/orgs/{org_id}/projects",
            get(list_projects).post(create_project),
        )
        .route("/projects/{id}", put(update_project).delete(delete_project))
        .route(
            "/orgs/{org_id}/calendars",
            get(list_calendars).post(create_calendar),
        )
        .route(
            "/calendars/{id}",
            put(update_calendar).delete(delete_calendar),
        )
        .route("/orgs/{org_id}/events", post(create_event))
        .route(
            "/events/{id}",
            get(get_event).put(update_event).delete(delete_event),
        )
        .route("/orgs/{org_id}/agenda", get(get_agenda))
        .route(
            "/orgs/{org_id}/ics-tokens",
            get(list_ics_tokens).post(create_ics_token),
        )
        .route("/ics-tokens/{id}", axum::routing::delete(revoke_ics_token))
        .route("/orgs/{org_id}/items", get(list_items).post(create_item))
        .route("/items/{id}", put(update_item).delete(delete_item))
        // Members who leave (ADR-0001 §5).
        .route("/orgs/{org_id}/me/holdings", get(get_my_holdings))
        .route("/orgs/{org_id}/orphans", get(list_orphans))
        .route(
            "/orgs/{org_id}/orphans/assign",
            axum::routing::post(assign_orphan),
        )
        // Public: the secret token is the credential (calendar apps send no JWT).
        .route("/ics/{file}", get(ics_feed))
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

#[derive(Debug, Deserialize, Default)]
struct ListTasksQuery {
    #[serde(default)]
    view: Option<String>,
    #[serde(default)]
    project_id: Option<String>,
    #[serde(default)]
    parent_id: Option<String>,
    #[serde(default)]
    date_id: Option<String>,
}

async fn list_tasks(
    State(state): State<Arc<AppState>>,
    Path(org_id): Path<String>,
    Query(q): Query<ListTasksQuery>,
    headers: HeaderMap,
) -> ApiResult<Json<pb::ListTasksResponse>> {
    let req = with_user(
        &state,
        &headers,
        pb::ListTasksRequest {
            org_id,
            view: q.view.unwrap_or_default(),
            project_id: q.project_id.unwrap_or_default(),
            parent_id: q.parent_id.unwrap_or_default(),
            date_id: q.date_id.unwrap_or_default(),
        },
    )?;
    let resp = connect(&state)
        .await?
        .list_tasks(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn create_task(
    State(state): State<Arc<AppState>>,
    Path(org_id): Path<String>,
    headers: HeaderMap,
    Json(task): Json<pb::TaskInput>,
) -> ApiResult<Json<pb::Task>> {
    let req = with_user(
        &state,
        &headers,
        pb::CreateTaskRequest {
            org_id,
            task: Some(task),
        },
    )?;
    let resp = connect(&state)
        .await?
        .create_task(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn get_task(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<pb::Task>> {
    let req = with_user(&state, &headers, pb::GetTaskRequest { id })?;
    let resp = connect(&state)
        .await?
        .get_task(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn update_task(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(task): Json<pb::TaskInput>,
) -> ApiResult<Json<pb::Task>> {
    let req = with_user(
        &state,
        &headers,
        pb::UpdateTaskRequest {
            id,
            task: Some(task),
        },
    )?;
    let resp = connect(&state)
        .await?
        .update_task(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

#[derive(Debug, Deserialize, Default)]
struct CompleteBody {
    #[serde(default = "yes")]
    done: bool,
}

fn yes() -> bool {
    true
}

async fn complete_task(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<CompleteBody>,
) -> ApiResult<Json<pb::CompleteTaskResponse>> {
    let req = with_user(
        &state,
        &headers,
        pb::CompleteTaskRequest {
            id,
            done: body.done,
        },
    )?;
    let resp = connect(&state)
        .await?
        .complete_task(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn delete_task(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<pb::DeleteTaskResponse>> {
    let req = with_user(&state, &headers, pb::DeleteTaskRequest { id })?;
    let resp = connect(&state)
        .await?
        .delete_task(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

#[derive(Debug, Deserialize, Default)]
struct ReorderBody {
    #[serde(default)]
    task_ids: Vec<String>,
}

async fn reorder_tasks(
    State(state): State<Arc<AppState>>,
    Path(org_id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<ReorderBody>,
) -> ApiResult<Json<pb::ReorderTasksResponse>> {
    let req = with_user(
        &state,
        &headers,
        pb::ReorderTasksRequest {
            org_id,
            task_ids: body.task_ids,
        },
    )?;
    let resp = connect(&state)
        .await?
        .reorder_tasks(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

#[derive(Debug, Deserialize, Default)]
struct ListProjectsQuery {
    #[serde(default)]
    include_archived: Option<bool>,
}

async fn list_projects(
    State(state): State<Arc<AppState>>,
    Path(org_id): Path<String>,
    Query(q): Query<ListProjectsQuery>,
    headers: HeaderMap,
) -> ApiResult<Json<pb::ListProjectsResponse>> {
    let req = with_user(
        &state,
        &headers,
        pb::ListProjectsRequest {
            org_id,
            include_archived: q.include_archived.unwrap_or(false),
        },
    )?;
    let resp = connect(&state)
        .await?
        .list_projects(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn create_project(
    State(state): State<Arc<AppState>>,
    Path(org_id): Path<String>,
    headers: HeaderMap,
    Json(project): Json<pb::ProjectInput>,
) -> ApiResult<Json<pb::Project>> {
    let req = with_user(
        &state,
        &headers,
        pb::CreateProjectRequest {
            org_id,
            project: Some(project),
        },
    )?;
    let resp = connect(&state)
        .await?
        .create_project(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn update_project(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(project): Json<pb::ProjectInput>,
) -> ApiResult<Json<pb::Project>> {
    let req = with_user(
        &state,
        &headers,
        pb::UpdateProjectRequest {
            id,
            project: Some(project),
        },
    )?;
    let resp = connect(&state)
        .await?
        .update_project(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn delete_project(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<pb::DeleteProjectResponse>> {
    let req = with_user(&state, &headers, pb::DeleteProjectRequest { id })?;
    let resp = connect(&state)
        .await?
        .delete_project(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

// -- calendar (M4) ------------------------------------------------------------------------

async fn list_calendars(
    State(state): State<Arc<AppState>>,
    Path(org_id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<pb::ListCalendarsResponse>> {
    let req = with_user(&state, &headers, pb::ListCalendarsRequest { org_id })?;
    let resp = connect(&state)
        .await?
        .list_calendars(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn create_calendar(
    State(state): State<Arc<AppState>>,
    Path(org_id): Path<String>,
    headers: HeaderMap,
    Json(calendar): Json<pb::CalendarInput>,
) -> ApiResult<Json<pb::Calendar>> {
    let req = with_user(
        &state,
        &headers,
        pb::CreateCalendarRequest {
            org_id,
            calendar: Some(calendar),
        },
    )?;
    let resp = connect(&state)
        .await?
        .create_calendar(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn update_calendar(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(calendar): Json<pb::CalendarInput>,
) -> ApiResult<Json<pb::Calendar>> {
    let req = with_user(
        &state,
        &headers,
        pb::UpdateCalendarRequest {
            id,
            calendar: Some(calendar),
        },
    )?;
    let resp = connect(&state)
        .await?
        .update_calendar(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn delete_calendar(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<pb::DeleteCalendarResponse>> {
    let req = with_user(&state, &headers, pb::DeleteCalendarRequest { id })?;
    let resp = connect(&state)
        .await?
        .delete_calendar(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn create_event(
    State(state): State<Arc<AppState>>,
    Path(org_id): Path<String>,
    headers: HeaderMap,
    Json(event): Json<pb::EventInput>,
) -> ApiResult<Json<pb::Event>> {
    let req = with_user(
        &state,
        &headers,
        pb::CreateEventRequest {
            org_id,
            event: Some(event),
        },
    )?;
    let resp = connect(&state)
        .await?
        .create_event(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn get_event(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<pb::Event>> {
    let req = with_user(&state, &headers, pb::GetEventRequest { id })?;
    let resp = connect(&state)
        .await?
        .get_event(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

/// Body: `{event, scope, occurrence_date}`.
async fn update_event(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(mut body): Json<pb::UpdateEventRequest>,
) -> ApiResult<Json<pb::Event>> {
    body.id = id;
    let req = with_user(&state, &headers, body)?;
    let resp = connect(&state)
        .await?
        .update_event(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

#[derive(Debug, Deserialize, Default)]
struct OccurrenceQuery {
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    occurrence_date: Option<String>,
}

async fn delete_event(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<OccurrenceQuery>,
    headers: HeaderMap,
) -> ApiResult<Json<pb::DeleteEventResponse>> {
    let req = with_user(
        &state,
        &headers,
        pb::DeleteEventRequest {
            id,
            scope: q.scope.unwrap_or_default(),
            occurrence_date: q.occurrence_date.unwrap_or_default(),
        },
    )?;
    let resp = connect(&state)
        .await?
        .delete_event(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

#[derive(Debug, Deserialize, Default)]
struct AgendaQuery {
    #[serde(default)]
    from: Option<String>,
    #[serde(default)]
    to: Option<String>,
    #[serde(default)]
    exclude_tasks: Option<bool>,
    #[serde(default)]
    exclude_dates: Option<bool>,
}

async fn get_agenda(
    State(state): State<Arc<AppState>>,
    Path(org_id): Path<String>,
    Query(q): Query<AgendaQuery>,
    headers: HeaderMap,
) -> ApiResult<Json<pb::GetAgendaResponse>> {
    let req = with_user(
        &state,
        &headers,
        pb::GetAgendaRequest {
            org_id,
            from: q.from.unwrap_or_default(),
            to: q.to.unwrap_or_default(),
            exclude_tasks: q.exclude_tasks.unwrap_or(false),
            exclude_dates: q.exclude_dates.unwrap_or(false),
        },
    )?;
    let resp = connect(&state)
        .await?
        .get_agenda(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

#[derive(Debug, Deserialize, Default)]
struct TokenBody {
    #[serde(default)]
    label: String,
}

async fn create_ics_token(
    State(state): State<Arc<AppState>>,
    Path(org_id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<TokenBody>,
) -> ApiResult<Json<pb::CreateIcsTokenResponse>> {
    let req = with_user(
        &state,
        &headers,
        pb::CreateIcsTokenRequest {
            org_id,
            label: body.label,
        },
    )?;
    let resp = connect(&state)
        .await?
        .create_ics_token(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn list_ics_tokens(
    State(state): State<Arc<AppState>>,
    Path(org_id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<pb::ListIcsTokensResponse>> {
    let req = with_user(&state, &headers, pb::ListIcsTokensRequest { org_id })?;
    let resp = connect(&state)
        .await?
        .list_ics_tokens(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn revoke_ics_token(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<pb::RevokeIcsTokenResponse>> {
    let req = with_user(&state, &headers, pb::RevokeIcsTokenRequest { id })?;
    let resp = connect(&state)
        .await?
        .revoke_ics_token(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

/// `GET /api/planner/ics/{token}.ics` — no JWT; answers 404 for any bad or revoked token.
async fn ics_feed(
    State(state): State<Arc<AppState>>,
    Path(file): Path<String>,
) -> Result<axum::response::Response, (StatusCode, Json<ErrorResponse>)> {
    use axum::response::IntoResponse;
    let token = file.strip_suffix(".ics").unwrap_or(&file).to_string();
    // No x-user-id is sent: the planner checks the token itself.
    let resp = connect(&state)
        .await?
        .get_ics_feed(GrpcRequest::new(pb::GetIcsFeedRequest { token }))
        .await
        .map_err(api_err)?;
    Ok((
        [
            (
                axum::http::header::CONTENT_TYPE,
                "text/calendar; charset=utf-8",
            ),
            (axum::http::header::CACHE_CONTROL, "private, max-age=300"),
        ],
        resp.into_inner().ics,
    )
        .into_response())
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

    #[test]
    fn complete_defaults_to_done() {
        let b: CompleteBody = serde_json::from_str("{}").unwrap();
        assert!(b.done);
        let b: CompleteBody = serde_json::from_str(r#"{"done": false}"#).unwrap();
        assert!(!b.done);
    }
}

#[derive(Debug, Deserialize, Default)]
struct ItemsQuery {
    #[serde(default)]
    q: Option<String>,
    #[serde(default)]
    category: Option<String>,
}

async fn list_items(
    State(state): State<Arc<AppState>>,
    Path(org_id): Path<String>,
    Query(q): Query<ItemsQuery>,
    headers: HeaderMap,
) -> ApiResult<Json<pb::ListItemsResponse>> {
    let req = with_user(
        &state,
        &headers,
        pb::ListItemsRequest {
            org_id,
            q: q.q.unwrap_or_default(),
            category: q.category.unwrap_or_default(),
        },
    )?;
    let resp = connect(&state)
        .await?
        .list_items(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn create_item(
    State(state): State<Arc<AppState>>,
    Path(org_id): Path<String>,
    headers: HeaderMap,
    Json(item): Json<pb::ItemInput>,
) -> ApiResult<Json<pb::Item>> {
    let req = with_user(
        &state,
        &headers,
        pb::CreateItemRequest {
            org_id,
            item: Some(item),
        },
    )?;
    let resp = connect(&state)
        .await?
        .create_item(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn update_item(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(item): Json<pb::ItemInput>,
) -> ApiResult<Json<pb::Item>> {
    let req = with_user(
        &state,
        &headers,
        pb::UpdateItemRequest {
            id,
            item: Some(item),
        },
    )?;
    let resp = connect(&state)
        .await?
        .update_item(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn delete_item(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<pb::DeleteItemResponse>> {
    let req = with_user(&state, &headers, pb::DeleteItemRequest { id })?;
    let resp = connect(&state)
        .await?
        .delete_item(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn get_my_holdings(
    State(state): State<Arc<AppState>>,
    Path(org_id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<pb::Holdings>> {
    let req = with_user(&state, &headers, pb::GetMyHoldingsRequest { org_id })?;
    let resp = connect(&state)
        .await?
        .get_my_holdings(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

async fn list_orphans(
    State(state): State<Arc<AppState>>,
    Path(org_id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<pb::ListOrphansResponse>> {
    let req = with_user(&state, &headers, pb::ListOrphansRequest { org_id })?;
    let resp = connect(&state)
        .await?
        .list_orphans(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}

#[derive(Deserialize)]
struct AssignOrphanBody {
    kind: String,
    id: String,
    user_id: String,
}

async fn assign_orphan(
    State(state): State<Arc<AppState>>,
    Path(org_id): Path<String>,
    headers: HeaderMap,
    Json(b): Json<AssignOrphanBody>,
) -> ApiResult<Json<pb::AssignOrphanResponse>> {
    let req = with_user(
        &state,
        &headers,
        pb::AssignOrphanRequest {
            org_id,
            kind: b.kind,
            id: b.id,
            user_id: b.user_id,
        },
    )?;
    let resp = connect(&state)
        .await?
        .assign_orphan(req)
        .await
        .map_err(api_err)?;
    Ok(Json(resp.into_inner()))
}
