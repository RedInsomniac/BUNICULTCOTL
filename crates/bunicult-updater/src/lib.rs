// BUNICULT Standalone Updater (MultiCult MC-010)
// MIT License — preserves upstream attribution from XDinka/cult_of_the_lamb_co-op_anything.

pub mod github;
pub mod installer;
pub mod manifest;
pub mod steam;
pub mod win_platform;

use std::fmt;

/// Structured, fail-closed error with stable error code for CLI/UI/QA assertions.
#[derive(Debug, Clone)]
pub struct UpdaterError {
    pub code: &'static str,
    pub message: String,
}

impl UpdaterError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for UpdaterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}] {}", self.code, self.message)
    }
}

impl std::error::Error for UpdaterError {}

pub type Result<T> = std::result::Result<T, UpdaterError>;
