//! FilmCraft Extension Runtime, Package Manager, Security Policy, and Local Marketplace Registry.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable))]

pub mod error;
pub mod host;
pub mod package;
pub mod policy;
pub mod portal;
pub mod registry;
pub mod store;

pub use error::{ExtensionError, Result};
pub use host::{ExtensionHostManager, HostBridge, HostSession};
pub use package::{InspectedPackage, PackageReport, extract_package, inspect_package, pack_extension};
pub use policy::{PermissionGate, confine_path, is_allowed_command, validate_network_url};
pub use registry::{
    ExtensionReview, LocalRegistry, RegistryCatalog, RegistryListing, RegistryReport,
    RegistrySubmission,
};
pub use store::{
    CompatibilityState, ExtensionStore, InstallSource, InstalledExtension, RuntimeStatus,
};
