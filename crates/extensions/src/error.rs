use filmcraft_extension_api::{CompatibilityError, ManifestError, PermissionDenied};
use thiserror::Error;

pub type Result<T> = std::result::Result<T, ExtensionError>;

#[derive(Debug, Error)]
pub enum ExtensionError {
    #[error("manifest error: {0}")]
    Manifest(#[from] ManifestError),
    #[error("compatibility error: {0}")]
    Compatibility(#[from] CompatibilityError),
    #[error("{0}")]
    Permission(#[from] PermissionDenied),
    #[error("extension `{0}` is not installed")]
    NotInstalled(String),
    #[error("extension `{0}` is disabled")]
    Disabled(String),
    #[error("extension `{0}` is incompatible: {1}")]
    Incompatible(String, String),
    #[error("package error: {0}")]
    Package(String),
    #[error("security policy violation: {0}")]
    Security(String),
    #[error("runtime error for `{0}`: {1}")]
    Runtime(String, String),
    #[error("registry error: {0}")]
    Registry(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("serialization error: {0}")]
    Json(#[from] serde_json::Error),
}
