//! Short-lived "step-up" tokens proving that a super admin re-entered their
//! password moments ago. Signed with the gateway JWT secret but carrying a
//! distinct `purpose`, so a step-up token can never be used as an access
//! token (and an access token can never pass as a step-up token).

use jsonwebtoken::{decode, encode, DecodingKey, EncodingKey, Header, Validation};
use serde::{Deserialize, Serialize};

/// How long a step-up stays valid.
pub const STEP_UP_TTL_SECS: i64 = 5 * 60;
const PURPOSE: &str = "admin_step_up";

#[derive(Debug, Serialize, Deserialize)]
struct StepUpClaims {
    sub: String,
    purpose: String,
    exp: usize,
    iat: usize,
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Returns the token and its expiry (unix milliseconds).
pub fn issue(user_id: &str, secret: &str) -> Result<(String, i64), String> {
    if secret.is_empty() {
        return Err("JWT secret not configured".into());
    }
    let iat = now();
    let exp = iat + STEP_UP_TTL_SECS;
    let claims = StepUpClaims {
        sub: user_id.to_string(),
        purpose: PURPOSE.into(),
        exp: exp as usize,
        iat: iat as usize,
    };
    let token = encode(
        &Header::default(),
        &claims,
        &EncodingKey::from_secret(secret.as_bytes()),
    )
    .map_err(|e| e.to_string())?;
    Ok((token, exp * 1000))
}

/// Valid when signed by us, unexpired, of the step-up purpose and issued to
/// the same admin who is making the request.
pub fn verify(token: &str, user_id: &str, secret: &str) -> Result<(), &'static str> {
    if token.is_empty() || secret.is_empty() {
        return Err("missing");
    }
    let mut validation = Validation::default();
    validation.leeway = 0;
    let data = decode::<StepUpClaims>(
        token,
        &DecodingKey::from_secret(secret.as_bytes()),
        &validation,
    )
    .map_err(|_| "invalid")?;
    if data.claims.purpose != PURPOSE {
        return Err("wrong purpose");
    }
    if data.claims.sub != user_id {
        return Err("wrong user");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "test-secret-0123456789abcdef";

    #[test]
    fn round_trip() {
        let (t, exp) = issue("u1", SECRET).unwrap();
        assert!(exp > now() * 1000);
        assert!(verify(&t, "u1", SECRET).is_ok());
    }

    #[test]
    fn rejects_other_user_secret_and_purpose() {
        let (t, _) = issue("u1", SECRET).unwrap();
        assert_eq!(verify(&t, "u2", SECRET), Err("wrong user"));
        assert_eq!(verify(&t, "u1", "another-secret"), Err("invalid"));
        assert_eq!(verify("", "u1", SECRET), Err("missing"));

        // An ordinary access token (no purpose claim) is not a step-up.
        #[derive(Serialize)]
        struct Access {
            sub: String,
            exp: usize,
        }
        let access = encode(
            &Header::default(),
            &Access {
                sub: "u1".into(),
                exp: (now() + 60) as usize,
            },
            &EncodingKey::from_secret(SECRET.as_bytes()),
        )
        .unwrap();
        assert!(verify(&access, "u1", SECRET).is_err());
    }

    #[test]
    fn rejects_expired() {
        let claims = StepUpClaims {
            sub: "u1".into(),
            purpose: PURPOSE.into(),
            exp: (now() - 10) as usize,
            iat: (now() - 400) as usize,
        };
        let t = encode(
            &Header::default(),
            &claims,
            &EncodingKey::from_secret(SECRET.as_bytes()),
        )
        .unwrap();
        assert_eq!(verify(&t, "u1", SECRET), Err("invalid"));
    }
}
