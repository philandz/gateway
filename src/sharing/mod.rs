use std::sync::Arc;

use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::{delete, get, patch, post},
    Json, Router,
};
use serde::Deserialize;
use tonic::{metadata::MetadataValue, transport::Channel, Request as GrpcRequest, Status};

use crate::pb::service::sharing as pb;
use crate::pb::service::sharing::sharing_service_client::SharingServiceClient;
use crate::AppState;
use philand_error::ErrorEnvelope as ErrorResponse;

type ApiResult<T> = Result<T, (StatusCode, Json<ErrorResponse>)>;

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/budgets/{budget_id}/expenses",
            get(list_expenses).post(add_expense),
        )
        .route(
            "/expenses/{expense_id}",
            get(get_expense)
                .patch(update_expense)
                .delete(delete_expense),
        )
        .route("/budgets/{budget_id}/settlement", get(calculate_settlement))
        .route("/budgets/{budget_id}/archive", post(archive_budget))
        .route("/budgets/{budget_id}/reopen", post(reopen_budget))
        .route("/budgets/{budget_id}/join-link", post(generate_join_link))
        .route("/join-link/accept", post(accept_join_link))
        // --- Guest join ---
        .route("/join-link/preview", post(preview_join_link))
        .route("/join-link/accept-guest", post(join_as_guest))
        // --- Comments ---
        .route(
            "/expenses/{expense_id}/comments",
            get(list_comments).post(add_comment),
        )
        .route("/comments/{comment_id}", delete(delete_comment))
        // --- Activity ---
        .route("/budgets/{budget_id}/activity", get(list_activity))
        // --- Settlements ---
        .route(
            "/budgets/{budget_id}/settlements",
            get(list_settlements).post(mark_settled),
        )
        .route("/settlements/{confirmation_id}", delete(delete_settlement))
        // --- Participants ---
        .route("/budgets/{budget_id}/participants", get(list_participants))
        .route(
            "/budgets/{budget_id}/participants/{participant_id}",
            delete(revoke_participant),
        )
        // --- Ownership & roles ---
        .route(
            "/budgets/{budget_id}/transfer-ownership",
            post(transfer_ownership),
        )
        .route(
            "/budgets/{budget_id}/participants/{participant_id}/role",
            patch(update_member_role),
        )
        .route("/budgets/{budget_id}/leave", post(leave_budget))
        // --- Balances ---
        .route("/budgets/{budget_id}/balances", get(get_balances))
}

fn map_status(s: Status) -> (StatusCode, Json<ErrorResponse>) {
    let (http, env) = philand_error::http_error_from_tonic_status(&s);
    (http, Json(env))
}

async fn client(state: &AppState) -> ApiResult<SharingServiceClient<Channel>> {
    SharingServiceClient::connect(state.sharing_grpc_url.clone())
        .await
        .map_err(|e| map_status(Status::internal(e.to_string())))
}

fn with_user<T>(state: &AppState, headers: &HeaderMap, req: T) -> ApiResult<GrpcRequest<T>> {
    let auth = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| map_status(Status::unauthenticated("Missing Authorization header")))?;
    // SECURITY: the sharing service authenticates the caller from the
    // `x-user-id` metadata and has no JWT verification of its own. The
    // gateway is therefore the only place the token signature can be
    // checked — a forged `sub` must never reach the backend.
    let claims = crate::auth::verify_bearer(auth, &state.jwt_secret)
        .ok_or_else(|| map_status(Status::unauthenticated("Invalid or expired token")))?;
    let mut grpc_req = GrpcRequest::new(req);
    let value = MetadataValue::try_from(auth)
        .map_err(|_| map_status(Status::unauthenticated("Invalid Authorization header")))?;
    grpc_req.metadata_mut().insert("authorization", value);
    if let Ok(v) = MetadataValue::try_from(claims.user_id()) {
        grpc_req.metadata_mut().insert("x-user-id", v);
    }
    if !claims.kind().is_empty() {
        if let Ok(v) = MetadataValue::try_from(claims.kind()) {
            grpc_req.metadata_mut().insert("x-user-type", v);
        }
    }
    Ok(grpc_req)
}

