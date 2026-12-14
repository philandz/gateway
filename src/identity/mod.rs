use std::sync::Arc;

use axum::{
    body::Body,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::Response,
    routing::{delete, get, patch, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use tonic::{metadata::MetadataValue, transport::Channel, Request as GrpcRequest, Status};

use crate::pb::service::identity as pb;
use crate::pb::service::identity::identity_service_client::IdentityServiceClient;
use crate::pb::shared::organization::MemberStatus;
use crate::pb::shared::organization::OrgRole;
use crate::AppState;
use philand_error::ErrorEnvelope as ErrorResponse;

type ApiResult<T> = Result<T, (StatusCode, Json<ErrorResponse>)>;

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/health", get(health))
        .route("/test-get", get(test_get_handler))
        .route("/register", post(register))
        .route("/login", post(login))
        .route("/logout", post(logout))
        .route("/refresh", post(refresh))
        .route("/update", post(change_password))
        .route("/forgot", post(forgot_password))
        .route("/reset", post(reset_password))
        .route("/profile", get(profile))
        .route("/profile", patch(update_profile))
        .route(
            "/organizations",
            get(list_organizations).post(admin_create_organization),
        )
        .route("/organizations/{org_id}/members", get(list_org_members))
        .route(
            "/organizations/{org_id}/invitations",
            get(list_org_invitations_proxy).post(invite_member),
        )
        .route("/invitations/{token}/accept", post(accept_invitation))
        .route("/me/invitations", get(list_my_invitations_proxy))
        .route(
            "/me/invitations/{invitation_id}/{action}",
            post(answer_my_invitation_proxy),
        )
        .route(
            "/organizations/{org_id}/members/{user_id}/role",
            patch(change_org_member_role),
        )
        .route(
            "/organizations/{org_id}/members/{user_id}",
            delete(remove_org_member),
        )
        // Workspace modules & preferences (plan 2026-12-01 M1). gRPC only: in ProxyHttp
        // mode these return 404 because identity has no REST route for them.
        .route("/organizations/{org_id}/modules", get(list_org_modules))
        .route(
            "/organizations/{org_id}/modules/{module_key}",
            patch(set_org_module),
        )
        .route(
            "/me/preferences",
            get(get_user_preferences).put(update_user_preferences),
        )
        // Admin — user CRUD (super_admin only, 403 otherwise)
        .route("/users", get(admin_list_users).post(admin_create_user))
        .route(
            "/users/{user_id}",
            get(admin_get_user)
                .patch(admin_update_user)
                .delete(admin_delete_user),
        )
        // Admin — org CRUD (super_admin only, 403 otherwise)
        .route("/organizations/all", get(admin_list_organizations))
        .route(
            "/organizations/{org_id}/detail",
            get(admin_get_organization),
        )
        .route(
            "/organizations/{org_id}",
            patch(admin_update_organization).delete(admin_delete_organization),
        )
        // Google SSO
        .route("/login/google", post(login_google))
        // Logged-in password change (mandatory email OTP step)
        .route("/password/request-otp", post(request_password_change_otp))
        .route("/password/confirm-otp", post(confirm_password_change_otp))
        // Super-admin platform settings (mail provider)
        .route(
            "/settings/resend",
            get(get_resend_config).patch(update_resend_config),
        )
        .route("/settings/resend/test", post(test_resend_config))
        // Super-admin platform settings (system environment)
        .route(
            "/settings/system",
            get(get_system_config).patch(update_system_config),
        )
}

async fn test_get_handler() -> ApiResult<Json<serde_json::Value>> {
    Ok(Json(serde_json::json!({"test": "ok"})))
}

async fn health(State(state): State<Arc<AppState>>) -> ApiResult<&'static str> {
    let url = format!("{}/health", state.identity_url);
    let resp = state
        .client
        .get(url)
        .send()
        .await
        .map_err(|e| map_status(Status::unavailable(e.to_string())))?;

    if resp.status().is_success() {
        Ok("OK")
    } else {
        Err(map_status(Status::unavailable(
            "Identity health endpoint returned non-success",
        )))
    }
}

fn map_status(status: Status) -> (StatusCode, Json<ErrorResponse>) {
    let (http, envelope) = philand_error::http_error_from_tonic_status(&status);
    (http, Json(envelope))
}

async fn client(state: &AppState) -> ApiResult<IdentityServiceClient<Channel>> {
    IdentityServiceClient::connect(state.identity_grpc_url.clone())
        .await
        .map_err(|e| map_status(Status::internal(e.to_string())))
}

