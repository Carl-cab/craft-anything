//! Errors a request can end in, and how each is shown.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};

#[derive(Debug, thiserror::Error)]
pub enum AppError {
    /// Also used when a record exists but belongs to a ward the user cannot see, so the response
    /// never confirms that another ward's record exists.
    #[error("not found")]
    NotFound,
    #[error("forbidden")]
    Forbidden,
    #[error("{0}")]
    BadRequest(String),
    #[error("database error: {0}")]
    Db(#[from] tokio_postgres::Error),
    #[error("database pool error: {0}")]
    Pool(#[from] deadpool_postgres::PoolError),
    #[error("{0}")]
    Internal(String),
}

pub type AppResult<T> = Result<T, AppError>;

impl AppError {
    pub fn status(&self) -> StatusCode {
        match self {
            Self::NotFound => StatusCode::NOT_FOUND,
            Self::Forbidden => StatusCode::FORBIDDEN,
            Self::BadRequest(_) => StatusCode::BAD_REQUEST,
            Self::Db(e) if is_rls_denial(e) => StatusCode::FORBIDDEN,
            Self::Db(_) | Self::Pool(_) | Self::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    fn public_message(&self) -> (&'static str, String) {
        match self {
            Self::NotFound => ("Not found", "This page does not exist, or you do not have access to it.".into()),
            Self::Forbidden => ("Not allowed", "Your current ward roles do not allow this. Ask your ward access administrator if you need it.".into()),
            Self::BadRequest(m) => ("Please check your entry", m.clone()),
            Self::Db(e) if is_rls_denial(e) => ("Not allowed", "Your current ward roles do not allow this change.".into()),
            _ => {
                ("Something went wrong", "The change was not saved. Try again in a moment; if it keeps happening, tell your ward access administrator.".into())
            }
        }
    }
}

fn is_rls_denial(e: &tokio_postgres::Error) -> bool {
    e.code() == Some(&tokio_postgres::error::SqlState::INSUFFICIENT_PRIVILEGE)
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let status = self.status();
        if status.is_server_error() {
            match &self {
                Self::Db(e) => match e.as_db_error() {
                    Some(d) => eprintln!("database error: {}: {}", d.code().code(), d.message()),
                    None => eprintln!("database error: {e}"),
                },
                other => eprintln!("error: {other}"),
            }
        }
        let (title, message) = self.public_message();
        (status, crate::web::layout::error_page(title, &message)).into_response()
    }
}
