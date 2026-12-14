//! Authenticated Developer Portal store, multi-stage package verification, and approval workflow.

use filmcraft_extension_api::manifest::ScreenshotEntry;
use filmcraft_extension_api::{ExtensionCategory, Permission};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DeveloperRole {
    Developer,
    Admin,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeveloperAccount {
    pub id: String,
    pub username: String,
    pub display_name: String,
    pub email: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub website: Option<String>,
    pub role: DeveloperRole,
    pub verified: bool,
    pub created_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthSession {
    pub token: String,
    pub account: DeveloperAccount,
    pub expires_at: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SubmissionStatus {
    Draft,
    Submitted,
    UnderReview,
    Approved,
    Rejected,
    Published,
}

impl SubmissionStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Draft => "Draft",
            Self::Submitted => "Submitted",
            Self::UnderReview => "Under Review",
            Self::Approved => "Approved",
            Self::Rejected => "Rejected",
            Self::Published => "Published",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CheckStatus {
    Passed,
    Warning,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ValidationCheckResult {
    pub stage: String,
    pub status: CheckStatus,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ValidationReport {
    pub passed: bool,
    pub checked_at: String,
    pub package_sha256: String,
    pub package_bytes: u64,
    pub checks: Vec<ValidationCheckResult>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftMetadata {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submission_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description_override: Option<String>,
    #[serde(default)]
    pub features: Vec<String>,
    #[serde(default)]
    pub changelog: String,
    #[serde(default)]
    pub screenshots: Vec<ScreenshotEntry>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegisterDeveloperRequest {
    pub username: String,
    pub display_name: String,
    pub email: String,
    pub website: Option<String>,
    pub password: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortalSubmission {
    pub id: String,
    pub developer_id: String,
    pub developer_username: String,
    pub verified_developer: bool,
    pub extension_id: String,
    pub name: String,
    pub version: String,
    pub summary: String,
    #[serde(default)]
    pub categories: Vec<ExtensionCategory>,
    #[serde(default)]
    pub features: Vec<String>,
    #[serde(default)]
    pub changelog: String,
    pub api_min: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_max: Option<String>,
    #[serde(default)]
    pub permissions: Vec<Permission>,
    #[serde(default)]
    pub screenshots: Vec<ScreenshotEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub homepage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    pub staged_fcex_rel: String,
    pub package_sha256: String,
    pub package_bytes: u64,
    pub status: SubmissionStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub validation: Option<ValidationReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewer_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rejection_reason: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published_at: Option<String>,
}

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use std::collections::{BTreeMap, HashSet};
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    use chrono::{Duration, Utc};
    use filmcraft_extension_api::{
        EXTENSION_API_VERSION, ExtensionManifest, Permission, PermissionRisk, check_compatibility,
        manifest::is_safe_relative_path,
    };
    use semver::Version;
    use serde::{Deserialize, Serialize};
    use sha2::{Digest, Sha256};

    use super::{
        AuthSession, CheckStatus, DeveloperAccount, DeveloperRole, DraftMetadata,
        PortalSubmission, RegisterDeveloperRequest, SubmissionStatus, ValidationCheckResult,
        ValidationReport,
    };
    use crate::error::{ExtensionError, Result};
    use crate::package::{
        MAX_PACKAGE_UNCOMPRESSED_BYTES, file_sha256, inspect_package, list_package_entries,
        read_package_entry, sha256_bytes,
    };
    use crate::policy::confine_path;
    use crate::registry::{LocalRegistry, RegistrySubmission, is_newer_version};

    const DEVELOPERS_FILE: &str = "portal-developers.json";
    const SESSIONS_FILE: &str = "portal-sessions.json";
    const SUBMISSIONS_FILE: &str = "portal-submissions.json";
    const MAX_STAGED_PACKAGE_BYTES: u64 = 256 * 1024 * 1024;
    const PBKDF_ROUNDS: usize = 4096;

    static NONCE_COUNTER: AtomicU64 = AtomicU64::new(1);

    #[derive(Clone, Debug, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct StoredDeveloper {
        account: DeveloperAccount,
        password_salt: String,
        password_hash: String,
    }

    #[derive(Clone, Debug, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct StoredSession {
        token_hash: String,
        developer_id: String,
        expires_at: String,
    }

    /// Persistent store backing the FilmCraft Developer Portal.
    #[derive(Default)]
    pub struct PortalStore {
        root_dir: Option<PathBuf>,
        developers: Vec<StoredDeveloper>,
        sessions: Vec<StoredSession>,
        submissions: Vec<PortalSubmission>,
    }

    impl PortalStore {
        pub fn set_dir(&mut self, data_dir: &Path) {
            self.root_dir = Some(data_dir.join("portal"));
            self.reload();
        }

        pub fn portal_dir(&self) -> Option<&Path> {
            self.root_dir.as_deref()
        }

        pub fn reload(&mut self) {
            self.developers.clear();
            self.sessions.clear();
            self.submissions.clear();

            let Some(dir) = &self.root_dir else {
                return;
            };
            if let Ok(bytes) = std::fs::read(dir.join(DEVELOPERS_FILE))
                && let Ok(parsed) = serde_json::from_slice(&bytes)
            {
                self.developers = parsed;
            }
            if let Ok(bytes) = std::fs::read(dir.join(SESSIONS_FILE))
                && let Ok(parsed) = serde_json::from_slice(&bytes)
            {
                self.sessions = parsed;
            }
            if let Ok(bytes) = std::fs::read(dir.join(SUBMISSIONS_FILE))
                && let Ok(parsed) = serde_json::from_slice(&bytes)
            {
                self.submissions = parsed;
            }
        }

        pub fn register_developer(&mut self, req: RegisterDeveloperRequest) -> Result<DeveloperAccount> {
            self.create_account(req, DeveloperRole::Developer, false)
        }

        pub fn ensure_bootstrap_admin(
            &mut self,
            username: &str,
            email: &str,
            password: &str,
        ) -> Result<DeveloperAccount> {
            if let Some(existing) = self.developers.iter().find(|d| d.account.role == DeveloperRole::Admin) {
                return Ok(existing.account.clone());
            }
            self.create_account(
                RegisterDeveloperRequest {
                    username: username.to_string(),
                    display_name: "FilmCraft Portal Reviewer".into(),
                    email: email.to_string(),
                    website: Some("https://filmcraft.app".into()),
                    password: password.to_string(),
                },
                DeveloperRole::Admin,
                true,
            )
        }

        pub fn login(&mut self, username_or_email: &str, password: &str) -> Result<AuthSession> {
            let needle = username_or_email.trim().to_ascii_lowercase();
            let dev = self
                .developers
                .iter()
                .find(|d| {
                    d.account.username.to_ascii_lowercase() == needle
                        || d.account.email.to_ascii_lowercase() == needle
                })
                .ok_or_else(|| ExtensionError::Security("invalid username or password".into()))?
                .clone();

            let computed = hash_password(&dev.password_salt, password);
            if !constant_time_eq(computed.as_bytes(), dev.password_hash.as_bytes()) {
                return Err(ExtensionError::Security("invalid username or password".into()));
            }

            let raw_token = format!("fcdev_{}", random_hex_256());
            let token_hash = sha256_bytes(raw_token.as_bytes());
            let expires_at = (Utc::now() + Duration::hours(24)).to_rfc3339();
            let now = Utc::now();
            self.sessions.retain(|s| {
                chrono::DateTime::parse_from_rfc3339(&s.expires_at)
                    .is_ok_and(|dt| dt.with_timezone(&Utc) > now)
            });
            self.sessions.push(StoredSession {
                token_hash,
                developer_id: dev.account.id.clone(),
                expires_at: expires_at.clone(),
            });
            self.persist_sessions()?;

            Ok(AuthSession { token: raw_token, account: dev.account, expires_at })
        }

        pub fn authenticate(&self, token: &str) -> Result<DeveloperAccount> {
            let trimmed = token.trim();
            if trimmed.is_empty() {
                return Err(ExtensionError::Security("missing authentication token".into()));
            }
            let hash = sha256_bytes(trimmed.as_bytes());
            let now = Utc::now();
            let session = self
                .sessions
                .iter()
                .find(|s| constant_time_eq(s.token_hash.as_bytes(), hash.as_bytes()))
                .ok_or_else(|| ExtensionError::Security("invalid or unknown session token".into()))?;
            let exp = chrono::DateTime::parse_from_rfc3339(&session.expires_at)
                .map_err(|_| ExtensionError::Security("corrupt session expiry".into()))?;
            if exp.with_timezone(&Utc) <= now {
                return Err(ExtensionError::Security("session token has expired".into()));
            }
            self.developers
                .iter()
                .find(|d| d.account.id == session.developer_id)
                .map(|d| d.account.clone())
                .ok_or_else(|| ExtensionError::Security("account no longer exists".into()))
        }

        pub fn create_or_update_draft(
            &mut self,
            token: &str,
            fcex_bytes: &[u8],
            meta: DraftMetadata,
            registry: &LocalRegistry,
        ) -> Result<PortalSubmission> {
            let account = self.authenticate(token)?;
            let root = self
                .root_dir
                .as_ref()
                .ok_or_else(|| ExtensionError::Registry("portal directory is not configured".into()))?
                .clone();

            if fcex_bytes.is_empty() || fcex_bytes.len() as u64 > MAX_STAGED_PACKAGE_BYTES {
                return Err(ExtensionError::Package("package size must be between 1 byte and 256 MiB".into()));
            }

            let temp_name = format!("tmp-{}.fcex", random_hex_256());
            let staging_dir = root.join("staging");
            std::fs::create_dir_all(&staging_dir)?;
            let temp_path = staging_dir.join(&temp_name);
            filmcraft_format::atomic_write(&temp_path, fcex_bytes)?;

            let inspected = match inspect_package(&temp_path) {
                Ok(v) => v,
                Err(e) => {
                    let _ = std::fs::remove_file(&temp_path);
                    return Err(e);
                }
            };

            if let Err(e) = self.ensure_extension_ownership(&account.id, &inspected.manifest.id) {
                let _ = std::fs::remove_file(&temp_path);
                return Err(e);
            }

            let now = Utc::now().to_rfc3339();
            let sub_id = meta
                .submission_id
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| format!("sub-{}", &random_hex_256()[..16]));
            let staged_rel = format!("staging/{sub_id}.fcex");
            let staged_dest = confine_path(&root, &staged_rel)?;
            std::fs::rename(&temp_path, &staged_dest)?;

            let report = verify_package_submission(&staged_dest, registry, Some(&account.id), &self.submissions)?;
            let manifest = &inspected.manifest;
            let summary = meta
                .description_override
                .filter(|d| !d.trim().is_empty())
                .unwrap_or_else(|| manifest.description.clone());
            let features = if meta.features.is_empty() {
                manifest.features.clone()
            } else {
                meta.features
            };
            let screenshots = if meta.screenshots.is_empty() {
                manifest.screenshots.clone()
            } else {
                meta.screenshots
            };

            if let Some(pos) = self.submissions.iter().position(|s| s.id == sub_id) {
                let existing = &mut self.submissions[pos];
                if existing.developer_id != account.id && account.role != DeveloperRole::Admin {
                    return Err(ExtensionError::Security("cannot edit another developer's submission".into()));
                }
                if matches!(existing.status, SubmissionStatus::Published | SubmissionStatus::UnderReview) {
                    return Err(ExtensionError::Registry(
                        "cannot modify a submission while under review or already published".into(),
                    ));
                }
                existing.extension_id = manifest.id.clone();
                existing.name = manifest.name.clone();
                existing.version = manifest.version.clone();
                existing.summary = summary;
                existing.categories = manifest.categories.clone();
                existing.features = features;
                existing.changelog = meta.changelog;
                existing.api_min = manifest.api_version.min.clone();
                existing.api_max = manifest.api_version.max.clone();
                existing.permissions = manifest.permissions.clone();
                existing.screenshots = screenshots;
                existing.homepage = manifest.homepage.clone();
                existing.repository = manifest.repository.clone();
                existing.staged_fcex_rel = staged_rel;
                existing.package_sha256 = report.package_sha256.clone();
                existing.package_bytes = report.package_bytes;
                existing.status = SubmissionStatus::Draft;
                existing.validation = Some(report);
                existing.rejection_reason = None;
                existing.updated_at = now;
                let updated = existing.clone();
                self.persist_submissions()?;
                return Ok(updated);
            }

            let created = PortalSubmission {
                id: sub_id,
                developer_id: account.id,
                developer_username: account.username,
                verified_developer: account.verified,
                extension_id: manifest.id.clone(),
                name: manifest.name.clone(),
                version: manifest.version.clone(),
                summary,
                categories: manifest.categories.clone(),
                features,
                changelog: meta.changelog,
                api_min: manifest.api_version.min.clone(),
                api_max: manifest.api_version.max.clone(),
                permissions: manifest.permissions.clone(),
                screenshots,
                homepage: manifest.homepage.clone(),
                repository: manifest.repository.clone(),
                staged_fcex_rel: staged_rel,
                package_sha256: report.package_sha256.clone(),
                package_bytes: report.package_bytes,
                status: SubmissionStatus::Draft,
                validation: Some(report),
                reviewer_id: None,
                rejection_reason: None,
                created_at: now.clone(),
                updated_at: now,
                published_at: None,
            };
            self.submissions.push(created.clone());
            self.persist_submissions()?;
            Ok(created)
        }

        pub fn submit_for_review(
            &mut self,
            token: &str,
            submission_id: &str,
            registry: &LocalRegistry,
        ) -> Result<PortalSubmission> {
            let account = self.authenticate(token)?;
            let staged_path = self.staged_path_for(submission_id)?;
            let report = verify_package_submission(&staged_path, registry, Some(&account.id), &self.submissions)?;

            let pos = self
                .submissions
                .iter()
                .position(|s| s.id == submission_id)
                .ok_or_else(|| ExtensionError::Registry(format!("submission `{submission_id}` not found")))?;
            if self.submissions[pos].developer_id != account.id && account.role != DeveloperRole::Admin {
                return Err(ExtensionError::Security("only the owner may submit this draft".into()));
            }
            if !matches!(self.submissions[pos].status, SubmissionStatus::Draft | SubmissionStatus::Rejected) {
                return Err(ExtensionError::Registry(format!(
                    "submission in state `{}` cannot be submitted",
                    self.submissions[pos].status.label()
                )));
            }

            self.submissions[pos].validation = Some(report.clone());
            if !report.passed {
                self.submissions[pos].status = SubmissionStatus::Rejected;
                self.submissions[pos].rejection_reason = Some(summarize_failures(&report));
                self.submissions[pos].updated_at = Utc::now().to_rfc3339();
                let failed_msg = summarize_failures(&report);
                self.persist_submissions()?;
                return Err(ExtensionError::Security(format!("automated package validation failed: {failed_msg}")));
            }

            self.submissions[pos].status = SubmissionStatus::Submitted;
            self.submissions[pos].rejection_reason = None;
            self.submissions[pos].updated_at = Utc::now().to_rfc3339();
            let out = self.submissions[pos].clone();
            self.persist_submissions()?;
            Ok(out)
        }

        pub fn begin_review(&mut self, admin_token: &str, submission_id: &str) -> Result<PortalSubmission> {
            let reviewer = self.require_admin(admin_token)?;
            let sub = self
                .submissions
                .iter_mut()
                .find(|s| s.id == submission_id)
                .ok_or_else(|| ExtensionError::Registry(format!("submission `{submission_id}` not found")))?;
            if sub.status != SubmissionStatus::Submitted {
                return Err(ExtensionError::Registry("only Submitted extensions can enter review".into()));
            }
            sub.status = SubmissionStatus::UnderReview;
            sub.reviewer_id = Some(reviewer.id);
            sub.updated_at = Utc::now().to_rfc3339();
            let out = sub.clone();
            self.persist_submissions()?;
            Ok(out)
        }

        pub fn approve_submission(
            &mut self,
            admin_token: &str,
            submission_id: &str,
            mark_developer_verified: bool,
            registry: &LocalRegistry,
        ) -> Result<PortalSubmission> {
            let reviewer = self.require_admin(admin_token)?;
            let staged_path = self.staged_path_for(submission_id)?;

            let pos = self
                .submissions
                .iter()
                .position(|s| s.id == submission_id)
                .ok_or_else(|| ExtensionError::Registry(format!("submission `{submission_id}` not found")))?;
            let owner_id = self.submissions[pos].developer_id.clone();
            if !matches!(self.submissions[pos].status, SubmissionStatus::Submitted | SubmissionStatus::UnderReview) {
                return Err(ExtensionError::Registry(
                    "only Submitted or Under Review submissions can be approved".into(),
                ));
            }

            let report = verify_package_submission(&staged_path, registry, Some(&owner_id), &self.submissions)?;
            if !report.passed {
                let reason = summarize_failures(&report);
                self.submissions[pos].validation = Some(report);
                self.submissions[pos].status = SubmissionStatus::Rejected;
                self.submissions[pos].reviewer_id = Some(reviewer.id);
                self.submissions[pos].rejection_reason = Some(reason.clone());
                self.submissions[pos].updated_at = Utc::now().to_rfc3339();
                self.persist_submissions()?;
                return Err(ExtensionError::Security(format!("cannot approve invalid package: {reason}")));
            }

            if mark_developer_verified
                && let Some(dev) = self.developers.iter_mut().find(|d| d.account.id == owner_id)
            {
                dev.account.verified = true;
                self.persist_developers()?;
            }

            let sub = &mut self.submissions[pos];
            sub.validation = Some(report);
            sub.status = SubmissionStatus::Approved;
            sub.reviewer_id = Some(reviewer.id);
            sub.rejection_reason = None;
            sub.verified_developer = mark_developer_verified || sub.verified_developer;
            sub.updated_at = Utc::now().to_rfc3339();
            let out = sub.clone();
            self.persist_submissions()?;
            Ok(out)
        }

        pub fn reject_submission(
            &mut self,
            admin_token: &str,
            submission_id: &str,
            reason: &str,
        ) -> Result<PortalSubmission> {
            let reviewer = self.require_admin(admin_token)?;
            if reason.trim().is_empty() {
                return Err(ExtensionError::Registry("rejection reason cannot be empty".into()));
            }
            let sub = self
                .submissions
                .iter_mut()
                .find(|s| s.id == submission_id)
                .ok_or_else(|| ExtensionError::Registry(format!("submission `{submission_id}` not found")))?;
            if matches!(sub.status, SubmissionStatus::Draft | SubmissionStatus::Published) {
                return Err(ExtensionError::Registry("cannot reject a Draft or Published submission".into()));
            }
            sub.status = SubmissionStatus::Rejected;
            sub.reviewer_id = Some(reviewer.id);
            sub.rejection_reason = Some(reason.trim().to_string());
            sub.updated_at = Utc::now().to_rfc3339();
            let out = sub.clone();
            self.persist_submissions()?;
            Ok(out)
        }

        pub fn publish_submission(
            &mut self,
            actor_token: &str,
            submission_id: &str,
            registry: &mut LocalRegistry,
        ) -> Result<RegistrySubmission> {
            let actor = self.authenticate(actor_token)?;
            let staged_path = self.staged_path_for(submission_id)?;
            let pos = self
                .submissions
                .iter()
                .position(|s| s.id == submission_id)
                .ok_or_else(|| ExtensionError::Registry(format!("submission `{submission_id}` not found")))?;
            let sub_snapshot = self.submissions[pos].clone();
            if sub_snapshot.developer_id != actor.id && actor.role != DeveloperRole::Admin {
                return Err(ExtensionError::Security("unauthorized to publish this submission".into()));
            }
            if sub_snapshot.status != SubmissionStatus::Approved {
                return Err(ExtensionError::Security(format!(
                    "submission must be Approved before publishing (current state: `{}`)",
                    sub_snapshot.status.label()
                )));
            }

            let report = verify_package_submission(
                &staged_path,
                registry,
                Some(&sub_snapshot.developer_id),
                &self.submissions,
            )?;
            if !report.passed {
                return Err(ExtensionError::Security(format!(
                    "final publish verification failed: {}",
                    summarize_failures(&report)
                )));
            }
            if report.package_sha256 != sub_snapshot.package_sha256 {
                return Err(ExtensionError::Security("staged package SHA-256 changed after approval".into()));
            }

            let changelog = if sub_snapshot.changelog.trim().is_empty() {
                "Verified portal release"
            } else {
                sub_snapshot.changelog.as_str()
            };
            let published = registry.publish_verified_listing(
                &staged_path,
                changelog,
                sub_snapshot.verified_developer,
                Some(sub_snapshot.id.clone()),
            )?;

            let now = Utc::now().to_rfc3339();
            self.submissions[pos].validation = Some(report);
            self.submissions[pos].status = SubmissionStatus::Published;
            self.submissions[pos].updated_at = now.clone();
            self.submissions[pos].published_at = Some(now);
            self.persist_submissions()?;
            Ok(published)
        }

        pub fn list_submissions_for_developer(&self, token: &str) -> Result<Vec<PortalSubmission>> {
            let actor = self.authenticate(token)?;
            Ok(self
                .submissions
                .iter()
                .filter(|s| s.developer_id == actor.id || actor.role == DeveloperRole::Admin)
                .cloned()
                .collect())
        }

        pub fn list_review_queue(&self, admin_token: &str) -> Result<Vec<PortalSubmission>> {
            let _ = self.require_admin(admin_token)?;
            Ok(self
                .submissions
                .iter()
                .filter(|s| matches!(s.status, SubmissionStatus::Submitted | SubmissionStatus::UnderReview))
                .cloned()
                .collect())
        }

        pub fn staged_package_path(&self, submission_id: &str) -> Result<PathBuf> {
            self.staged_path_for(submission_id)
        }

        fn require_admin(&self, token: &str) -> Result<DeveloperAccount> {
            let acc = self.authenticate(token)?;
            if acc.role != DeveloperRole::Admin {
                return Err(ExtensionError::Security("reviewer administrator role required".into()));
            }
            Ok(acc)
        }

        fn staged_path_for(&self, submission_id: &str) -> Result<PathBuf> {
            let root = self
                .root_dir
                .as_ref()
                .ok_or_else(|| ExtensionError::Registry("portal directory is not configured".into()))?;
            let sub = self
                .submissions
                .iter()
                .find(|s| s.id == submission_id)
                .ok_or_else(|| ExtensionError::Registry(format!("submission `{submission_id}` not found")))?;
            confine_path(root, &sub.staged_fcex_rel)
        }

        fn ensure_extension_ownership(&self, developer_id: &str, extension_id: &str) -> Result<()> {
            if let Some(conflict) = self
                .submissions
                .iter()
                .find(|s| s.extension_id == extension_id && s.developer_id != developer_id && s.status != SubmissionStatus::Rejected)
            {
                return Err(ExtensionError::Security(format!(
                    "extension ID `{extension_id}` is already claimed by developer `{}`",
                    conflict.developer_username
                )));
            }
            Ok(())
        }

        fn create_account(
            &mut self,
            req: RegisterDeveloperRequest,
            role: DeveloperRole,
            verified: bool,
        ) -> Result<DeveloperAccount> {
            let username = req.username.trim();
            let email = req.email.trim();
            if username.len() < 3
                || username.len() > 40
                || !username.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
            {
                return Err(ExtensionError::Registry(
                    "username must be 3-40 ASCII characters (`a-z`, `0-9`, `.`, `_`, `-`)".into(),
                ));
            }
            if !email.contains('@') || email.len() < 5 {
                return Err(ExtensionError::Registry("valid developer email address is required".into()));
            }
            if req.password.len() < 8 {
                return Err(ExtensionError::Registry("password must be at least 8 characters".into()));
            }
            if self.developers.iter().any(|d| {
                d.account.username.eq_ignore_ascii_case(username)
                    || d.account.email.eq_ignore_ascii_case(email)
            }) {
                return Err(ExtensionError::Registry("username or email is already registered".into()));
            }

            let salt = random_hex_256();
            let hash = hash_password(&salt, &req.password);
            let account = DeveloperAccount {
                id: format!("dev-{}", &random_hex_256()[..12]),
                username: username.to_string(),
                display_name: if req.display_name.trim().is_empty() {
                    username.to_string()
                } else {
                    req.display_name.trim().to_string()
                },
                email: email.to_string(),
                website: req.website.filter(|w| !w.trim().is_empty()),
                role,
                verified,
                created_at: Utc::now().to_rfc3339(),
            };
            self.developers.push(StoredDeveloper {
                account: account.clone(),
                password_salt: salt,
                password_hash: hash,
            });
            self.persist_developers()?;
            Ok(account)
        }

        fn persist_developers(&self) -> Result<()> {
            let Some(dir) = &self.root_dir else {
                return Ok(());
            };
            std::fs::create_dir_all(dir)?;
            filmcraft_format::atomic_write(&dir.join(DEVELOPERS_FILE), &serde_json::to_vec_pretty(&self.developers)?)?;
            Ok(())
        }

        fn persist_sessions(&self) -> Result<()> {
            let Some(dir) = &self.root_dir else {
                return Ok(());
            };
            std::fs::create_dir_all(dir)?;
            filmcraft_format::atomic_write(&dir.join(SESSIONS_FILE), &serde_json::to_vec_pretty(&self.sessions)?)?;
            Ok(())
        }

        fn persist_submissions(&self) -> Result<()> {
            let Some(dir) = &self.root_dir else {
                return Ok(());
            };
            std::fs::create_dir_all(dir)?;
            filmcraft_format::atomic_write(&dir.join(SUBMISSIONS_FILE), &serde_json::to_vec_pretty(&self.submissions)?)?;
            Ok(())
        }
    }

    /// Runs the 8-stage verification pipeline against a packaged `.fcex` file.
    pub fn verify_package_submission(
        fcex_path: &Path,
        registry: &LocalRegistry,
        owner_id: Option<&str>,
        existing_submissions: &[PortalSubmission],
    ) -> Result<ValidationReport> {
        let mut checks = Vec::new();
        let inspected = match inspect_package(fcex_path) {
            Ok(v) => {
                checks.push(ValidationCheckResult {
                    stage: "manifest".into(),
                    status: CheckStatus::Passed,
                    message: format!("Validated manifest for `{}` v{}", v.manifest.id, v.manifest.version),
                });
                v
            }
            Err(e) => {
                checks.push(ValidationCheckResult {
                    stage: "manifest".into(),
                    status: CheckStatus::Failed,
                    message: e.to_string(),
                });
                let bytes_len = std::fs::metadata(fcex_path).map(|m| m.len()).unwrap_or(0);
                let sha = file_sha256(fcex_path).unwrap_or_default();
                return Ok(ValidationReport {
                    passed: false,
                    checked_at: Utc::now().to_rfc3339(),
                    package_sha256: sha,
                    package_bytes: bytes_len,
                    checks,
                });
            }
        };

        let manifest = &inspected.manifest;
        let entries = list_package_entries(fcex_path)?;
        let entry_map: BTreeMap<String, u64> = entries.into_iter().collect();

        checks.push(check_structure(manifest, &entry_map));
        checks.push(check_version(manifest, registry));
        checks.push(check_api_compat(manifest));
        checks.push(check_permissions(manifest));
        checks.push(check_dependencies(fcex_path, manifest, &entry_map));
        checks.push(check_integrity(fcex_path, &inspected.package_sha256, inspected.checksums_verified));
        checks.push(check_security_scan(fcex_path, manifest, &entry_map, owner_id, existing_submissions));

        let passed = checks.iter().all(|c| c.status != CheckStatus::Failed);
        Ok(ValidationReport {
            passed,
            checked_at: Utc::now().to_rfc3339(),
            package_sha256: inspected.package_sha256,
            package_bytes: inspected.total_bytes,
            checks,
        })
    }

    fn check_structure(manifest: &ExtensionManifest, entries: &BTreeMap<String, u64>) -> ValidationCheckResult {
        if !entries.contains_key("manifest.json") || !entries.contains_key("checksums.json") {
            return ValidationCheckResult {
                stage: "package_structure".into(),
                status: CheckStatus::Failed,
                message: "Package must contain both `manifest.json` and `checksums.json`".into(),
            };
        }
        if manifest.entrypoints.is_empty() {
            return ValidationCheckResult {
                stage: "package_structure".into(),
                status: CheckStatus::Failed,
                message: "Package must declare at least one platform entrypoint".into(),
            };
        }
        for ep in manifest.entrypoints.values() {
            if !entries.contains_key(ep) {
                return ValidationCheckResult {
                    stage: "package_structure".into(),
                    status: CheckStatus::Failed,
                    message: format!("Declared entrypoint `{ep}` is missing from archive"),
                };
            }
        }
        if let Some(icon) = &manifest.icon
            && !icon.starts_with("icon:")
            && !entries.contains_key(icon)
        {
            return ValidationCheckResult {
                stage: "package_structure".into(),
                status: CheckStatus::Failed,
                message: format!("Declared icon `{icon}` is missing from archive"),
            };
        }
        for shot in &manifest.screenshots {
            if !entries.contains_key(&shot.path) {
                return ValidationCheckResult {
                    stage: "package_structure".into(),
                    status: CheckStatus::Failed,
                    message: format!("Declared screenshot `{}` is missing from archive", shot.path),
                };
            }
        }
        ValidationCheckResult {
            stage: "package_structure".into(),
            status: CheckStatus::Passed,
            message: format!("Verified {} archive entries and asset references", entries.len()),
        }
    }

    fn check_version(manifest: &ExtensionManifest, registry: &LocalRegistry) -> ValidationCheckResult {
        if Version::parse(&manifest.version).is_err() {
            return ValidationCheckResult {
                stage: "version".into(),
                status: CheckStatus::Failed,
                message: format!("Version `{}` is not valid SemVer", manifest.version),
            };
        }
        if let Some(existing) = registry.find(&manifest.id)
            && !is_newer_version(&existing.manifest.version, &manifest.version)
        {
            return ValidationCheckResult {
                stage: "version".into(),
                status: CheckStatus::Failed,
                message: format!(
                    "Submitted version {} must be strictly newer than published version {}",
                    manifest.version, existing.manifest.version
                ),
            };
        }
        ValidationCheckResult {
            stage: "version".into(),
            status: CheckStatus::Passed,
            message: format!("SemVer `{}` approved for release", manifest.version),
        }
    }

    fn check_api_compat(manifest: &ExtensionManifest) -> ValidationCheckResult {
        match check_compatibility(
            EXTENSION_API_VERSION,
            &manifest.api_version.min,
            manifest.api_version.max.as_deref(),
        ) {
            Ok(()) => ValidationCheckResult {
                stage: "compatibility".into(),
                status: CheckStatus::Passed,
                message: format!("Compatible with Extension API v{EXTENSION_API_VERSION}"),
            },
            Err(e) => ValidationCheckResult {
                stage: "compatibility".into(),
                status: CheckStatus::Failed,
                message: e.to_string(),
            },
        }
    }

    fn check_permissions(manifest: &ExtensionManifest) -> ValidationCheckResult {
        let mut seen = HashSet::new();
        for p in &manifest.permissions {
            if !seen.insert(p.clone()) {
                return ValidationCheckResult {
                    stage: "permissions".into(),
                    status: CheckStatus::Failed,
                    message: format!("Duplicate permission `{}` declared in manifest", p.key()),
                };
            }
            if let Permission::NetworkAccess { hosts } = p
                && hosts.iter().any(|h| h.trim().is_empty() || h.contains('*'))
            {
                return ValidationCheckResult {
                    stage: "permissions".into(),
                    status: CheckStatus::Failed,
                    message: "Wildcard or empty hostnames in NetworkAccess permission are prohibited".into(),
                };
            }
            if let Permission::ProcessSpawn { binaries } = p
                && binaries.iter().any(|b| b.trim().is_empty() || b.contains('*') || b.contains('/') || b.contains('\\'))
            {
                return ValidationCheckResult {
                    stage: "permissions".into(),
                    status: CheckStatus::Failed,
                    message: "ProcessSpawn entries must name exact executable filenames without wildcards or paths".into(),
                };
            }
        }
        let elevated: Vec<&str> = manifest
            .permissions
            .iter()
            .filter(|p| matches!(p.risk(), PermissionRisk::High))
            .map(|p| p.key())
            .collect();
        if elevated.is_empty() {
            ValidationCheckResult {
                stage: "permissions".into(),
                status: CheckStatus::Passed,
                message: format!("{} standard permissions declared cleanly", manifest.permissions.len()),
            }
        } else {
            ValidationCheckResult {
                stage: "permissions".into(),
                status: CheckStatus::Warning,
                message: format!("High-risk permissions require reviewer inspection: {}", elevated.join(", ")),
            }
        }
    }

    fn check_dependencies(
        fcex_path: &Path,
        manifest: &ExtensionManifest,
        entries: &BTreeMap<String, u64>,
    ) -> ValidationCheckResult {
        let mut warnings = Vec::new();
        for (target, ep) in &manifest.entrypoints {
            let size = entries.get(ep).copied().unwrap_or(0);
            if size == 0 {
                return ValidationCheckResult {
                    stage: "dependencies".into(),
                    status: CheckStatus::Failed,
                    message: format!("Entrypoint `{ep}` for `{target}` is empty (0 bytes)"),
                };
            }
            if let Ok(head) = read_package_entry(fcex_path, ep, 64) {
                let recognized = head.starts_with(b"MZ")
                    || head.starts_with(b"\x7fELF")
                    || head.starts_with(b"#!")
                    || head.starts_with(b"\xcf\xfa\xed\xfe")
                    || head.starts_with(b"\xfe\xed\xfa\xcf")
                    || head.starts_with(b"\xca\xfe\xba\xbe");
                if !recognized {
                    warnings.push(format!("`{ep}` does not begin with standard executable header"));
                }
            }
        }
        if warnings.is_empty() {
            ValidationCheckResult {
                stage: "dependencies".into(),
                status: CheckStatus::Passed,
                message: "All declared entrypoints and runtime binaries present and valid".into(),
            }
        } else {
            ValidationCheckResult {
                stage: "dependencies".into(),
                status: CheckStatus::Warning,
                message: warnings.join("; "),
            }
        }
    }

    fn check_integrity(fcex_path: &Path, expected_sha256: &str, checksums_verified: bool) -> ValidationCheckResult {
        if !checksums_verified {
            return ValidationCheckResult {
                stage: "integrity".into(),
                status: CheckStatus::Failed,
                message: "checksums.json integrity verification failed".into(),
            };
        }
        match file_sha256(fcex_path) {
            Ok(actual) if actual == expected_sha256 => ValidationCheckResult {
                stage: "integrity".into(),
                status: CheckStatus::Passed,
                message: format!("SHA-256 verified ({})", &actual[..16]),
            },
            Ok(_) => ValidationCheckResult {
                stage: "integrity".into(),
                status: CheckStatus::Failed,
                message: "Package file SHA-256 mismatch".into(),
            },
            Err(e) => ValidationCheckResult {
                stage: "integrity".into(),
                status: CheckStatus::Failed,
                message: e.to_string(),
            },
        }
    }

    fn check_security_scan(
        fcex_path: &Path,
        manifest: &ExtensionManifest,
        entries: &BTreeMap<String, u64>,
        owner_id: Option<&str>,
        existing_submissions: &[PortalSubmission],
    ) -> ValidationCheckResult {
        if let Some(uid) = owner_id
            && existing_submissions
                .iter()
                .any(|s| s.extension_id == manifest.id && s.developer_id != uid && s.status != SubmissionStatus::Rejected)
        {
            return ValidationCheckResult {
                stage: "security_scan".into(),
                status: CheckStatus::Failed,
                message: format!("Extension ID `{}` belongs to another developer", manifest.id),
            };
        }

        for url_opt in [&manifest.homepage, &manifest.repository] {
            if let Some(u) = url_opt
                && u.starts_with("http://")
                && !u.starts_with("http://localhost")
                && !u.starts_with("http://127.0.0.1")
            {
                return ValidationCheckResult {
                    stage: "security_scan".into(),
                    status: CheckStatus::Failed,
                    message: format!("Insecure plaintext HTTP URL `{u}` is not permitted; use HTTPS"),
                };
            }
        }

        for path in entries.keys() {
            if !is_safe_relative_path(path) {
                return ValidationCheckResult {
                    stage: "security_scan".into(),
                    status: CheckStatus::Failed,
                    message: format!("Unsafe archive path `{path}` rejected"),
                };
            }
            if is_script_entry(path)
                && let Ok(raw) = read_package_entry(fcex_path, path, MAX_PACKAGE_UNCOMPRESSED_BYTES.min(512 * 1024))
                && let Ok(text) = std::str::from_utf8(&raw)
            {
                let lower = text.to_ascii_lowercase();
                if lower.contains("curl ") && lower.contains("| sh")
                    || lower.contains("powershell -enc")
                    || lower.contains("invoke-expression")
                {
                    return ValidationCheckResult {
                        stage: "security_scan".into(),
                        status: CheckStatus::Failed,
                        message: format!("Suspicious remote execution pattern detected in `{path}`"),
                    };
                }
            }
        }

        ValidationCheckResult {
            stage: "security_scan".into(),
            status: CheckStatus::Passed,
            message: "No unsafe paths, insecure transport URLs, or blocked script patterns detected".into(),
        }
    }

    fn is_script_entry(path: &str) -> bool {
        let lower = path.to_ascii_lowercase();
        lower.ends_with(".ps1")
            || lower.ends_with(".sh")
            || lower.ends_with(".bat")
            || lower.ends_with(".cmd")
            || lower.ends_with(".py")
            || lower.ends_with(".js")
    }

    fn summarize_failures(report: &ValidationReport) -> String {
        let reasons: Vec<String> = report
            .checks
            .iter()
            .filter(|c| c.status == CheckStatus::Failed)
            .map(|c| format!("{}: {}", c.stage, c.message))
            .collect();
        if reasons.is_empty() {
            "validation checks failed".into()
        } else {
            reasons.join(" | ")
        }
    }

    fn hash_password(salt: &str, password: &str) -> String {
        let mut digest = Sha256::new();
        digest.update(salt.as_bytes());
        digest.update(b":");
        digest.update(password.as_bytes());
        let mut block = digest.finalize();
        for round in 0..PBKDF_ROUNDS {
            let mut step = Sha256::new();
            step.update(block);
            step.update(salt.as_bytes());
            step.update((round as u32).to_le_bytes());
            block = step.finalize();
        }
        hex_encode(&block)
    }

    fn random_hex_256() -> String {
        let mut hasher = Sha256::new();
        hasher.update(Utc::now().timestamp_nanos_opt().unwrap_or(0).to_le_bytes());
        hasher.update(NONCE_COUNTER.fetch_add(1, Ordering::Relaxed).to_le_bytes());
        for _ in 0..4 {
            let mut h = RandomState::new().build_hasher();
            h.write_u64(NONCE_COUNTER.fetch_add(1, Ordering::Relaxed));
            hasher.update(h.finish().to_le_bytes());
        }
        hex_encode(&hasher.finalize())
    }

    fn hex_encode(bytes: &[u8]) -> String {
        let mut out = String::with_capacity(bytes.len() * 2);
        for b in bytes {
            out.push_str(&format!("{b:02x}"));
        }
        out
    }

    fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
        if a.len() != b.len() {
            return false;
        }
        let mut diff = 0u8;
        for (&x, &y) in a.iter().zip(b.iter()) {
            diff |= x ^ y;
        }
        diff == 0
    }
}

#[cfg(target_arch = "wasm32")]
mod native {
    use std::path::{Path, PathBuf};

    use super::{
        AuthSession, DeveloperAccount, DraftMetadata, PortalSubmission, RegisterDeveloperRequest,
        ValidationReport,
    };
    use crate::error::{ExtensionError, Result};
    use crate::registry::{LocalRegistry, RegistrySubmission};

    #[derive(Default)]
    pub struct PortalStore;

    impl PortalStore {
        pub fn set_dir(&mut self, _: &Path) {}
        pub fn portal_dir(&self) -> Option<&Path> { None }
        pub fn reload(&mut self) {}
        pub fn register_developer(&mut self, _: RegisterDeveloperRequest) -> Result<DeveloperAccount> {
            Err(ExtensionError::Registry("developer portal is not available on wasm32".into()))
        }
        pub fn ensure_bootstrap_admin(&mut self, _: &str, _: &str, _: &str) -> Result<DeveloperAccount> {
            Err(ExtensionError::Registry("developer portal is not available on wasm32".into()))
        }
        pub fn login(&mut self, _: &str, _: &str) -> Result<AuthSession> {
            Err(ExtensionError::Registry("developer portal is not available on wasm32".into()))
        }
        pub fn authenticate(&self, _: &str) -> Result<DeveloperAccount> {
            Err(ExtensionError::Registry("developer portal is not available on wasm32".into()))
        }
        pub fn create_or_update_draft(
            &mut self,
            _: &str,
            _: &[u8],
            _: DraftMetadata,
            _: &LocalRegistry,
        ) -> Result<PortalSubmission> {
            Err(ExtensionError::Registry("developer portal is not available on wasm32".into()))
        }
        pub fn submit_for_review(&mut self, _: &str, _: &str, _: &LocalRegistry) -> Result<PortalSubmission> {
            Err(ExtensionError::Registry("developer portal is not available on wasm32".into()))
        }
        pub fn begin_review(&mut self, _: &str, _: &str) -> Result<PortalSubmission> {
            Err(ExtensionError::Registry("developer portal is not available on wasm32".into()))
        }
        pub fn approve_submission(
            &mut self,
            _: &str,
            _: &str,
            _: bool,
            _: &LocalRegistry,
        ) -> Result<PortalSubmission> {
            Err(ExtensionError::Registry("developer portal is not available on wasm32".into()))
        }
        pub fn reject_submission(&mut self, _: &str, _: &str, _: &str) -> Result<PortalSubmission> {
            Err(ExtensionError::Registry("developer portal is not available on wasm32".into()))
        }
        pub fn publish_submission(
            &mut self,
            _: &str,
            _: &str,
            _: &mut LocalRegistry,
        ) -> Result<RegistrySubmission> {
            Err(ExtensionError::Registry("developer portal is not available on wasm32".into()))
        }
        pub fn list_submissions_for_developer(&self, _: &str) -> Result<Vec<PortalSubmission>> {
            Ok(Vec::new())
        }
        pub fn list_review_queue(&self, _: &str) -> Result<Vec<PortalSubmission>> {
            Ok(Vec::new())
        }
        pub fn staged_package_path(&self, _: &str) -> Result<PathBuf> {
            Err(ExtensionError::Registry("developer portal is not available on wasm32".into()))
        }
    }

    pub fn verify_package_submission(
        _: &Path,
        _: &LocalRegistry,
        _: Option<&str>,
        _: &[PortalSubmission],
    ) -> Result<ValidationReport> {
        Err(ExtensionError::Registry("package verification is not available on wasm32".into()))
    }
}

pub use native::{PortalStore, verify_package_submission};

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use std::path::Path;

    use filmcraft_extension_api::{
        ApiRange, DeveloperInfo, ExtensionCategory, ExtensionManifest, Permission,
    };

    use super::*;
    use crate::package::pack_extension;
    use crate::registry::LocalRegistry;

    fn pack_test_ext(dir: &Path, id: &str, version: &str, hp: Option<&str>) -> Vec<u8> {
        let src = dir.join(format!("src-{id}-{version}"));
        std::fs::create_dir_all(&src).unwrap();
        let entry = if cfg!(windows) { "ext.exe" } else { "ext" };
        std::fs::write(src.join(entry), b"MZ\x90\x00stub").unwrap();
        let manifest = ExtensionManifest {
            schema_version: 1,
            id: id.into(),
            name: "Portal Sample".into(),
            version: version.into(),
            description: "Official portal workflow test package".into(),
            features: vec!["Fast workflow".into()],
            developer: DeveloperInfo { name: "Test Author".into(), url: None, email: None, verified: false },
            categories: vec![ExtensionCategory::Utility],
            api_version: ApiRange { min: "1.0.0".into(), max: None },
            icon: None,
            screenshots: Vec::new(),
            entrypoints: [(std::env::consts::OS.into(), entry.into())].into_iter().collect(),
            args: Vec::new(),
            permissions: vec![Permission::UiPanel],
            panels: Vec::new(),
            commands: Vec::new(),
            settings: Vec::new(),
            license: "MIT".into(),
            homepage: hp.map(ToOwned::to_owned),
            repository: None,
        };
        std::fs::write(src.join("manifest.json"), serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();
        let pkg = dir.join(format!("{id}-{version}.fcex"));
        pack_extension(&src, &pkg).unwrap();
        std::fs::read(pkg).unwrap()
    }

    #[test]
    fn full_portal_auth_review_rejection_and_approval_enforced() {
        let tmp = tempfile::tempdir().unwrap();
        let mut reg = LocalRegistry::default();
        reg.set_dir(tmp.path());
        let mut portal = PortalStore::default();
        portal.set_dir(tmp.path());

        let admin = portal
            .ensure_bootstrap_admin("admin", "admin@filmcraft.app", "adminpass123")
            .unwrap();
        assert_eq!(admin.role, DeveloperRole::Admin);
        let admin_sess = portal.login("admin", "adminpass123").unwrap();

        let dev = portal
            .register_developer(RegisterDeveloperRequest {
                username: "alice".into(),
                display_name: "Alice Dev".into(),
                email: "alice@example.com".into(),
                website: Some("https://example.com".into()),
                password: "password123".into(),
            })
            .unwrap();
        assert_eq!(dev.role, DeveloperRole::Developer);
        let dev_sess = portal.login("alice", "password123").unwrap();

        // Unauthenticated draft fails.
        let bytes = pack_test_ext(tmp.path(), "com.alice.sample", "1.0.0", Some("https://example.com"));
        assert!(portal.create_or_update_draft("bad-token", &bytes, DraftMetadata::default(), &reg).is_err());

        // Plaintext HTTP homepage fails automated security scan upon submit_for_review.
        let bad_bytes = pack_test_ext(tmp.path(), "com.alice.badurl", "1.0.0", Some("http://insecure.example.com"));
        let bad_draft = portal
            .create_or_update_draft(&dev_sess.token, &bad_bytes, DraftMetadata::default(), &reg)
            .unwrap();
        assert!(portal.submit_for_review(&dev_sess.token, &bad_draft.id, &reg).is_err());
        assert!(reg.find("com.alice.badurl").is_none());

        // Valid draft cannot bypass approval to publish.
        let draft = portal
            .create_or_update_draft(&dev_sess.token, &bytes, DraftMetadata {
                changelog: "Initial portal upload".into(),
                ..DraftMetadata::default()
            }, &reg)
            .unwrap();
        assert_eq!(draft.status, SubmissionStatus::Draft);
        assert!(portal.publish_submission(&dev_sess.token, &draft.id, &mut reg).is_err());

        let submitted = portal.submit_for_review(&dev_sess.token, &draft.id, &reg).unwrap();
        assert_eq!(submitted.status, SubmissionStatus::Submitted);
        // Non-admin cannot approve or begin review.
        assert!(portal.approve_submission(&dev_sess.token, &draft.id, true, &reg).is_err());
        // Still NOT in public catalog before approval + publish.
        assert!(reg.find("com.alice.sample").is_none());

        // Admin rejects first with explicit reason.
        let under_review = portal.begin_review(&admin_sess.token, &draft.id).unwrap();
        assert_eq!(under_review.status, SubmissionStatus::UnderReview);
        let rejected = portal
            .reject_submission(&admin_sess.token, &draft.id, "Please add screenshots")
            .unwrap();
        assert_eq!(rejected.status, SubmissionStatus::Rejected);
        assert_eq!(rejected.rejection_reason.as_deref(), Some("Please add screenshots"));
        assert!(portal.publish_submission(&dev_sess.token, &draft.id, &mut reg).is_err());
        assert!(reg.find("com.alice.sample").is_none());

        // Developer resubmits -> Admin approves -> Developer publishes -> Now visible in registry!
        portal.submit_for_review(&dev_sess.token, &draft.id, &reg).unwrap();
        let approved = portal.approve_submission(&admin_sess.token, &draft.id, true, &reg).unwrap();
        assert_eq!(approved.status, SubmissionStatus::Approved);
        let pub_sub = portal.publish_submission(&dev_sess.token, &draft.id, &mut reg).unwrap();
        assert_eq!(pub_sub.extension_id, "com.alice.sample");
        let listed = reg.find("com.alice.sample").expect("published listing must now appear");
        assert!(listed.verified_publisher);
    }
}
