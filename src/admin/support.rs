//! Super-admin support actions on users and organizations, the delete-impact
//! summary and the console's global search.

use axum::{
    extract::{Path, Query, State},
    http::HeaderMap,
    Json,
};
use serde::Deserialize;
use std::sync::Arc;
use std::time::Duration;

use super::{bearer, identity_client, map_status, with_auth, ApiError};
use crate::pb::service::identity as pb;
use crate::pb::shared::organization::OrgRole;
use crate::AppState;

type JsonResult = Result<Json<serde_json::Value>, ApiError>;

fn message(resp: pb::AdminActionResponse) -> Json<serde_json::Value> {
    Json(serde_json::json!({ "message": resp.message }))
}

fn parse_role(role: &str) -> i32 {
    match role {
        "admin" => OrgRole::OrAdmin as i32,
        "member" => OrgRole::OrMember as i32,
        "owner" => OrgRole::OrOwner as i32,
        _ => OrgRole::OrNone as i32,
    }
}

fn user_json(u: Option<&crate::pb::shared::user::User>) -> serde_json::Value {
    let Some(u) = u else {
        return serde_json::Value::Null;
    };
    let base = u.base.clone().unwrap_or_default();
    serde_json::json!({
        "base": { "id": base.id, "status": base.status, "created_at": base.created_at },
        "email": u.email,
        "display_name": u.display_name,
        "user_type": u.user_type,
        "last_login_at": u.last_login_at,
        "last_seen_at": u.last_seen_at,
        "login_count": u.login_count,
        "failed_login_count": u.failed_login_count,
        "has_password": u.has_password,
    })
}

// ---------------------------------------------------------------------------
// Users
// ---------------------------------------------------------------------------

pub async fn force_sign_out(
    State(state): State<Arc<AppState>>,
    Path(user_id): Path<String>,
    headers: HeaderMap,
) -> JsonResult {
    let mut c = identity_client(&state).await?;
    let resp = c
        .force_sign_out_user(with_auth(bearer(&headers)?, pb::AdminUserRef { user_id })?)
        .await
        .map_err(map_status)?;
    Ok(message(resp.into_inner()))
}

pub async fn send_password_reset(
    State(state): State<Arc<AppState>>,
    Path(user_id): Path<String>,
    headers: HeaderMap,
) -> JsonResult {
    let mut c = identity_client(&state).await?;
    let resp = c
        .send_password_reset_admin(with_auth(bearer(&headers)?, pb::AdminUserRef { user_id })?)
        .await
        .map_err(map_status)?;
    Ok(message(resp.into_inner()))
}

#[derive(Deserialize)]
pub struct EmailBody {
    email: String,
}