fn with_auth<T>(headers: &HeaderMap, req: T) -> ApiResult<GrpcRequest<T>> {
    let auth = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| map_status(Status::unauthenticated("Missing Authorization header")))?;

    let mut grpc_req = GrpcRequest::new(req);
    let value = MetadataValue::try_from(auth)
        .map_err(|_| map_status(Status::unauthenticated("Invalid Authorization header")))?;
    grpc_req.metadata_mut().insert("authorization", value);
    Ok(grpc_req)
}

#[derive(Deserialize)]
struct RegisterRequest {
    email: String,
    password: String,
    display_name: String,
}

#[derive(Deserialize)]
struct LoginRequest {
    email: String,
    password: String,
}

#[derive(Deserialize)]
struct ChangePasswordRequest {
    current_password: String,
    new_password: String,
}

#[derive(Deserialize)]
struct ForgotPasswordRequest {
    email: String,
}

#[derive(Deserialize)]
struct ResetPasswordRequest {
    token: String,
    new_password: String,
}

#[derive(Deserialize)]
struct UpdateProfileRequest {
    display_name: Option<String>,
    avatar: Option<String>,
    bio: Option<String>,
    timezone: Option<String>,
    locale: Option<String>,
}

#[derive(Deserialize)]
struct InviteMemberRequest {
    invitee_email: String,
    org_role: String,
}

#[derive(Deserialize)]
struct ChangeOrgMemberRoleRequest {
    org_role: String,
}

#[derive(Deserialize)]
struct AdminUpdateUserRequest {
    display_name: Option<String>,
    user_type: Option<String>,
    status: Option<String>,
}

#[derive(Deserialize)]
struct AdminUpdateOrganizationRequest {
    name: Option<String>,
    status: Option<String>,
}

#[derive(Deserialize, Default)]
struct AdminListQueryParams {
    q: Option<String>,
    status: Option<String>,
    user_type: Option<String>,
    sort_by: Option<String>,
    sort_dir: Option<String>,
    page: Option<i32>,
    page_size: Option<i32>,
}

impl AdminListQueryParams {
    fn to_proto(&self) -> pb::ListParams {
        pb::ListParams {
            query: self.q.clone(),
            status: self.status.clone(),
            sort_by: self.sort_by.clone(),
            sort_dir: self.sort_dir.clone(),
            page: self.page,
            page_size: self.page_size,
        }
    }
}

#[derive(Deserialize)]
struct AdminCreateUserRequest {
    email: String,
    password: String,
    display_name: String,
    user_type: Option<String>,
}

#[derive(Deserialize)]
struct AdminCreateOrganizationRequest {
    name: String,
    owner_user_id: String,
}

#[derive(Deserialize)]
struct LoginWithGoogleRequest {
    id_token: String,
}

#[derive(Serialize)]
struct OrgMemberResponse {
    user_id: String,
    email: String,
    display_name: String,
    avatar: Option<String>,
    role: String,
    status: String,
    joined_at: i64,
}

fn role_to_string(role: i32) -> String {
    match OrgRole::try_from(role).unwrap_or(OrgRole::OrNone) {
        OrgRole::OrOwner => "owner",
        OrgRole::OrAdmin => "admin",
        OrgRole::OrMember => "member",
        OrgRole::OrNone => "none",
    }
    .to_string()
}

fn member_status_to_string(status: i32) -> String {
    match MemberStatus::try_from(status).unwrap_or(MemberStatus::MsNone) {
        MemberStatus::MsActive => "active",
        MemberStatus::MsInvited => "invited",
        MemberStatus::MsNone => "none",
    }
    .to_string()
}

fn map_base(base: Option<&crate::pb::common::base::Base>) -> serde_json::Value {
    base.map_or(serde_json::Value::Null, |b| {
        serde_json::json!({
            "id": b.id,
            "created_at": b.created_at,
            "updated_at": b.updated_at,
            "deleted_at": b.deleted_at,
            "created_by": b.created_by,
            "updated_by": b.updated_by,
            "owner_id": b.owner_id,
            "status": b.status,
        })
    })
}

fn map_user(user: Option<&crate::pb::shared::user::User>) -> serde_json::Value {
    user.map_or(serde_json::Value::Null, |u| {
        serde_json::json!({
            "base": map_base(u.base.as_ref()),
            "email": u.email,
            "display_name": u.display_name,
            "avatar": u.avatar,
            "bio": u.bio,
            "timezone": u.timezone,
            "locale": u.locale,
            "user_type": u.user_type,
            "last_login_at": u.last_login_at,
            "last_seen_at": u.last_seen_at,
            "login_count": u.login_count,
            "failed_login_count": u.failed_login_count,
            "has_password": u.has_password,
        })
    })
}

fn map_org_summary(org: &pb::OrganizationSummary) -> serde_json::Value {
    serde_json::json!({
        "base": map_base(org.base.as_ref()),
        "name": org.name,
        "role": org.role,
    })
}

