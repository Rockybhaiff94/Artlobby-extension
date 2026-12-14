//! Extension API versioning and SemVer compatibility checks.

use semver::Version;
use thiserror::Error;

/// Current FilmCraft Extension API version (SemVer).
pub const EXTENSION_API_VERSION: &str = "1.0.0";

/// Supported manifest format schema version.
pub const MANIFEST_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CompatibilityError {
    #[error("invalid host API version `{0}`: {1}")]
    InvalidHostVersion(String, String),
    #[error("invalid minimum API version `{0}`: {1}")]
    InvalidMinVersion(String, String),
    #[error("invalid maximum API version `{0}`: {1}")]
    InvalidMaxVersion(String, String),
    #[error("extension requires API >= {min}, host provides {host}")]
    HostTooOld { host: String, min: String },
    #[error("extension supports API <= {max}, host provides {host}")]
    HostTooNew { host: String, max: String },
    #[error("extension API major version {ext_major} is incompatible with host major version {host_major}")]
    MajorMismatch { host_major: u64, ext_major: u64 },
}

/// Checks whether a host implementing `host_api` can run an extension declaring `min_api`..=`max_api`.
pub fn check_compatibility(host_api: &str, min_api: &str, max_api: Option<&str>) -> Result<(), CompatibilityError> {
    let host = Version::parse(host_api).map_err(|e| CompatibilityError::InvalidHostVersion(host_api.into(), e.to_string()))?;
    let min = Version::parse(min_api).map_err(|e| CompatibilityError::InvalidMinVersion(min_api.into(), e.to_string()))?;
    if host.major != min.major {
        return Err(CompatibilityError::MajorMismatch { host_major: host.major, ext_major: min.major });
    }
    if host < min {
        return Err(CompatibilityError::HostTooOld { host: host.to_string(), min: min.to_string() });
    }
    if let Some(max_raw) = max_api {
        let max = Version::parse(max_raw).map_err(|e| CompatibilityError::InvalidMaxVersion(max_raw.into(), e.to_string()))?;
        if max < min {
            return Err(CompatibilityError::InvalidMaxVersion(max_raw.into(), format!("max {max} is lower than min {min}")));
        }
        if host > max {
            return Err(CompatibilityError::HostTooNew { host: host.to_string(), max: max.to_string() });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compatible_ranges_succeed() {
        assert!(check_compatibility("1.0.0", "1.0.0", None).is_ok());
        assert!(check_compatibility("1.2.0", "1.0.0", Some("1.5.0")).is_ok());
    }

    #[test]
    fn incompatible_ranges_fail() {
        assert!(matches!(check_compatibility("1.0.0", "1.1.0", None), Err(CompatibilityError::HostTooOld { .. })));
        assert!(matches!(check_compatibility("1.5.0", "1.0.0", Some("1.2.0")), Err(CompatibilityError::HostTooNew { .. })));
        assert!(matches!(check_compatibility("2.0.0", "1.0.0", None), Err(CompatibilityError::MajorMismatch { .. })));
    }
}
