//! Turn a super-admin mutation (method + path + body) into an audit action,
//! a target and the step-up requirement.
//!
//! Actions are `"<target_type>.<verb>"`, e.g. `user.update`,
//! `organization.member_delete`, `broadcast.publish`. The target is the
//! outermost object in the path so that a nested change (a member of an
//! organization) shows up in that organization's history.

use axum::http::Method;
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Classified {
    pub action: String,
    pub target_type: String,
    pub target_id: String,
    pub requires_step_up: bool,
}

/// Collection segment → singular target type.
fn singular(collection: &str) -> Option<&'static str> {
    Some(match collection {
        "users" => "user",
        "organizations" => "organization",
        "members" => "member",
        "invitations" => "invitation",
        "budgets" => "budget",
        "broadcasts" => "broadcast",
        "categories" => "category",
        "templates" => "template",
        "entries" => "entry",
        "portfolios" => "portfolio",
        "deliveries" => "delivery",
        _ => return None,
    })
}

/// Looks like an object id (UUID or a long opaque token), not a word.
fn is_id(segment: &str) -> bool {
    if segment.len() == 36 && segment.chars().all(|c| c.is_ascii_hexdigit() || c == '-') {
        return true;
    }
    segment.len() >= 16 && segment.chars().any(|c| c.is_ascii_digit())
}

fn verb(method: &Method) -> &'static str {
    match *method {
        Method::POST => "create",
        Method::PUT | Method::PATCH => "update",
        Method::DELETE => "delete",
        _ => "read",
    }
}

fn body_str<'a>(body: Option<&'a Value>, key: &str) -> Option<&'a str> {
    body.and_then(|b| b.get(key)).and_then(Value::as_str)
}

fn body_has(body: Option<&Value>, key: &str) -> bool {
    body.and_then(|b| b.get(key)).is_some_and(|v| !v.is_null())
}

pub fn classify(method: &Method, path: &str, body: Option<&Value>) -> Classified {
    let trimmed = path.trim_start_matches("/api/").trim_matches('/');
    let mut segs: Vec<&str> = trimmed.split('/').filter(|s| !s.is_empty()).collect();
    // `/api/admin/<service>/...` and `/api/admin/...` share one namespace.
    if segs.first() == Some(&"admin") {
        segs.remove(0);
    }
    // Drop the service prefix (`identity`, `budget`, `notification`, ...)
    // when a known collection follows it.
    if segs.len() > 1 && singular(segs[0]).is_none() && segs[0] != "settings" {
        segs.remove(0);
    }

    // Platform settings: `settings/<name>[/<sub>]`.
    if segs.first() == Some(&"settings") {
        let name = segs.get(1).copied().unwrap_or("platform");
        let sub = segs.get(2).copied();
        let action = match sub {
            Some(s) => format!("settings.{name}_{s}"),
            None => format!("settings.{name}_{}", verb(method)),
        };
        return Classified {
            action,
            target_type: "settings".into(),
            target_id: name.into(),
            // Changing platform configuration needs step-up; sending a test
            // email does not.
            requires_step_up: sub.is_none() && *method != Method::POST,
        };
    }

    // Walk (collection, id) pairs.
    let mut top: Option<(&str, &str)> = None; // (target_type, id)
    let mut nested: Option<&str> = None; // nested target type
    let mut trailing: Option<&str> = None; // action word after the last id
    let mut i = 0;
    let mut last_collection: Option<&'static str> = None;
    while i < segs.len() {
        let seg = segs[i];
        if let Some(kind) = singular(seg) {
            last_collection = Some(kind);
            trailing = None;
            if let Some(next) = segs.get(i + 1).filter(|s| is_id(s)) {
                if top.is_none() {
                    top = Some((kind, next));
                } else {
                    nested = Some(kind);
                }
                i += 2;
                continue;
            }
            if top.is_some() {
                nested = Some(kind);
            }
            i += 1;
            continue;
        }
        if seg == "step-up" {
            return Classified {
                action: "admin.step_up".into(),
                target_type: "admin".into(),
                target_id: String::new(),
                requires_step_up: false,
            };
        }
        trailing = Some(seg);
        i += 1;
    }

    let (target_type, target_id) = match top {
        Some((kind, id)) => (kind.to_string(), id.to_string()),
        None => (
            last_collection.unwrap_or("unknown").to_string(),
            String::new(),
        ),
    };

    let action_verb = match (nested, trailing) {
        (Some(n), Some(t)) => format!("{n}_{}", t.replace('-', "_")),
        (Some(n), None) => format!("{n}_{}", verb(method)),
        (None, Some(t)) => t.replace('-', "_"),
        (None, None) => verb(method).to_string(),
    };
    let action = format!("{target_type}.{action_verb}");

    let requires_step_up = match (target_type.as_str(), nested, *method == Method::DELETE) {
        // Deleting a whole user or organization cannot be undone.
        ("user" | "organization", None, true) => true,
        // Taking over an account's e-mail or an organization's ownership.
        ("user", None, false) if trailing == Some("email") => true,
        ("organization", None, false) if trailing == Some("transfer-owner") => true,
        // Changing anyone's account type (granting or removing super admin),
        // or creating a new super admin.
        ("user", None, false) => match *method {
            Method::PATCH | Method::PUT => body_has(body, "user_type"),
            Method::POST => body_str(body, "user_type") == Some("super_admin"),
            _ => false,
        },
        _ => false,
    };

    Classified {
        action,
        target_type,
        target_id,
        requires_step_up,
    }
}