fn map_organization(org: &crate::pb::shared::organization::Organization) -> serde_json::Value {
    serde_json::json!({
        "base": map_base(org.base.as_ref()),
        "name": org.name,
    })
}

fn map_invitation(invitation: Option<&pb::OrganizationInvitation>) -> serde_json::Value {
    invitation.map_or(serde_json::Value::Null, |i| {
        serde_json::json!({
            "base": map_base(i.base.as_ref()),
            "org_id": i.org_id,
            "inviter_id": i.inviter_id,
            "invitee_email": i.invitee_email,
            "org_role": i.org_role,
            "status": i.status,
            "expires_at": i.expires_at,
        })
    })
}

fn parse_role(role: &str) -> ApiResult<i32> {
    let parsed = match role.trim().to_lowercase().as_str() {
        "owner" => OrgRole::OrOwner,
        "admin" => OrgRole::OrAdmin,
        "member" => OrgRole::OrMember,
        _ => {
            return Err(map_status(Status::invalid_argument(
                "org_role must be one of: owner, admin, member",
            )));
        }
    };
    Ok(parsed as i32)
}

fn parse_user_type(user_type: &str) -> ApiResult<i32> {
    let parsed = match user_type.trim().to_lowercase().as_str() {
        "normal" => crate::pb::shared::user::UserType::UtNormal,
        "super_admin" => crate::pb::shared::user::UserType::UtSuperAdmin,
        _ => {
            return Err(map_status(Status::invalid_argument(
                "user_type must be one of: normal, super_admin",
            )));
        }
    };
    Ok(parsed as i32)
}

fn parse_base_status(status: &str) -> ApiResult<i32> {
    let parsed = match status.trim().to_lowercase().as_str() {
        "active" => crate::pb::common::base::BaseStatus::BsActive,
        "disabled" => crate::pb::common::base::BaseStatus::BsDisabled,
        _ => {
            return Err(map_status(Status::invalid_argument(
                "status must be one of: active, disabled",
            )));
        }
    };
    Ok(parsed as i32)
}

async fn register(
    State(state): State<Arc<AppState>>,
    Json(body): Json<RegisterRequest>,
) -> ApiResult<(StatusCode, Json<serde_json::Value>)> {
    let mut c = client(&state).await?;
    let resp = c
        .register(GrpcRequest::new(pb::RegisterRequest {
            email: body.email,
            password: body.password,
            display_name: body.display_name,
        }))
        .await
        .map_err(map_status)?
        .into_inner();
    Ok((
        StatusCode::CREATED,
        Json(serde_json::json!({ "user": map_user(resp.user.as_ref()) })),
    ))
}

async fn login(
    State(state): State<Arc<AppState>>,
    Json(body): Json<LoginRequest>,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    let resp = c
        .login(GrpcRequest::new(pb::LoginRequest {
            email: body.email,
            password: body.password,
        }))
        .await
        .map_err(map_status)?
        .into_inner();
    let organizations: Vec<serde_json::Value> = resp
        .organizations
        .into_iter()
        .map(|o| map_org_summary(&o))
        .collect();
    Ok(Json(serde_json::json!({
        "access_token": resp.access_token,
        "user_type": resp.user_type,
        "organizations": organizations,
    })))
}

async fn login_google(
    State(state): State<Arc<AppState>>,
    Json(body): Json<LoginWithGoogleRequest>,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    let resp = c
        .login_with_google(GrpcRequest::new(pb::LoginWithGoogleRequest {
            id_token: body.id_token,
        }))
        .await
        .map_err(map_status)?
        .into_inner();
    let organizations: Vec<serde_json::Value> = resp
        .organizations
        .into_iter()
        .map(|o| map_org_summary(&o))
        .collect();
    Ok(Json(serde_json::json!({
        "access_token": resp.access_token,
        "user_type": resp.user_type,
        "organizations": organizations,
    })))
}

async fn logout(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    c.logout(with_auth(&headers, pb::LogoutRequest {})?)
        .await
        .map_err(map_status)?;
    Ok(Json(
        serde_json::json!({"message":"Logged out successfully"}),
    ))
}

async fn refresh(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    let resp = c
        .refresh_token(with_auth(&headers, pb::RefreshTokenRequest {})?)
        .await
        .map_err(map_status)?
        .into_inner();
    Ok(Json(serde_json::json!({"access_token": resp.access_token})))
}

async fn change_password(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<ChangePasswordRequest>,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    c.change_password(with_auth(
        &headers,
        pb::ChangePasswordRequest {
            current_password: body.current_password,
            new_password: body.new_password,
        },
    )?)
    .await
    .map_err(map_status)?;
    Ok(Json(
        serde_json::json!({"message":"Password changed successfully"}),
    ))
}