pub async fn change_email(
    State(state): State<Arc<AppState>>,
    Path(user_id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<EmailBody>,
) -> JsonResult {
    let mut c = identity_client(&state).await?;
    let resp = c
        .change_user_email_admin(with_auth(
            bearer(&headers)?,
            pb::ChangeUserEmailAdminRequest {
                user_id,
                email: body.email,
            },
        )?)
        .await
        .map_err(map_status)?
        .into_inner();
    Ok(Json(
        serde_json::json!({ "user": user_json(resp.user.as_ref()) }),
    ))
}

pub async fn unlink_google(
    State(state): State<Arc<AppState>>,
    Path(user_id): Path<String>,
    headers: HeaderMap,
) -> JsonResult {
    let mut c = identity_client(&state).await?;
    let resp = c
        .unlink_google_admin(with_auth(bearer(&headers)?, pb::AdminUserRef { user_id })?)
        .await
        .map_err(map_status)?
        .into_inner();
    Ok(Json(
        serde_json::json!({ "user": user_json(resp.user.as_ref()) }),
    ))
}

// ---------------------------------------------------------------------------
// Organizations
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct TransferBody {
    new_owner_user_id: String,
}

pub async fn transfer_owner(
    State(state): State<Arc<AppState>>,
    Path(org_id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<TransferBody>,
) -> JsonResult {
    let mut c = identity_client(&state).await?;
    let resp = c
        .transfer_organization_owner_admin(with_auth(
            bearer(&headers)?,
            pb::TransferOrganizationOwnerAdminRequest {
                org_id,
                new_owner_user_id: body.new_owner_user_id,
            },
        )?)
        .await
        .map_err(map_status)?;
    Ok(message(resp.into_inner()))
}

#[derive(Deserialize)]
pub struct AddMemberBody {
    user_id: String,
    role: String,
}

pub async fn add_member(
    State(state): State<Arc<AppState>>,
    Path(org_id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<AddMemberBody>,
) -> JsonResult {
    let mut c = identity_client(&state).await?;
    let resp = c
        .add_org_member_admin(with_auth(
            bearer(&headers)?,
            pb::OrgMemberAdminRequest {
                org_id,
                user_id: body.user_id,
                role: parse_role(&body.role),
            },
        )?)
        .await
        .map_err(map_status)?;
    Ok(message(resp.into_inner()))
}

#[derive(Deserialize)]
pub struct RoleBody {
    role: String,
}

pub async fn change_member_role(
    State(state): State<Arc<AppState>>,
    Path((org_id, user_id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<RoleBody>,
) -> JsonResult {
    let mut c = identity_client(&state).await?;
    let resp = c
        .change_org_member_role_admin(with_auth(
            bearer(&headers)?,
            pb::OrgMemberAdminRequest {
                org_id,
                user_id,
                role: parse_role(&body.role),
            },
        )?)
        .await
        .map_err(map_status)?;
    Ok(message(resp.into_inner()))
}

pub async fn remove_member(
    State(state): State<Arc<AppState>>,
    Path((org_id, user_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> JsonResult {
    let mut c = identity_client(&state).await?;
    let resp = c
        .remove_org_member_admin(with_auth(
            bearer(&headers)?,
            pb::OrgMemberAdminRequest {
                org_id,
                user_id,
                role: 0,
            },
        )?)
        .await
        .map_err(map_status)?;
    Ok(message(resp.into_inner()))
}

pub async fn revoke_invitation(
    State(state): State<Arc<AppState>>,
    Path((org_id, invitation_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> JsonResult {
    let mut c = identity_client(&state).await?;
    let resp = c
        .revoke_invitation_admin(with_auth(
            bearer(&headers)?,
            pb::RevokeInvitationAdminRequest {
                org_id,
                invitation_id,
            },
        )?)
        .await
        .map_err(map_status)?;
    Ok(message(resp.into_inner()))
}

/// What deleting an organization would remove: members and invitations
/// (identity) plus budgets and their members (budget service).
pub async fn organization_impact(
    State(state): State<Arc<AppState>>,
    Path(org_id): Path<String>,
    headers: HeaderMap,
) -> JsonResult {
    let auth = bearer(&headers)?;
    let mut c = identity_client(&state).await?;
    let impact = c
        .get_organization_impact_admin(with_auth(
            auth,
            pb::GetOrganizationAdminRequest {
                org_id: org_id.clone(),
            },
        )?)
        .await
        .map_err(map_status)?
        .into_inner();
    let mut b = crate::budget::client(&state)
        .await
        .map_err(|e| super::error(e.0, "UNAVAILABLE", &e.1 .0.message))?;
    let req = crate::budget::with_user(
        &state,
        &headers,
        crate::pb::service::budget::DeleteOrgBudgetsAdminRequest { org_id },
    )
    .map_err(|e| super::error(e.0, "UNAUTHENTICATED", &e.1 .0.message))?;
    let budgets = b
        .count_org_budgets_admin(req)
        .await
        .map_err(map_status)?
        .into_inner();
    Ok(Json(serde_json::json!({
        "active_members": impact.active_members,
        "pending_invitations": impact.pending_invitations,
        "budgets": budgets.budgets,
        "budget_members": budgets.members,
    })))
}

// ---------------------------------------------------------------------------
// Global search
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct SearchParams {
    q: Option<String>,
}

const PER_KIND: i32 = 5;
const SEARCH_TIMEOUT: Duration = Duration::from_millis(800);

fn looks_like_id(q: &str) -> bool {
    q.len() == 36 && q.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

/// One search box for the console: users (name, email, id), organizations
/// (name, id) and budgets (name, id). Each source has its own time budget, so
/// a slow service only drops its own section.
pub async fn search(
    State(state): State<Arc<AppState>>,
    Query(p): Query<SearchParams>,
    headers: HeaderMap,
) -> JsonResult {
    // The budget lookups below have no permission check of their own.
    super::require_super_admin(&state, &headers)?;
    let auth = bearer(&headers)?.to_string();
    let q = p.q.unwrap_or_default().trim().to_string();
    if q.chars().count() < 2 {
        return Ok(Json(
            serde_json::json!({ "users": [], "organizations": [], "budgets": [] }),
        ));
    }
    let is_id = looks_like_id(&q);

    let users = async {
        let mut c = identity_client(&state).await.ok()?;
        let mut out = Vec::new();
        if is_id {
            if let Ok(r) = c
                .get_user(with_auth(&auth, pb::GetUserRequest { user_id: q.clone() }).ok()?)
                .await
            {
                if let Some(u) = r.into_inner().user {
                    out.push(u);
                }
            }
        } else {
            let r = c
                .list_users(
                    with_auth(
                        &auth,
                        pb::ListUsersRequest {
                            params: Some(pb::ListParams {
                                query: Some(q.clone()),
                                page: Some(1),
                                page_size: Some(PER_KIND),
                                ..Default::default()
                            }),
                            user_type: None,
                        },
                    )
                    .ok()?,
                )
                .await
                .ok()?;
            out = r.into_inner().users;
        }
        Some(
            out.into_iter()
                .map(|u| {
                    let base = u.base.unwrap_or_default();
                    serde_json::json!({
                        "id": base.id,
                        "title": u.display_name,
                        "subtitle": u.email,
                        "status": base.status,
                        "user_type": u.user_type,
                    })
                })
                .collect::<Vec<_>>(),
        )
    };

    let orgs = async {
        let mut c = identity_client(&state).await.ok()?;
        let list: Vec<crate::pb::shared::organization::Organization> = if is_id {
            c.get_organization_admin(
                with_auth(&auth, pb::GetOrganizationAdminRequest { org_id: q.clone() }).ok()?,
            )
            .await
            .ok()
            .and_then(|r| r.into_inner().organization)
            .into_iter()
            .collect()
        } else {
            c.list_organizations_admin(
                with_auth(
                    &auth,
                    pb::ListOrganizationsAdminRequest {
                        params: Some(pb::ListParams {
                            query: Some(q.clone()),
                            page: Some(1),
                            page_size: Some(PER_KIND),
                            ..Default::default()
                        }),
                    },
                )
                .ok()?,
            )
            .await
            .ok()?
            .into_inner()
            .organizations
        };
        Some(
            list.into_iter()
                .map(|o| {
                    let base = o.base.unwrap_or_default();
                    serde_json::json!({
                        "id": base.id,
                        "title": o.name,
                        "subtitle": "",
                        "status": base.status,
                    })
                })
                .collect::<Vec<_>>(),
        )
    };

    let budgets = async {
        let mut b = crate::budget::client(&state).await.ok()?;
        let list = if is_id {
            let req = crate::budget::with_user(
                &state,
                &headers,
                crate::pb::service::budget::GetBudgetAdminRequest {
                    budget_id: q.clone(),
                },
            )
            .ok()?;
            b.get_budget_admin(req)
                .await
                .ok()
                .and_then(|r| r.into_inner().budget)
                .into_iter()
                .collect::<Vec<_>>()
        } else {
            let req = crate::budget::with_user(
                &state,
                &headers,
                crate::pb::service::budget::ListBudgetsAdminRequest {
                    org_id: String::new(),
                    budget_type: String::new(),
                    name_search: q.clone(),
                    page: 1,
                    page_size: PER_KIND,
                },
            )
            .ok()?;
            b.list_budgets_admin(req).await.ok()?.into_inner().budgets
        };
        Some(
            list.into_iter()
                .map(|x| {
                    let base = x.base.unwrap_or_default();
                    serde_json::json!({
                        "id": base.id,
                        "title": x.name,
                        "subtitle": x.org_id,
                        "budget_type": x.budget_type,
                    })
                })
                .collect::<Vec<_>>(),
        )
    };

    let (users, orgs, budgets) = tokio::join!(
        tokio::time::timeout(SEARCH_TIMEOUT, users),
        tokio::time::timeout(SEARCH_TIMEOUT, orgs),
        tokio::time::timeout(SEARCH_TIMEOUT, budgets),
    );
    let flat = |r: Result<Option<Vec<serde_json::Value>>, _>| r.ok().flatten().unwrap_or_default();
    Ok(Json(serde_json::json!({
        "users": flat(users),
        "organizations": flat(orgs),
        "budgets": flat(budgets),
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn role_names_map_to_proto() {
        assert_eq!(parse_role("admin"), OrgRole::OrAdmin as i32);
        assert_eq!(parse_role("member"), OrgRole::OrMember as i32);
        assert_eq!(parse_role("bogus"), OrgRole::OrNone as i32);
    }

    #[test]
    fn id_detection() {
        assert!(looks_like_id("0b9c1f9e-2c55-4a8e-9d0e-6d7c2a3b4c5d"));
        assert!(!looks_like_id("alice@example.com"));
    }
}