/// Keys whose values are never stored in the audit trail.
fn is_secret_key(key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    [
        "password",
        "token",
        "secret",
        "api_key",
        "apikey",
        "otp",
        "code_hash",
        "private",
    ]
    .iter()
    .any(|needle| k.contains(needle))
}

/// Copy of a JSON body with secret values replaced by `"[redacted]"`.
pub fn sanitize_payload(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| {
                    if is_secret_key(k) {
                        (k.clone(), Value::String("[redacted]".into()))
                    } else {
                        (k.clone(), sanitize_payload(v))
                    }
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(sanitize_payload).collect()),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const U: &str = "0b9c1f9e-2c55-4a8e-9d0e-6d7c2a3b4c5d";
    const O: &str = "7f3e2d1c-0b9a-4876-9543-210fedcba987";

    fn c(m: Method, p: &str) -> Classified {
        classify(&m, p, None)
    }

    #[test]
    fn user_crud() {
        let r = c(Method::POST, "/api/identity/users");
        assert_eq!(
            (
                r.action.as_str(),
                r.target_type.as_str(),
                r.target_id.as_str()
            ),
            ("user.create", "user", "")
        );
        let r = c(Method::PATCH, &format!("/api/identity/users/{U}"));
        assert_eq!(
            (r.action.as_str(), r.target_id.as_str()),
            ("user.update", U)
        );
        assert!(!r.requires_step_up);
        let r = c(Method::DELETE, &format!("/api/identity/users/{U}"));
        assert_eq!(r.action, "user.delete");
        assert!(r.requires_step_up);
    }

    #[test]
    fn super_admin_grant_needs_step_up() {
        let body = json!({"user_type": "super_admin"});
        let r = classify(
            &Method::PATCH,
            &format!("/api/identity/users/{U}"),
            Some(&body),
        );
        assert!(r.requires_step_up);
        let r = classify(&Method::POST, "/api/identity/users", Some(&body));
        assert!(r.requires_step_up);
        let body = json!({"display_name": "A"});
        let r = classify(
            &Method::PATCH,
            &format!("/api/identity/users/{U}"),
            Some(&body),
        );
        assert!(!r.requires_step_up);
        // Demoting is also a role change.
        let body = json!({"user_type": "normal"});
        let r = classify(
            &Method::PATCH,
            &format!("/api/identity/users/{U}"),
            Some(&body),
        );
        assert!(r.requires_step_up);
        // Creating an ordinary account needs no step-up.
        let r = classify(&Method::POST, "/api/identity/users", Some(&body));
        assert!(!r.requires_step_up);
    }

    #[test]
    fn organization_nested_member_targets_the_org() {
        let r = c(
            Method::DELETE,
            &format!("/api/identity/organizations/{O}/members/{U}"),
        );
        assert_eq!(r.action, "organization.member_delete");
        assert_eq!(
            (r.target_type.as_str(), r.target_id.as_str()),
            ("organization", O)
        );
        assert!(!r.requires_step_up);
        let r = c(Method::DELETE, &format!("/api/identity/organizations/{O}"));
        assert_eq!(r.action, "organization.delete");
        assert!(r.requires_step_up);
        let r = c(
            Method::POST,
            &format!("/api/identity/organizations/{O}/transfer-owner"),
        );
        assert_eq!(r.action, "organization.transfer_owner");
    }

    #[test]
    fn broadcasts_and_actions() {
        let r = c(Method::POST, "/api/admin/notification/broadcasts");
        assert_eq!(
            (r.action.as_str(), r.target_type.as_str()),
            ("broadcast.create", "broadcast")
        );
        let r = c(
            Method::POST,
            &format!("/api/admin/notification/broadcasts/{U}/publish"),
        );
        assert_eq!(
            (r.action.as_str(), r.target_id.as_str()),
            ("broadcast.publish", U)
        );
    }

    #[test]
    fn settings() {
        let r = c(Method::PATCH, "/api/identity/settings/resend");
        assert_eq!(
            (r.action.as_str(), r.target_id.as_str()),
            ("settings.resend_update", "resend")
        );
        assert!(r.requires_step_up);
        let r = c(Method::POST, "/api/identity/settings/resend/test");
        assert_eq!(r.action, "settings.resend_test");
        assert!(!r.requires_step_up);
        let r = c(Method::PATCH, "/api/identity/settings/system");
        assert_eq!(r.action, "settings.system_update");
    }

    #[test]
    fn budget_break_glass_and_step_up_route() {
        let r = c(Method::PATCH, &format!("/api/budget/budgets/{U}/status"));
        assert_eq!(
            (r.action.as_str(), r.target_type.as_str()),
            ("budget.status", "budget")
        );
        let r = c(Method::POST, "/api/admin/step-up");
        assert_eq!(r.action, "admin.step_up");
        assert!(!r.requires_step_up);
    }

    #[test]
    fn support_actions() {
        let r = c(Method::POST, &format!("/api/admin/users/{U}/sign-out"));
        assert_eq!(
            (r.action.as_str(), r.target_id.as_str()),
            ("user.sign_out", U)
        );
        assert!(!r.requires_step_up);
        let r = c(Method::PATCH, &format!("/api/admin/users/{U}/email"));
        assert_eq!(r.action, "user.email");
        assert!(r.requires_step_up);
        let r = c(
            Method::POST,
            &format!("/api/admin/organizations/{O}/transfer-owner"),
        );
        assert!(r.requires_step_up);
        let r = c(
            Method::POST,
            &format!("/api/admin/organizations/{O}/members"),
        );
        assert_eq!(
            (r.action.as_str(), r.target_id.as_str()),
            ("organization.member_create", O)
        );
        let r = c(
            Method::PATCH,
            &format!("/api/admin/organizations/{O}/members/{U}"),
        );
        assert_eq!(r.action, "organization.member_update");
        let r = c(
            Method::DELETE,
            &format!("/api/admin/organizations/{O}/invitations/{U}"),
        );
        assert_eq!(r.action, "organization.invitation_delete");
        assert!(!r.requires_step_up);
    }

    #[test]
    fn sanitize_strips_secrets_recursively() {
        let v = json!({
            "password": "p", "new_password": "x", "api_key": "k",
            "nested": {"resend_api_key": "k2", "name": "ok"},
            "list": [{"token": "t"}], "email": "a@b.c"
        });
        let s = sanitize_payload(&v);
        assert_eq!(s["password"], "[redacted]");
        assert_eq!(s["new_password"], "[redacted]");
        assert_eq!(s["api_key"], "[redacted]");
        assert_eq!(s["nested"]["resend_api_key"], "[redacted]");
        assert_eq!(s["nested"]["name"], "ok");
        assert_eq!(s["list"][0]["token"], "[redacted]");
        assert_eq!(s["email"], "a@b.c");
    }
}

/// Cache key for a bearer token: its signature segment (unique per token and
/// useless on its own), so full tokens are never kept in memory maps.
pub fn token_key(bearer: &str) -> String {
    let token = bearer.strip_prefix("Bearer ").unwrap_or(bearer).trim();
    token.rsplit('.').next().unwrap_or(token).to_string()
}

#[cfg(test)]
mod token_key_tests {
    #[test]
    fn uses_signature_segment() {
        assert_eq!(super::token_key("Bearer aaa.bbb.ccc"), "ccc");
        assert_eq!(super::token_key("plain"), "plain");
    }
}