async fn forgot_password(
    State(state): State<Arc<AppState>>,
    Json(body): Json<ForgotPasswordRequest>,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    let resp = c
        .forgot_password(GrpcRequest::new(pb::ForgotPasswordRequest {
            email: body.email,
        }))
        .await
        .map_err(map_status)?
        .into_inner();
    Ok(Json(serde_json::json!({"message": resp.message})))
}

async fn reset_password(
    State(state): State<Arc<AppState>>,
    Json(body): Json<ResetPasswordRequest>,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    c.reset_password(GrpcRequest::new(pb::ResetPasswordRequest {
        token: body.token,
        new_password: body.new_password,
    }))
    .await
    .map_err(map_status)?;
    Ok(Json(
        serde_json::json!({"message":"Password has been reset successfully"}),
    ))
}

// -- Logged-in password change (mandatory email OTP) ----------------------

#[derive(Deserialize)]
struct RequestPasswordChangeOtpRequestRest {
    current_password: String,
    new_password: String,
}

async fn request_password_change_otp(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<RequestPasswordChangeOtpRequestRest>,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    let resp = c
        .request_password_change_otp(with_auth(
            &headers,
            pb::RequestPasswordChangeOtpRequest {
                current_password: body.current_password,
                new_password: body.new_password,
            },
        )?)
        .await
        .map_err(map_status)?
        .into_inner();
    Ok(Json(serde_json::json!({
        "message": resp.message,
        "ttl_seconds": resp.ttl_seconds,
    })))
}

#[derive(Deserialize)]
struct ConfirmPasswordChangeOtpRequestRest {
    otp: String,
    new_password: String,
}

async fn confirm_password_change_otp(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<ConfirmPasswordChangeOtpRequestRest>,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    c.confirm_password_change_otp(with_auth(
        &headers,
        pb::ConfirmPasswordChangeOtpRequest {
            otp: body.otp,
            new_password: body.new_password,
        },
    )?)
    .await
    .map_err(map_status)?;
    Ok(Json(
        serde_json::json!({"message":"Password updated. Please sign in again."}),
    ))
}

// -- Super-admin platform settings ---------------------------------------

#[derive(Deserialize)]
struct UpdateResendConfigRequestRest {
    api_key: String,
    from_address: String,
    reply_to: Option<String>,
}

async fn get_resend_config(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    let resp = c
        .get_resend_config(with_auth(&headers, pb::GetResendConfigRequest {})?)
        .await
        .map_err(map_status)?
        .into_inner();
    Ok(Json(serde_json::json!({
        "configured": resp.configured,
        "source": resp.source,
        "masked_key": resp.masked_key,
        "from_address": resp.from_address,
        "reply_to": resp.reply_to,
    })))
}

async fn update_resend_config(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<UpdateResendConfigRequestRest>,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    let resp = c
        .update_resend_config(with_auth(
            &headers,
            pb::UpdateResendConfigRequest {
                api_key: body.api_key,
                from_address: body.from_address,
                reply_to: body.reply_to.unwrap_or_default(),
            },
        )?)
        .await
        .map_err(map_status)?
        .into_inner();
    let current = resp.current.unwrap_or_default();
    Ok(Json(serde_json::json!({
        "current": {
            "configured": current.configured,
            "source": current.source,
            "masked_key": current.masked_key,
            "from_address": current.from_address,
            "reply_to": current.reply_to,
        }
    })))
}

#[derive(Deserialize)]
struct TestResendConfigRequestRest {
    recipient_email: String,
}

async fn test_resend_config(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<TestResendConfigRequestRest>,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    let resp = c
        .test_resend_config(with_auth(
            &headers,
            pb::TestResendConfigRequest {
                recipient_email: body.recipient_email,
            },
        )?)
        .await
        .map_err(map_status)?
        .into_inner();
    Ok(Json(serde_json::json!({ "message_id": resp.message_id })))
}

#[derive(Deserialize)]
struct UpdateSystemConfigRequestRest {
    app_public_base_url: String,
    support_email: String,
    default_locale: String,
    mail_from_address: String,
}

async fn get_system_config(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    let resp = c
        .get_system_config(with_auth(&headers, pb::GetSystemConfigRequest {})?)
        .await
        .map_err(map_status)?
        .into_inner();
    Ok(Json(serde_json::json!({
        "app_public_base_url": resp.app_public_base_url,
        "support_email": resp.support_email,
        "default_locale": resp.default_locale,
        "mail_from_address": resp.mail_from_address,
        "source_app_public_base_url": resp.source_app_public_base_url,
        "source_support_email": resp.source_support_email,
        "source_default_locale": resp.source_default_locale,
        "source_mail_from_address": resp.source_mail_from_address,
    })))
}