fn with_user_or_guest<T>(
    state: &AppState,
    headers: &HeaderMap,
    req: T,
) -> ApiResult<GrpcRequest<T>> {
    let mut grpc_req = GrpcRequest::new(req);
    let auth = match headers.get("authorization").and_then(|v| v.to_str().ok()) {
        Some(a) => a,
        None => {
            // No Authorization header — skip adding any auth metadata.
            // The sharing service will reject requests that need auth
            // (or accept guests with just x-session-token from elsewhere).
            return Ok(grpc_req);
        }
    };
    if auth.starts_with("SharingSession ") {
        // Guest auth — the session token is hashed and resolved by the
        // sharing service itself, so there is no JWT to verify here.
        let token = auth.strip_prefix("SharingSession ").unwrap().trim();
        if let Ok(v) = MetadataValue::try_from(token) {
            grpc_req.metadata_mut().insert("x-session-token", v);
        }
    } else {
        // Member JWT auth — verify before trusting the `sub` claim.
        let claims = crate::auth::verify_bearer(auth, &state.jwt_secret)
            .ok_or_else(|| map_status(Status::unauthenticated("Invalid or expired token")))?;
        let value = MetadataValue::try_from(auth)
            .map_err(|_| map_status(Status::unauthenticated("Invalid Authorization header")))?;
        grpc_req.metadata_mut().insert("authorization", value);
        if let Ok(v) = MetadataValue::try_from(claims.user_id()) {
            grpc_req.metadata_mut().insert("x-user-id", v);
        }
        if !claims.kind().is_empty() {
            if let Ok(v) = MetadataValue::try_from(claims.kind()) {
                grpc_req.metadata_mut().insert("x-user-type", v);
            }
        }
    }
    Ok(grpc_req)
}

// ---------------------------------------------------------------------------
// Request types
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct AddExpenseRequest {
    paid_by: String,
    total_amount: i64,
    description: Option<String>,
    expense_date: String,
    category_id: Option<String>,
    split_method: Option<i32>,
    legs: Option<Vec<LegBody>>,
    #[serde(default)]
    items: Vec<ItemBody>,
    #[serde(default)]
    receipt_media_id: Option<String>,
}

#[derive(Deserialize)]
struct LegBody {
    user_id: String,
    amount: i64,
    #[serde(default)]
    weight: i64,
}

#[derive(Deserialize)]
struct AssignmentBody {
    user_id: String,
    #[serde(default)]
    numerator: i32,
}

#[derive(Deserialize)]
struct ItemBody {
    label: String,
    amount: i64,
    #[serde(default)]
    assignments: Vec<AssignmentBody>,
}

#[derive(Deserialize)]
struct AcceptJoinLinkBody {
    token: String,
    /// The joiner's own name, kept on the member row: someone from another workspace has no
    /// profile the budget's org can read. Optional for older clients.
    #[serde(default)]
    display_name: String,
}

#[derive(Deserialize)]
struct JoinAsGuestBody {
    token: String,
    display_name: String,
}

#[derive(Deserialize)]
struct AddCommentBody {
    body: String,
}

#[derive(Deserialize)]
struct MarkSettledBody {
    from_participant_id: String,
    to_participant_id: String,
    amount: i64,
    settled_at: String,
    note: Option<String>,
}

/// Query string for GET /sharing/budgets/:id/expenses. Every field is
/// optional; with none of them the full list is returned, as before.
#[derive(Deserialize, Default)]
struct ListExpensesQuery {
    q: Option<String>,
    date_from: Option<String>,
    date_to: Option<String>,
    /// Comma-joined participant ids.
    paid_by_ids: Option<String>,
    share_participant_ids: Option<String>,
    category_ids: Option<String>,
    sort_by: Option<String>,
    sort_dir: Option<String>,
    page: Option<i32>,
    page_size: Option<i32>,
    scope: Option<String>,
}

