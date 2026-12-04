use axum::{
    extract::{Request, State},
    http::StatusCode,
    middleware::Next,
    response::Response,
};
use jsonwebtoken::{decode, Algorithm, DecodingKey, Validation};
use serde::{Deserialize, Serialize};

use crate::app::AppState;

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Claims {
    pub username: String,
    pub exp: u64,
}

/// Authenticated user, injected as request extension.
#[derive(Debug, Clone)]
pub struct AuthUser {
    pub username: String,
}

/// Axum middleware: validates the JWT issued by a signed-challenge login. A raw
/// posting key is never accepted (Freeport GAPS 3).
pub async fn require_auth(
    State(app): State<AppState>,
    mut request: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    let auth_header = request
        .headers()
        .get("authorization")
        .and_then(|h| h.to_str().ok())
        .unwrap_or("");

    let user = if let Some(token) = auth_header.strip_prefix("Bearer ") {
        validate_jwt(token, &app.jwt_secret)?
    } else {
        return Err(StatusCode::UNAUTHORIZED);
    };

    request.extensions_mut().insert(user);
    Ok(next.run(request).await)
}

fn validate_jwt(token: &str, secret: &str) -> Result<AuthUser, StatusCode> {
    let key = DecodingKey::from_secret(secret.as_bytes());
    let mut validation = Validation::new(Algorithm::HS256);
    validation.validate_exp = true;
    decode::<Claims>(token, &key, &validation)
        .map(|data| AuthUser { username: data.claims.username })
        .map_err(|_| StatusCode::UNAUTHORIZED)
}