async fn update_system_config(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<UpdateSystemConfigRequestRest>,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    let resp = c
        .update_system_config(with_auth(
            &headers,
            pb::UpdateSystemConfigRequest {
                app_public_base_url: body.app_public_base_url,
                support_email: body.support_email,
                default_locale: body.default_locale,
                mail_from_address: body.mail_from_address,
            },
        )?)
        .await
        .map_err(map_status)?
        .into_inner();
    let c = resp.current.unwrap_or_default();
    Ok(Json(serde_json::json!({
        "current": {
            "app_public_base_url": c.app_public_base_url,
            "support_email": c.support_email,
            "default_locale": c.default_locale,
            "mail_from_address": c.mail_from_address,
            "source_app_public_base_url": c.source_app_public_base_url,
            "source_support_email": c.source_support_email,
            "source_default_locale": c.source_default_locale,
            "source_mail_from_address": c.source_mail_from_address,
        }
    })))
}

async fn profile(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    let resp = c
        .get_profile(with_auth(&headers, pb::GetProfileRequest {})?)
        .await
        .map_err(map_status)?
        .into_inner();
    Ok(Json(
        serde_json::json!({ "user": map_user(resp.user.as_ref()) }),
    ))
}

async fn update_profile(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<UpdateProfileRequest>,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    let resp = c
        .update_profile(with_auth(
            &headers,
            pb::UpdateProfileRequest {
                display_name: body.display_name,
                avatar: body.avatar,
                bio: body.bio,
                timezone: body.timezone,
                locale: body.locale,
            },
        )?)
        .await
        .map_err(map_status)?
        .into_inner();

    Ok(Json(
        serde_json::json!({ "user": map_user(resp.user.as_ref()) }),
    ))
}

async fn list_organizations(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    let resp = c
        .list_organizations(with_auth(&headers, pb::ListOrganizationsRequest {})?)
        .await
        .map_err(map_status)?
        .into_inner();
    let organizations: Vec<serde_json::Value> =
        resp.organizations.iter().map(map_org_summary).collect();
    Ok(Json(serde_json::json!({"organizations": organizations})))
}