fn split_ids(v: &Option<String>) -> Vec<String> {
    v.as_deref()
        .unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

impl ListExpensesQuery {
    fn into_request(self, budget_id: String) -> pb::ListExpensesRequest {
        pb::ListExpensesRequest {
            budget_id,
            paid_by_ids: split_ids(&self.paid_by_ids),
            share_participant_ids: split_ids(&self.share_participant_ids),
            category_ids: split_ids(&self.category_ids),
            q: self.q,
            date_from: self.date_from,
            date_to: self.date_to,
            sort_by: self.sort_by,
            sort_dir: self.sort_dir,
            page: self.page,
            page_size: self.page_size,
            scope: self.scope,
        }
    }
}

#[derive(Deserialize)]
struct ActivityQuery {
    since: Option<i64>,
    limit: Option<i32>,
    date_from: Option<i64>,
    date_to: Option<i64>,
    actor_user_id: Option<String>,
    action: Option<String>,
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

async fn add_expense(
    State(state): State<Arc<AppState>>,
    Path(budget_id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<AddExpenseRequest>,
) -> ApiResult<(StatusCode, Json<serde_json::Value>)> {
    let mut c = client(&state).await?;
    let (legs, items) = build_legs_items(body.legs, body.items);

    let resp = c
        .add_expense(with_user_or_guest(
            &state,
            &headers,
            pb::AddExpenseRequest {
                budget_id,
                paid_by: body.paid_by,
                total_amount: body.total_amount,
                description: body.description.unwrap_or_default(),
                expense_date: body.expense_date,
                category_id: body.category_id.unwrap_or_default(),
                split_method: body.split_method.unwrap_or(1),
                legs,
                items,
                receipt_media_id: body.receipt_media_id.unwrap_or_default(),
            },
        )?)
        .await
        .map_err(map_status)?
        .into_inner();
    Ok((StatusCode::CREATED, Json(map_expense(&resp))))
}

fn build_legs_items(
    legs: Option<Vec<LegBody>>,
    items: Vec<ItemBody>,
) -> (Vec<pb::ExpenseLeg>, Vec<pb::ExpenseItem>) {
    let legs = legs
        .unwrap_or_default()
        .into_iter()
        .map(|l| pb::ExpenseLeg {
            user_id: l.user_id,
            amount: l.amount,
            weight: l.weight,
            share: 0,
        })
        .collect();
    let items = items
        .into_iter()
        .map(|it| pb::ExpenseItem {
            id: String::new(),
            expense_id: String::new(),
            label: it.label,
            amount: it.amount,
            assignments: it
                .assignments
                .into_iter()
                .map(|a| pb::ItemAssignment {
                    user_id: a.user_id,
                    numerator: a.numerator,
                    resolved_amount: 0,
                })
                .collect(),
        })
        .collect();
    (legs, items)
}

async fn update_expense(
    State(state): State<Arc<AppState>>,
    Path(expense_id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<AddExpenseRequest>,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    let (legs, items) = build_legs_items(body.legs, body.items);
    let resp = c
        .update_expense(with_user_or_guest(
            &state,
            &headers,
            pb::UpdateExpenseRequest {
                expense_id,
                paid_by: body.paid_by,
                total_amount: body.total_amount,
                description: body.description.unwrap_or_default(),
                expense_date: body.expense_date,
                category_id: body.category_id.unwrap_or_default(),
                split_method: body.split_method.unwrap_or(1),
                legs,
                items,
                receipt_media_id: body.receipt_media_id.unwrap_or_default(),
            },
        )?)
        .await
        .map_err(map_status)?
        .into_inner();
    Ok(Json(map_expense(&resp)))
}

async fn get_expense(
    State(state): State<Arc<AppState>>,
    Path(expense_id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    let resp = c
        .get_expense(with_user_or_guest(
            &state,
            &headers,
            pb::GetExpenseRequest { expense_id },
        )?)
        .await
        .map_err(map_status)?
        .into_inner();
    Ok(Json(map_expense(
        resp.expense.as_ref().unwrap_or(&pb::Expense::default()),
    )))
}

async fn list_expenses(
    State(state): State<Arc<AppState>>,
    Path(budget_id): Path<String>,
    Query(q): Query<ListExpensesQuery>,
    headers: HeaderMap,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    let resp = c
        .list_expenses(with_user_or_guest(
            &state,
            &headers,
            q.into_request(budget_id),
        )?)
        .await
        .map_err(map_status)?
        .into_inner();
    let expenses: Vec<serde_json::Value> = resp.expenses.iter().map(map_expense).collect();
    let mut body = serde_json::json!({ "expenses": expenses });
    if let Some(m) = resp.meta.as_ref() {
        body["meta"] = serde_json::json!({
            "page": m.page,
            "page_size": m.page_size,
            "total_pages": m.total_pages,
            "total_rows": m.total_rows,
            "total_amount": m.total_amount,
        });
    }
    Ok(Json(body))
}

async fn delete_expense(
    State(state): State<Arc<AppState>>,
    Path(expense_id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    c.delete_expense(with_user_or_guest(
        &state,
        &headers,
        pb::DeleteExpenseRequest { expense_id },
    )?)
    .await
    .map_err(map_status)?;
    Ok(Json(serde_json::json!({ "message": "Expense deleted" })))
}

async fn calculate_settlement(
    State(state): State<Arc<AppState>>,
    Path(budget_id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    let resp = c
        .calculate_settlement(with_user_or_guest(
            &state,
            &headers,
            pb::CalculateSettlementRequest { budget_id },
        )?)
        .await
        .map_err(map_status)?
        .into_inner();
    let transfers: Vec<serde_json::Value> = resp
        .transfers
        .iter()
        .map(|t| {
            serde_json::json!({
                "from_user_id": t.from_user_id,
                "from_name":    t.from_name,
                "to_user_id":   t.to_user_id,
                "to_name":      t.to_name,
                "amount":       t.amount,
            })
        })
        .collect();
    Ok(Json(
        serde_json::json!({ "budget_id": resp.budget_id, "transfers": transfers }),
    ))
}

async fn archive_budget(
    State(state): State<Arc<AppState>>,
    Path(budget_id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    let resp = c
        .archive_sharing_budget(with_user(
            &state,
            &headers,
            pb::SetSharingStatusRequest { budget_id },
        )?)
        .await
        .map_err(map_status)?
        .into_inner();
    Ok(Json(serde_json::json!({ "status": resp.status })))
}

async fn reopen_budget(
    State(state): State<Arc<AppState>>,
    Path(budget_id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    let resp = c
        .reopen_sharing_budget(with_user(
            &state,
            &headers,
            pb::SetSharingStatusRequest { budget_id },
        )?)
        .await
        .map_err(map_status)?
        .into_inner();
    Ok(Json(serde_json::json!({ "status": resp.status })))
}

async fn generate_join_link(
    State(state): State<Arc<AppState>>,
    Path(budget_id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<(StatusCode, Json<serde_json::Value>)> {
    let mut c = client(&state).await?;
    let resp = c
        .generate_join_link(with_user(
            &state,
            &headers,
            pb::GenerateJoinLinkRequest { budget_id },
        )?)
        .await
        .map_err(map_status)?
        .into_inner();
    Ok((
        StatusCode::CREATED,
        Json(serde_json::json!({
            "token":      resp.token,
            "budget_id":  resp.budget_id,
            "join_url":   resp.join_url,
            "expires_at": resp.expires_at,
        })),
    ))
}

async fn accept_join_link(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<AcceptJoinLinkBody>,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    // `accept_join_link` is the authenticated-member path: the caller must
    // present a valid JWT. We need the verified `sub` claim to bind the new
    // participant to the existing user. The signature and expiry are checked
    // here — an unverified `sub` would let anyone claim someone else's id.
    let user_id = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|auth| crate::auth::verify_bearer(auth, &state.jwt_secret))
        .map(|claims| claims.user_id().to_string())
        .ok_or_else(|| {
            map_status(Status::unauthenticated(
                "Invalid or missing JWT for accept_join_link",
            ))
        })?;
    c.accept_join_link(with_user(
        &state,
        &headers,
        pb::AcceptJoinLinkRequest {
            token: body.token,
            user_id,
            display_name: body.display_name.trim().chars().take(60).collect(),
        },
    )?)
    .await
    .map_err(map_status)?;
    Ok(Json(
        serde_json::json!({ "message": "Joined successfully" }),
    ))
}

// ---------------------------------------------------------------------------
// Guest join
// ---------------------------------------------------------------------------

async fn preview_join_link(
    State(state): State<Arc<AppState>>,
    Json(body): Json<serde_json::Value>,
) -> ApiResult<Json<serde_json::Value>> {
    let token = body
        .get("token")
        .and_then(|v| v.as_str())
        .ok_or_else(|| map_status(Status::invalid_argument("token is required")))?;
    let mut c = client(&state).await?;
    let resp = c
        .preview_join_link(GrpcRequest::new(pb::PreviewJoinLinkRequest {
            token: token.to_string(),
        }))
        .await
        .map_err(map_status)?
        .into_inner();
    Ok(Json(serde_json::json!({
        "budget_id":    resp.budget_id,
        "currency":     resp.currency,
        "expires_at":   resp.expires_at,
        "member_count": resp.member_count,
        "valid":        resp.valid,
    })))
}

async fn join_as_guest(
    State(state): State<Arc<AppState>>,
    Json(body): Json<JoinAsGuestBody>,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    let resp = c
        .join_as_guest(GrpcRequest::new(pb::JoinAsGuestRequest {
            token: body.token.clone(),
            display_name: body.display_name.clone(),
        }))
        .await
        .map_err(map_status)?
        .into_inner();
    Ok(Json(serde_json::json!({
        "session_token":  resp.session_token,
        "participant_id": resp.participant_id,
        "budget_id":      resp.budget_id,
        "display_name":   resp.display_name,
    })))
}

// ---------------------------------------------------------------------------
// Comments
// ---------------------------------------------------------------------------

async fn add_comment(
    State(state): State<Arc<AppState>>,
    Path(expense_id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<AddCommentBody>,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    let resp = c
        .add_comment(with_user_or_guest(
            &state,
            &headers,
            pb::AddCommentRequest {
                expense_id,
                body: body.body,
            },
        )?)
        .await
        .map_err(map_status)?
        .into_inner();
    Ok(Json(
        serde_json::json!({ "comment": map_comment(resp.comment.as_ref()) }),
    ))
}

async fn list_comments(
    State(state): State<Arc<AppState>>,
    Path(expense_id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    let resp = c
        .list_comments(with_user_or_guest(
            &state,
            &headers,
            pb::ListCommentsRequest { expense_id },
        )?)
        .await
        .map_err(map_status)?
        .into_inner();
    let comments: Vec<serde_json::Value> =
        resp.comments.iter().map(|c| map_comment(Some(c))).collect();
    Ok(Json(serde_json::json!({ "comments": comments })))
}

async fn delete_comment(
    State(state): State<Arc<AppState>>,
    Path(comment_id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    c.delete_comment(with_user_or_guest(
        &state,
        &headers,
        pb::DeleteCommentRequest { comment_id },
    )?)
    .await
    .map_err(map_status)?;
    Ok(Json(serde_json::json!({ "success": true })))
}

// ---------------------------------------------------------------------------
// Activity
// ---------------------------------------------------------------------------

async fn list_activity(
    State(state): State<Arc<AppState>>,
    Path(budget_id): Path<String>,
    headers: HeaderMap,
    Query(params): Query<ActivityQuery>,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    let resp = c
        .list_activity(with_user_or_guest(
            &state,
            &headers,
            pb::ListActivityRequest {
                budget_id,
                since_unix: params.since.unwrap_or(0),
                limit: params.limit.unwrap_or(50),
                date_from_unix: params.date_from.unwrap_or(0),
                date_to_unix: params.date_to.unwrap_or(0),
                actor_user_id: params.actor_user_id.unwrap_or_default(),
                action: params.action.unwrap_or_default(),
            },
        )?)
        .await
        .map_err(map_status)?
        .into_inner();
    let entries: Vec<serde_json::Value> = resp
        .entries
        .iter()
        .map(|e| {
            serde_json::json!({
                "id":                    e.id,
                "budget_id":             e.budget_id,
                "actor_participant_id":  e.actor_participant_id,
                "actor_display_name":    e.actor_display_name,
                "action":                e.action,
                "target_type":           e.target_type,
                "target_id":             e.target_id,
                "metadata_json":         e.metadata_json,
                "created_at":            e.created_at,
            })
        })
        .collect();
    Ok(Json(serde_json::json!({ "entries": entries })))
}

// ---------------------------------------------------------------------------
// Settlements
// ---------------------------------------------------------------------------

async fn list_settlements(
    State(state): State<Arc<AppState>>,
    Path(budget_id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    let resp = c
        .list_settlements(with_user_or_guest(
            &state,
            &headers,
            pb::ListSettlementsRequest { budget_id },
        )?)
        .await
        .map_err(map_status)?
        .into_inner();
    let confirmations: Vec<serde_json::Value> = resp
        .confirmations
        .iter()
        .map(|s| {
            serde_json::json!({
                "id":                       s.id,
                "budget_id":                s.budget_id,
                "from_participant_id":      s.from_participant_id,
                "to_participant_id":        s.to_participant_id,
                "amount":                   s.amount,
                "settled_at":               s.settled_at,
                "note":                     s.note,
                "settled_by_participant_id": s.settled_by_participant_id,
                "created_at":               s.created_at,
            })
        })
        .collect();
    Ok(Json(serde_json::json!({ "confirmations": confirmations })))
}

async fn mark_settled(
    State(state): State<Arc<AppState>>,
    Path(budget_id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<MarkSettledBody>,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    // TODO(decision): `with_user_or_guest` allows a guest session token to
    // call this endpoint. The spec is unambiguous: `infra/.ai/spec/08-sharing-budget.md`
    // §2.5 row "Mark a settlement as settled" grants ✅ to both Member and Guest.
    // If the product team reverses this decision, switch the call below to
    // `with_user` so only JWT-authenticated members can settle. Do not also
    // remove the `with_user_or_guest` machinery from the other endpoints
    // (add_expense / add_comment) without re-reading the full §2.5 table.
    let resp = c
        .mark_settled(with_user_or_guest(
            &state,
            &headers,
            pb::MarkSettledRequest {
                budget_id,
                from_participant_id: body.from_participant_id,
                to_participant_id: body.to_participant_id,
                amount: body.amount,
                settled_at: body.settled_at,
                note: body.note.unwrap_or_default(),
            },
        )?)
        .await
        .map_err(map_status)?
        .into_inner();
    Ok(Json(serde_json::json!({
        "id":                       resp.id,
        "budget_id":                resp.budget_id,
        "from_participant_id":      resp.from_participant_id,
        "to_participant_id":        resp.to_participant_id,
        "amount":                   resp.amount,
        "settled_at":               resp.settled_at,
        "note":                     resp.note,
        "settled_by_participant_id": resp.settled_by_participant_id,
        "created_at":               resp.created_at,
    })))
}

async fn delete_settlement(
    State(state): State<Arc<AppState>>,
    Path(confirmation_id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    c.delete_settlement(with_user(
        &state,
        &headers,
        pb::DeleteSettlementRequest { confirmation_id },
    )?)
    .await
    .map_err(map_status)?;
    Ok(Json(serde_json::json!({ "success": true })))
}

// ---------------------------------------------------------------------------
// Participants
// ---------------------------------------------------------------------------

async fn list_participants(
    State(state): State<Arc<AppState>>,
    Path(budget_id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    let resp = c
        .list_participants(with_user_or_guest(
            &state,
            &headers,
            pb::ListParticipantsRequest { budget_id },
        )?)
        .await
        .map_err(map_status)?
        .into_inner();
    let participants: Vec<serde_json::Value> = resp
        .participants
        .iter()
        .map(|p| {
            serde_json::json!({
                "participant_id": p.participant_id,
                "budget_id":      p.budget_id,
                "kind":           p.kind,
                "display_name":   p.display_name,
                "joined_at":      p.joined_at,
                "last_seen_at":   p.last_seen_at,
                "revoked":        p.revoked,
                "user_id":        p.user_id,
            })
        })
        .collect();
    Ok(Json(serde_json::json!({ "participants": participants })))
}

async fn revoke_participant(
    State(state): State<Arc<AppState>>,
    Path((budget_id, participant_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    c.revoke_participant(with_user(
        &state,
        &headers,
        pb::RevokeParticipantRequest {
            budget_id,
            participant_id,
        },
    )?)
    .await
    .map_err(map_status)?;
    Ok(Json(serde_json::json!({ "success": true })))
}

// ---------------------------------------------------------------------------
// Ownership & roles
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct TransferOwnershipBody {
    to_user_id: String,
}

async fn transfer_ownership(
    State(state): State<Arc<AppState>>,
    Path(budget_id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<TransferOwnershipBody>,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    let resp = c
        .transfer_ownership(with_user(
            &state,
            &headers,
            pb::TransferOwnershipRequest {
                budget_id,
                to_user_id: body.to_user_id,
            },
        )?)
        .await
        .map_err(map_status)?
        .into_inner();
    let p = resp.participant.as_ref();
    Ok(Json(serde_json::json!({
        "user_id":       p.map(|p| &p.user_id).unwrap_or(&String::new()),
        "display_name":  p.map(|p| &p.display_name).unwrap_or(&String::new()),
        "email":         p.map(|p| &p.email).unwrap_or(&String::new()),
        "net_balance":   p.map(|p| p.net_balance).unwrap_or(0),
    })))
}

#[derive(Deserialize)]
struct UpdateMemberRoleBody {
    role: String,
}

async fn update_member_role(
    State(state): State<Arc<AppState>>,
    Path((budget_id, participant_id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<UpdateMemberRoleBody>,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    let resp = c
        .update_member_role(with_user(
            &state,
            &headers,
            pb::UpdateMemberRoleRequest {
                budget_id,
                participant_id,
                role: body.role,
            },
        )?)
        .await
        .map_err(map_status)?
        .into_inner();
    let p = resp.participant.as_ref();
    Ok(Json(serde_json::json!({
        "user_id":       p.map(|p| &p.user_id).unwrap_or(&String::new()),
        "display_name":  p.map(|p| &p.display_name).unwrap_or(&String::new()),
        "email":         p.map(|p| &p.email).unwrap_or(&String::new()),
        "net_balance":   p.map(|p| p.net_balance).unwrap_or(0),
    })))
}

async fn leave_budget(
    State(state): State<Arc<AppState>>,
    Path(budget_id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    c.leave_budget(with_user_or_guest(
        &state,
        &headers,
        pb::LeaveBudgetRequest { budget_id },
    )?)
    .await
    .map_err(map_status)?;
    Ok(Json(serde_json::json!({ "success": true })))
}

// ---------------------------------------------------------------------------
// Balances
// ---------------------------------------------------------------------------

async fn get_balances(
    State(state): State<Arc<AppState>>,
    Path(budget_id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    let resp = c
        .get_balances(with_user_or_guest(
            &state,
            &headers,
            pb::GetBalancesRequest { budget_id },
        )?)
        .await
        .map_err(map_status)?
        .into_inner();
    let balances: Vec<serde_json::Value> = resp
        .balances
        .iter()
        .map(|b| {
            serde_json::json!({
                "user_id":       b.user_id,
                "display_name":  b.display_name,
                "email":         b.email,
                "net_balance":   b.net_balance,
            })
        })
        .collect();
    Ok(Json(serde_json::json!({ "balances": balances })))
}

// ---------------------------------------------------------------------------
// Mapper
// ---------------------------------------------------------------------------

/// JSON label for a split method.
///
/// The REST DTO layer must NOT emit the raw protobuf enum — serde emits the
/// Rust variant name ("Equal"), while the clients compare against the
/// canonical lowercase labels ("equal").
fn split_method_to_string(v: i32) -> &'static str {
    match pb::SplitMethod::try_from(v).unwrap_or(pb::SplitMethod::Unspecified) {
        pb::SplitMethod::Equal => "equal",
        pb::SplitMethod::Custom => "custom",
        pb::SplitMethod::Weighted => "weighted",
        pb::SplitMethod::Percentage => "percentage",
        pb::SplitMethod::ByItem => "by_item",
        pb::SplitMethod::Unspecified => "equal",
    }
}

fn map_expense(e: &pb::Expense) -> serde_json::Value {
    let base = e.base.as_ref();
    serde_json::json!({
        "id":               base.map(|b| b.id.as_str()).unwrap_or_default(),
        "budget_id":        e.budget_id,
        "paid_by":          e.paid_by,
        "total_amount":     e.total_amount,
        "description":      e.description,
        "expense_date":     e.expense_date,
        "category_id":      e.category_id,
        "split_method":     split_method_to_string(e.split_method),
        "receipt_media_id": e.receipt_media_id,
        "legs": e.legs.iter().map(|l| serde_json::json!({
            "user_id": l.user_id,
            "amount":  l.amount,
            "weight":  l.weight,
            "share":   l.share,
        })).collect::<Vec<_>>(),
        "items": e.items.iter().map(|it| serde_json::json!({
            "id":          it.id,
            "expense_id":  it.expense_id,
            "label":       it.label,
            "amount":      it.amount,
            "assignments": it.assignments.iter().map(|a| serde_json::json!({
                "user_id":         a.user_id,
                "numerator":       a.numerator,
                "resolved_amount": a.resolved_amount,
            })).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
        "created_by":   base.map(|b| b.created_by.as_str()).unwrap_or_default(),
        "created_at":   base.map(|b| b.created_at).unwrap_or(0),
        "updated_at":   base.map(|b| b.updated_at).unwrap_or(0),
    })
}

fn map_comment(c: Option<&pb::ExpenseComment>) -> serde_json::Value {
    match c {
        Some(c) => serde_json::json!({
            "id":                    c.id,
            "expense_id":            c.expense_id,
            "author_participant_id": c.author_participant_id,
            "author_display_name":   c.author_display_name,
            "body":                  c.body,
            "created_at":            c.created_at,
            "deleted":               c.deleted,
        }),
        None => serde_json::json!({}),
    }
}

#[cfg(test)]
mod list_expenses_query_tests {
    use super::*;

    #[test]
    fn empty_query_maps_to_an_unfiltered_request() {
        let q: ListExpensesQuery = serde_urlencoded::from_str("").unwrap();
        let r = q.into_request("b1".into());
        assert_eq!(r.budget_id, "b1");
        assert!(r.paid_by_ids.is_empty() && r.page_size.is_none() && r.q.is_none());
    }

    #[test]
    fn comma_joined_ids_are_split_and_blanks_dropped() {
        let q: ListExpensesQuery = serde_urlencoded::from_str(
            "paid_by_ids=a,b,,%20c&share_participant_ids=x&page=2&page_size=30&sort_dir=asc",
        )
        .unwrap();
        let r = q.into_request("b".into());
        assert_eq!(r.paid_by_ids, vec!["a", "b", "c"]);
        assert_eq!(r.share_participant_ids, vec!["x"]);
        assert_eq!((r.page, r.page_size), (Some(2), Some(30)));
        assert_eq!(r.sort_dir.as_deref(), Some("asc"));
    }
}
