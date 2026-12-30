use std::{
    borrow::Cow,
    fmt::{Display, Formatter, Result as FmtResult},
};

use axum::{
    Json,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Serialize;

#[derive(Serialize)]
struct ErrorBody<'a> {
    error: &'a str,
}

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
        let (status, error_msg): (StatusCode, Cow<'static, str>) = match self {
            Self::BadRequest(msg) => (StatusCode::BAD_REQUEST, Cow::Owned(msg)),
            Self::CardNotFound(_) => (StatusCode::NOT_FOUND, Cow::Owned(self.to_string())),
            Self::Overloaded => (
                StatusCode::SERVICE_UNAVAILABLE,
                Cow::Borrowed("server overloaded, retry shortly"),
            ),
            Self::Timeout => (StatusCode::GATEWAY_TIMEOUT, Cow::Borrowed("render timed out")),
            Self::Internal(_) | Self::EncodeError(_) => {
                (StatusCode::INTERNAL_SERVER_ERROR, Cow::Borrowed("internal rendering error"))
            }
        };

        let body = Json(ErrorBody { error: &error_msg });
        if is_overloaded {
            return (status, [(header::RETRY_AFTER, "1")], body).into_response();
        }
        (status, body).into_response()
    }
}
