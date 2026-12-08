//! The client error type.

use reqwest::{Method, StatusCode};
use thiserror::Error;
use tmc_langs_util::{
    FileError, JsonError,
    http_error::{describe_http_error, quotable_body},
};
use url::Url;

pub type TestMyCodeClientResult<T> = Result<T, Box<TestMyCodeClientError>>;

/// The main error type for tmc-testmycode-client.
#[derive(Debug, Error)]
pub enum TestMyCodeClientError {
    #[error(
        "{}",
        describe_http_error(status, url.as_str(), quotable_body(error).as_deref(), *obsolete_client)
    )]
    HttpError {
        url: Url,
        status: StatusCode,
        /// The server's error message, empty when it gave none.
        error: String,
        obsolete_client: bool,
    },
    #[error("Connection error trying to {0} {1}")]
    ConnectionError(Method, Url, #[source] reqwest::Error),
    #[error("Failed to parse as URL: {0}")]
    UrlParse(String, #[source] url::ParseError),
    #[error("Failed to write response")]
    HttpWriteResponse(#[source] reqwest::Error),
    #[error("Failed to read response")]
    HttpReadResponse(#[source] reqwest::Error),
    #[error("Failed to deserialize response from {0} as JSON")]
    HttpJsonResponse(Url, #[source] JsonError),

    #[error("Authentication required")]
    NotAuthenticated,

    #[error(transparent)]
    SystemTime(#[from] std::time::SystemTimeError),
    #[error(transparent)]
    WalkDir(#[from] walkdir::Error),
    #[error(transparent)]
    FileError(#[from] FileError),
    #[error(transparent)]
    Plugin(#[from] tmc_langs_plugins::PluginError),
}

impl TestMyCodeClientError {
    /// The [`TmcError`] this wraps, directly or through a plugin error. Needed because the
    /// transparent wrappers hide it from the `source` chain.
    pub fn tmc_error(&self) -> Option<&tmc_langs_framework::TmcError> {
        match self {
            Self::Plugin(tmc_langs_plugins::PluginError::Tmc(e)) => Some(e),
            _ => None,
        }
    }
}