async fn list_org_members(
    State(state): State<Arc<AppState>>,
    Path(org_id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    let resp = c
        .list_org_members(with_auth(&headers, pb::ListOrgMembersRequest { org_id })?)
        .await
        .map_err(map_status)?
        .into_inner();

    let members: Vec<OrgMemberResponse> = resp
        .members
        .into_iter()
        .map(|m| OrgMemberResponse {
            user_id: m.user_id,
            email: m.email,
            display_name: m.display_name,
            avatar: if m.avatar.is_empty() {
                None
            } else {
                Some(m.avatar)
            },
            role: role_to_string(m.role),
            status: member_status_to_string(m.status),
            joined_at: m.joined_at,
        })
        .collect();

    Ok(Json(serde_json::json!({"members": members})))
}

async fn invite_member(
    State(state): State<Arc<AppState>>,
    Path(org_id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<InviteMemberRequest>,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    let resp = c
        .invite_member(with_auth(
            &headers,
            pb::InviteMemberRequest {
                org_id,
                invitee_email: body.invitee_email,
                org_role: parse_role(&body.org_role)?,
            },
        )?)
        .await
        .map_err(map_status)?
        .into_inner();
    Ok(Json(serde_json::json!({
        "invitation": map_invitation(resp.invitation.as_ref()),
        "invite_token": resp.invite_token,
    })))
}

async fn list_org_invitations_proxy(
    State(state): State<Arc<AppState>>,
    Path(org_id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let uri = format!(
        "{}/organizations/{}/invitations",
        state.identity_url, org_id
    );
    proxy_request(&state, &headers, &uri).await
}

async fn list_my_invitations_proxy(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let uri = format!("{}/me/invitations", state.identity_url);
    proxy_request(&state, &headers, &uri).await
}

/// `action` is `accept` or `decline`; anything else is a 404 like any unknown route.
async fn answer_my_invitation_proxy(
    State(state): State<Arc<AppState>>,
    Path((invitation_id, action)): Path<(String, String)>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    if action != "accept" && action != "decline" {
        return Err((
            StatusCode::NOT_FOUND,
            Json(ErrorResponse {
                code: "not_found".to_string(),
                message: "Not found".to_string(),
                details: vec![],
            }),
        ));
    }
    let uri = format!(
        "{}/me/invitations/{}/{}",
        state.identity_url,
        urlencoding_path(&invitation_id),
        action
    );
    proxy_request_with(&state, &headers, &uri, axum::http::Method::POST).await
}

/// Keeps a path segment from smuggling extra segments or a query into the upstream URL.
fn urlencoding_path(segment: &str) -> String {
    segment
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect()
}

async fn accept_invitation(
    State(state): State<Arc<AppState>>,
    Path(token): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    let resp = c
        .accept_invitation(GrpcRequest::new(pb::AcceptInvitationRequest { token }))
        .await
        .map_err(map_status)?
        .into_inner();
    Ok(Json(
        serde_json::json!({"org_id": resp.org_id, "role": resp.role}),
    ))
}

async fn change_org_member_role(
    State(state): State<Arc<AppState>>,
    Path((org_id, user_id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<ChangeOrgMemberRoleRequest>,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    c.change_org_member_role(with_auth(
        &headers,
        pb::ChangeOrgMemberRoleRequest {
            org_id,
            user_id,
            org_role: parse_role(&body.org_role)?,
        },
    )?)
    .await
    .map_err(map_status)?;
    Ok(Json(
        serde_json::json!({"message":"Role updated successfully"}),
    ))
}

async fn remove_org_member(
    State(state): State<Arc<AppState>>,
    Path((org_id, user_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    c.remove_org_member(with_auth(
        &headers,
        pb::RemoveOrgMemberRequest { org_id, user_id },
    )?)
    .await
    .map_err(map_status)?;
    Ok(Json(
        serde_json::json!({"message":"Member removed successfully"}),
    ))
}

async fn admin_list_users(
    State(state): State<Arc<AppState>>,
    Query(params): Query<AdminListQueryParams>,
    headers: HeaderMap,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    let proto_params = params.to_proto();
    let resp = c
        .list_users(with_auth(
            &headers,
            pb::ListUsersRequest {
                params: Some(proto_params),
                user_type: params.user_type,
            },
        )?)
        .await
        .map_err(map_status)?
        .into_inner();

    let users: Vec<serde_json::Value> = resp.users.iter().map(|u| map_user(Some(u))).collect();
    let meta = resp.meta.as_ref().map_or(
        serde_json::json!({"page":1,"page_size":20,"total_pages":1,"total_rows":0}),
        |m| serde_json::json!({"page":m.page,"page_size":m.page_size,"total_pages":m.total_pages,"total_rows":m.total_rows}),
    );
    Ok(Json(serde_json::json!({"users": users, "meta": meta})))
}

async fn admin_create_user(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<AdminCreateUserRequest>,
) -> ApiResult<(StatusCode, Json<serde_json::Value>)> {
    let mut c = client(&state).await?;
    let user_type = body.user_type.as_deref().map(parse_user_type).transpose()?;
    let resp = c
        .create_user(with_auth(
            &headers,
            pb::CreateUserRequest {
                email: body.email,
                password: body.password,
                display_name: body.display_name,
                user_type,
            },
        )?)
        .await
        .map_err(map_status)?
        .into_inner();
    Ok((
        StatusCode::CREATED,
        Json(serde_json::json!({"user": map_user(resp.user.as_ref())})),
    ))
}

async fn admin_get_user(
    State(state): State<Arc<AppState>>,
    Path(user_id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    let resp = c
        .get_user(with_auth(&headers, pb::GetUserRequest { user_id })?)
        .await
        .map_err(map_status)?
        .into_inner();

    Ok(Json(
        serde_json::json!({"user": map_user(resp.user.as_ref())}),
    ))
}

async fn admin_update_user(
    State(state): State<Arc<AppState>>,
    Path(user_id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<AdminUpdateUserRequest>,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;

    let user_type = body.user_type.as_deref().map(parse_user_type).transpose()?;
    let status = body.status.as_deref().map(parse_base_status).transpose()?;

    let resp = c
        .update_user(with_auth(
            &headers,
            pb::UpdateUserRequest {
                user_id,
                display_name: body.display_name,
                user_type,
                status,
            },
        )?)
        .await
        .map_err(map_status)?
        .into_inner();

    Ok(Json(
        serde_json::json!({"user": map_user(resp.user.as_ref())}),
    ))
}

async fn admin_delete_user(
    State(state): State<Arc<AppState>>,
    Path(user_id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    c.delete_user(with_auth(&headers, pb::DeleteUserRequest { user_id })?)
        .await
        .map_err(map_status)?;
    Ok(Json(
        serde_json::json!({"message": "User deleted successfully"}),
    ))
}

async fn admin_list_organizations(
    State(state): State<Arc<AppState>>,
    Query(params): Query<AdminListQueryParams>,
    headers: HeaderMap,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    let proto_params = params.to_proto();
    let resp = c
        .list_organizations_admin(with_auth(
            &headers,
            pb::ListOrganizationsAdminRequest {
                params: Some(proto_params),
            },
        )?)
        .await
        .map_err(map_status)?
        .into_inner();

    let organizations: Vec<serde_json::Value> = resp
        .organizations
        .into_iter()
        .map(|o| map_organization(&o))
        .collect();
    let meta = resp.meta.as_ref().map_or(
        serde_json::json!({"page":1,"page_size":20,"total_pages":1,"total_rows":0}),
        |m| serde_json::json!({"page":m.page,"page_size":m.page_size,"total_pages":m.total_pages,"total_rows":m.total_rows}),
    );
    Ok(Json(
        serde_json::json!({"organizations": organizations, "meta": meta}),
    ))
}

async fn admin_create_organization(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<AdminCreateOrganizationRequest>,
) -> ApiResult<(StatusCode, Json<serde_json::Value>)> {
    let mut c = client(&state).await?;
    let resp = c
        .create_organization_admin(with_auth(
            &headers,
            pb::CreateOrganizationAdminRequest {
                name: body.name,
                owner_user_id: body.owner_user_id,
            },
        )?)
        .await
        .map_err(map_status)?
        .into_inner();
    Ok((
        StatusCode::CREATED,
        Json(serde_json::json!({
            "organization": resp.organization.as_ref().map_or(serde_json::Value::Null, map_organization)
        })),
    ))
}

async fn admin_get_organization(
    State(state): State<Arc<AppState>>,
    Path(org_id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    let resp = c
        .get_organization_admin(with_auth(
            &headers,
            pb::GetOrganizationAdminRequest { org_id },
        )?)
        .await
        .map_err(map_status)?
        .into_inner();

    Ok(Json(serde_json::json!({
        "organization": resp.organization.as_ref().map_or(serde_json::Value::Null, map_organization)
    })))
}

async fn admin_update_organization(
    State(state): State<Arc<AppState>>,
    Path(org_id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<AdminUpdateOrganizationRequest>,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;

    let status = body.status.as_deref().map(parse_base_status).transpose()?;

    let resp = c
        .update_organization_admin(with_auth(
            &headers,
            pb::UpdateOrganizationAdminRequest {
                org_id,
                name: body.name,
                status,
            },
        )?)
        .await
        .map_err(map_status)?
        .into_inner();

    Ok(Json(serde_json::json!({
        "organization": resp.organization.as_ref().map_or(serde_json::Value::Null, map_organization)
    })))
}

async fn admin_delete_organization(
    State(state): State<Arc<AppState>>,
    Path(org_id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<serde_json::Value>> {
    let org_id_for_cleanup = org_id.clone();
    let mut c = client(&state).await?;
    c.delete_organization_admin(with_auth(
        &headers,
        pb::DeleteOrganizationAdminRequest { org_id },
    )?)
    .await
    .map_err(map_status)?;
    // The organization is gone; now soft-delete its budgets (budget service owns
    // them). Idempotent, so a failure here can be retried from the admin console.
    let cleanup = async {
        let mut b = crate::budget::client(&state)
            .await
            .map_err(|e| e.1 .0.message.clone())?;
        let req = crate::budget::with_user(
            &state,
            &headers,
            crate::pb::service::budget::DeleteOrgBudgetsAdminRequest {
                org_id: org_id_for_cleanup.clone(),
            },
        )
        .map_err(|e| e.1 .0.message.clone())?;
        b.delete_org_budgets_admin(req)
            .await
            .map(|r| r.into_inner().deleted)
            .map_err(|s| s.message().to_string())
    }
    .await;
    match cleanup {
        Ok(deleted) => Ok(Json(serde_json::json!({
            "message": "Organization deleted successfully",
            "budgets_deleted": deleted,
        }))),
        Err(e) => {
            tracing::warn!(org_id = %org_id_for_cleanup, "budget cleanup after org delete failed: {e}; retrying in background");
            // Retry a few times in the background (the RPC is idempotent).
            let state = state.clone();
            let headers = headers.clone();
            let org_id = org_id_for_cleanup.clone();
            tokio::spawn(async move {
                for delay in [5u64, 30, 120] {
                    tokio::time::sleep(std::time::Duration::from_secs(delay)).await;
                    let attempt = async {
                        let mut b = crate::budget::client(&state).await.ok()?;
                        let req = crate::budget::with_user(
                            &state,
                            &headers,
                            crate::pb::service::budget::DeleteOrgBudgetsAdminRequest {
                                org_id: org_id.clone(),
                            },
                        )
                        .ok()?;
                        b.delete_org_budgets_admin(req)
                            .await
                            .ok()
                            .map(|r| r.into_inner().deleted)
                    }
                    .await;
                    if let Some(n) = attempt {
                        tracing::info!(org_id = %org_id, "budget cleanup retry removed {n} budgets");
                        return;
                    }
                }
                tracing::error!(org_id = %org_id, "budget cleanup after org delete gave up; run DeleteOrgBudgetsAdmin manually");
            });
            Ok(Json(serde_json::json!({
                "message": "Organization deleted; its budgets will be cleaned up shortly",
                "budget_cleanup_failed": true,
            })))
        }
    }
}

async fn proxy_request(
    state: &Arc<AppState>,
    headers: &HeaderMap,
    uri: &str,
) -> ApiResult<Response> {
    proxy_request_with(state, headers, uri, axum::http::Method::GET).await
}

async fn proxy_request_with(
    state: &Arc<AppState>,
    headers: &HeaderMap,
    uri: &str,
    method: axum::http::Method,
) -> ApiResult<Response> {
    let mut proxy_req = state.client.request(method, uri);

    for (name, value) in headers {
        if name != axum::http::header::HOST {
            proxy_req = proxy_req.header(name.clone(), value.clone());
        }
    }

    let res = proxy_req.send().await.map_err(|e| {
        tracing::error!("Proxy error: {}", e);
        (
            StatusCode::BAD_GATEWAY,
            Json(ErrorResponse {
                code: "bad_gateway".to_string(),
                message: e.to_string(),
                details: vec![],
            }),
        )
    })?;

    let mut response_builder = Response::builder().status(res.status());

    for (name, value) in res.headers() {
        response_builder = response_builder.header(name.clone(), value.clone());
    }

    let response_body = res.bytes().await.map_err(|_| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse {
                code: "internal".to_string(),
                message: "Failed to read response body".to_string(),
                details: vec![],
            }),
        )
    })?;
    let body = Body::from(response_body);

    response_builder.body(body).map_err(|_| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse {
                code: "internal".to_string(),
                message: "Failed to build response".to_string(),
                details: vec![],
            }),
        )
    })
}

// ---------------------------------------------------------------------------
// Workspace modules & user preferences (plan 2026-12-01 M1)
// ---------------------------------------------------------------------------

fn org_module_json(m: &pb::OrgModule) -> serde_json::Value {
    serde_json::json!({
        "module_key": m.module_key,
        "enabled": m.enabled,
        "updated_by": m.updated_by,
        "updated_at": m.updated_at,
    })
}

fn preferences_json(p: &pb::UserPreferences) -> serde_json::Value {
    serde_json::json!({
        "theme": p.theme,
        "color_mode": p.color_mode,
        "module_colors": p.module_colors,
        "font_scale": p.font_scale,
        "hidden_modules": p.hidden_modules,
        "updated_at": p.updated_at,
    })
}

async fn list_org_modules(
    State(state): State<Arc<AppState>>,
    Path(org_id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    let resp = c
        .list_org_modules(with_auth(&headers, pb::ListOrgModulesRequest { org_id })?)
        .await
        .map_err(map_status)?
        .into_inner();
    Ok(Json(serde_json::json!({
        "modules": resp.modules.iter().map(org_module_json).collect::<Vec<_>>(),
    })))
}

#[derive(Debug, Deserialize)]
struct SetOrgModuleBody {
    enabled: bool,
}

async fn set_org_module(
    State(state): State<Arc<AppState>>,
    Path((org_id, module_key)): Path<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<SetOrgModuleBody>,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    let resp = c
        .set_org_module(with_auth(
            &headers,
            pb::SetOrgModuleRequest {
                org_id,
                module_key,
                enabled: body.enabled,
            },
        )?)
        .await
        .map_err(map_status)?
        .into_inner();
    Ok(Json(org_module_json(&resp)))
}

async fn get_user_preferences(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    let resp = c
        .get_user_preferences(with_auth(&headers, pb::GetUserPreferencesRequest {})?)
        .await
        .map_err(map_status)?
        .into_inner();
    Ok(Json(preferences_json(&resp)))
}

#[derive(Debug, Deserialize)]
struct UserPreferencesBody {
    theme: String,
    color_mode: String,
    module_colors: bool,
    font_scale: String,
    #[serde(default)]
    hidden_modules: Vec<String>,
}

async fn update_user_preferences(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<UserPreferencesBody>,
) -> ApiResult<Json<serde_json::Value>> {
    let mut c = client(&state).await?;
    let resp = c
        .update_user_preferences(with_auth(
            &headers,
            pb::UserPreferences {
                theme: body.theme,
                color_mode: body.color_mode,
                module_colors: body.module_colors,
                font_scale: body.font_scale,
                hidden_modules: body.hidden_modules,
                updated_at: 0,
            },
        )?)
        .await
        .map_err(map_status)?
        .into_inner();
    Ok(Json(preferences_json(&resp)))
}
