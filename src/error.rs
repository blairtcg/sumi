use std::fmt::{Display, Formatter, Result as FmtResult};

use axum::{
    Json,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::json;

#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum Error {
    BadRequest(String),
    CardNotFound(String),
    Overloaded,
    Timeout,
    Internal(String),
    EncodeError(String),
}

impl Display for Error {
    #[cold]
    #[inline(never)]
    fn fmt(&self, f: &mut Formatter<'_>) -> FmtResult {
        match self {
            Self::BadRequest(msg) => write!(f, "bad request: {msg}"),
            Self::CardNotFound(name) => write!(f, "card not found: {name}"),
            Self::Overloaded => write!(f, "server overloaded, retry shortly"),
            Self::Timeout => write!(f, "render timed out"),
            Self::Internal(msg) => write!(f, "{msg}"),
            Self::EncodeError(msg) => write!(f, "encoding failed: {msg}"),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

impl IntoResponse for Error {
    /*
    =============
    into_response
    =============
    */
    #[cold]
    #[inline(never)]
    fn into_response(self) -> Response {
        let is_overloaded = matches!(self, Self::Overloaded);
        let (status, error_msg) = match self {
            Self::BadRequest(msg) => {
                tracing::debug!("bad request rejected: {msg}");
                (StatusCode::BAD_REQUEST, msg)
            }
            Self::CardNotFound(_) => (StatusCode::NOT_FOUND, self.to_string()),
            Self::Overloaded => (StatusCode::SERVICE_UNAVAILABLE, self.to_string()),
            Self::Timeout => (StatusCode::GATEWAY_TIMEOUT, self.to_string()),
            Self::Internal(_) | Self::EncodeError(_) => {
                (StatusCode::INTERNAL_SERVER_ERROR, "internal rendering error".to_string())
            }
        };

        let body = Json(json!({ "error": error_msg }));
        if is_overloaded {
            return (status, [(header::RETRY_AFTER, "1")], body).into_response();
        }
        (status, body).into_response()
    }
}
