//! Local extension registry and marketplace catalog (`registry.json`, likes, reviews, reports).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use chrono::Utc;
use filmcraft_extension_api::{
    EXTENSION_API_VERSION, ExtensionCategory, ExtensionManifest, check_compatibility,
};
use semver::Version;
use serde::{Deserialize, Serialize};

use crate::error::{ExtensionError, Result};
use crate::package::{file_sha256, inspect_package};
use crate::policy::confine_path;

const CATALOG_FILE: &str = "registry.json";
const LIKES_FILE: &str = "likes.json";
const REVIEWS_FILE: &str = "reviews.json";
const REPORTS_FILE: &str = "reports.json";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ListingStatus {
    Draft,
    Submitted,
    UnderReview,
    Approved,
    Rejected,
    #[default]
    Published,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MarketplaceSort {
    #[default]
    MostPopular,
    MostDownloaded,
    MostLiked,
    RecentlyUpdated,
    NewReleases,
}

impl MarketplaceSort {
    pub const ALL: [MarketplaceSort; 5] = [
        Self::MostPopular,
        Self::MostDownloaded,
        Self::MostLiked,
        Self::RecentlyUpdated,
        Self::NewReleases,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::MostPopular => "Most Popular",
            Self::MostDownloaded => "Most Downloaded",
            Self::MostLiked => "Most Liked",
            Self::RecentlyUpdated => "Recently Updated",
            Self::NewReleases => "New Releases",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegistryListing {
    pub manifest: ExtensionManifest,
    pub package_rel_path: String,
    pub package_sha256: String,
    pub package_bytes: u64,
    pub published_at: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub downloads: u64,
    #[serde(default)]
    pub likes: u64,
    #[serde(default)]
    pub rating_avg: f32,
    #[serde(default)]
    pub rating_count: u32,
    #[serde(default)]
    pub verified_publisher: bool,
    #[serde(default)]
    pub changelog: String,
    #[serde(default)]
    pub status: ListingStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submission_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketplacePage {
    pub total: usize,
    pub offset: usize,
    pub limit: usize,
    pub has_more: bool,
    pub listings: Vec<RegistryListing>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegistryCatalog {
    pub schema_version: u32,
    pub updated_at: String,
    #[serde(default)]
    pub listings: Vec<RegistryListing>,
}

impl Default for RegistryCatalog {
    fn default() -> Self {
        Self { schema_version: 1, updated_at: Utc::now().to_rfc3339(), listings: Vec::new() }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionReview {
    pub id: String,
    pub extension_id: String,
    pub author: String,
    pub rating: u8,
    pub title: String,
    pub body: String,
    pub created_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegistryReport {
    pub id: String,
    pub extension_id: String,
    pub reason: String,
    pub details: String,
    pub reporter: String,
    pub created_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegistrySubmission {
    pub extension_id: String,
    pub version: String,
    pub package_path: PathBuf,
    pub sha256: String,
}

/// Functional local extension marketplace registry backed by real verified `.fcex` packages.
#[derive(Default)]
pub struct LocalRegistry {
    root_dir: Option<PathBuf>,
    catalog: RegistryCatalog,
    liked_ids: BTreeSet<String>,
    reviews: Vec<ExtensionReview>,
    reports: Vec<RegistryReport>,
}

impl LocalRegistry {
    pub fn set_dir(&mut self, data_dir: &Path) {
        self.root_dir = Some(data_dir.join("registry"));
        self.reload();
    }

    pub fn registry_dir(&self) -> Option<&Path> {
        self.root_dir.as_deref()
    }

    pub fn reload(&mut self) {
        self.catalog = RegistryCatalog::default();
        self.liked_ids.clear();
        self.reviews.clear();
        self.reports.clear();

        let Some(dir) = &self.root_dir else {
            return;
        };
        if let Ok(bytes) = std::fs::read(dir.join(CATALOG_FILE))
            && let Ok(parsed) = serde_json::from_slice::<RegistryCatalog>(&bytes)
        {
            self.catalog = parsed;
        }
        if let Ok(bytes) = std::fs::read(dir.join(LIKES_FILE))
            && let Ok(parsed) = serde_json::from_slice::<BTreeSet<String>>(&bytes)
        {
            self.liked_ids = parsed;
        }
        if let Ok(bytes) = std::fs::read(dir.join(REVIEWS_FILE))
            && let Ok(parsed) = serde_json::from_slice::<Vec<ExtensionReview>>(&bytes)
        {
            self.reviews = parsed;
        }
        if let Ok(bytes) = std::fs::read(dir.join(REPORTS_FILE))
            && let Ok(parsed) = serde_json::from_slice::<Vec<RegistryReport>>(&bytes)
        {
            self.reports = parsed;
        }
        self.recompute_ratings();
    }

    /// Scans bundled/official `.fcex` seed packages and registers any newer verified releases.
    pub fn seed_from_dir(&mut self, packages_dir: &Path) -> Result<usize> {
        if !packages_dir.is_dir() {
            return Ok(0);
        }
        let mut added = 0;
        let entries = std::fs::read_dir(packages_dir)?;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("fcex")
                && let Ok(inspected) = inspect_package(&path)
                && inspected.checksums_verified
            {
                let should_insert = match self.find(&inspected.manifest.id) {
                    None => true,
                    Some(existing) => {
                        is_newer_version(&existing.manifest.version, &inspected.manifest.version)
                            || (existing.manifest.version == inspected.manifest.version
                                && existing.package_sha256 != inspected.package_sha256)
                    }
                };
                if should_insert
                    && self
                        .publish_verified_listing(&path, "Initial registry release", true, None)
                        .is_ok()
                {
                    added += 1;
                }
            }
        }
        Ok(added)
    }

    pub fn listings(&self) -> Vec<&RegistryListing> {
        self.catalog
            .listings
            .iter()
            .filter(|l| l.status == ListingStatus::Published)
            .collect()
    }

    pub fn find(&self, id: &str) -> Option<&RegistryListing> {
        self.catalog
            .listings
            .iter()
            .find(|l| l.manifest.id == id && l.status == ListingStatus::Published)
    }

    pub fn is_liked(&self, id: &str) -> bool {
        self.liked_ids.contains(id)
    }

    pub fn liked_ids(&self) -> &BTreeSet<String> {
        &self.liked_ids
    }

    pub fn toggle_like(&mut self, id: &str) -> Result<(bool, u64)> {
        let Some(pos) = self
            .catalog
            .listings
            .iter()
            .position(|l| l.manifest.id == id && l.status == ListingStatus::Published)
        else {
            return Err(ExtensionError::Registry(format!("extension `{id}` is not published in registry")));
        };
        let now_liked = if self.liked_ids.contains(id) {
            self.liked_ids.remove(id);
            self.catalog.listings[pos].likes = self.catalog.listings[pos].likes.saturating_sub(1);
            false
        } else {
            self.liked_ids.insert(id.to_string());
            self.catalog.listings[pos].likes = self.catalog.listings[pos].likes.saturating_add(1);
            true
        };
        let likes = self.catalog.listings[pos].likes;
        self.persist_likes()?;
        self.persist_catalog()?;
        Ok((now_liked, likes))
    }

    pub fn search(&self, query: &str, category: Option<ExtensionCategory>) -> Vec<&RegistryListing> {
        let q = query.trim().to_ascii_lowercase();
        self.catalog
            .listings
            .iter()
            .filter(|l| l.status == ListingStatus::Published)
            .filter(|l| category.is_none_or(|c| l.manifest.categories.contains(&c)))
            .filter(|l| {
                if q.is_empty() {
                    return true;
                }
                l.manifest.id.to_ascii_lowercase().contains(&q)
                    || l.manifest.name.to_ascii_lowercase().contains(&q)
                    || l.manifest.description.to_ascii_lowercase().contains(&q)
                    || l.manifest.developer.name.to_ascii_lowercase().contains(&q)
                    || l.manifest.categories.iter().any(|c| c.label().to_ascii_lowercase().contains(&q))
            })
            .collect()
    }

    pub fn query(
        &self,
        query: &str,
        category: Option<ExtensionCategory>,
        sort: MarketplaceSort,
        offset: usize,
        limit: usize,
    ) -> MarketplacePage {
        let mut filtered: Vec<RegistryListing> = self.search(query, category).into_iter().cloned().collect();
        filtered.sort_by(|a, b| compare_listings(a, b, sort));
        let total = filtered.len();
        let page_limit = limit.clamp(1, 200);
        let start = offset.min(total);
        let end = start.saturating_add(page_limit).min(total);
        MarketplacePage {
            total,
            offset: start,
            limit: page_limit,
            has_more: end < total,
            listings: filtered[start..end].to_vec(),
        }
    }

    pub fn check_update(&self, id: &str, installed_version: &str) -> Option<&RegistryListing> {
        let listing = self.find(id)?;
        if is_newer_version(installed_version, &listing.manifest.version)
            && check_compatibility(
                EXTENSION_API_VERSION,
                &listing.manifest.api_version.min,
                listing.manifest.api_version.max.as_deref(),
            )
            .is_ok()
        {
            Some(listing)
        } else {
            None
        }
    }

    pub fn package_path(&self, listing: &RegistryListing) -> Result<PathBuf> {
        let root = self
            .root_dir
            .as_ref()
            .ok_or_else(|| ExtensionError::Registry("registry directory is not configured".into()))?;
        confine_path(root, &listing.package_rel_path)
    }

    /// Inserts a verified `.fcex` package (approved by the Developer Portal or trusted seed) into
    /// the published marketplace catalog.
    pub(crate) fn publish_verified_listing(
        &mut self,
        fcex_path: &Path,
        changelog: &str,
        verified_publisher: bool,
        submission_id: Option<String>,
    ) -> Result<RegistrySubmission> {
        let root = self
            .root_dir
            .as_ref()
            .ok_or_else(|| ExtensionError::Registry("registry directory is not configured".into()))?
            .clone();
        let inspected = inspect_package(fcex_path)?;
        if !inspected.checksums_verified {
            return Err(ExtensionError::Security("package is missing checksums.json integrity manifest".into()));
        }
        check_compatibility(
            EXTENSION_API_VERSION,
            &inspected.manifest.api_version.min,
            inspected.manifest.api_version.max.as_deref(),
        )?;

        let packages_dir = root.join("packages");
        std::fs::create_dir_all(&packages_dir)?;
        let rel = format!("packages/{}-{}.fcex", inspected.manifest.id, inspected.manifest.version);
        let dest = confine_path(&root, &rel)?;
        if fcex_path != dest {
            std::fs::copy(fcex_path, &dest)?;
        }
        let sha256 = file_sha256(&dest)?;
        if sha256 != inspected.package_sha256 {
            return Err(ExtensionError::Security("copied registry package hash verification failed".into()));
        }

        let now = Utc::now().to_rfc3339();
        let meta = std::fs::metadata(&dest)?;
        let existing = self.find(&inspected.manifest.id).cloned();
        let created_at = existing
            .as_ref()
            .map(|l| if l.created_at.is_empty() { l.published_at.clone() } else { l.created_at.clone() })
            .unwrap_or_else(|| now.clone());
        let new_listing = RegistryListing {
            manifest: inspected.manifest.clone(),
            package_rel_path: rel,
            package_sha256: sha256.clone(),
            package_bytes: meta.len(),
            published_at: now.clone(),
            created_at,
            downloads: existing.as_ref().map(|l| l.downloads).unwrap_or(0),
            likes: existing.as_ref().map(|l| l.likes).unwrap_or(0),
            rating_avg: 0.0,
            rating_count: 0,
            verified_publisher,
            changelog: changelog.trim().to_string(),
            status: ListingStatus::Published,
            submission_id,
            remote_url: None,
        };

        if let Some(pos) = self.catalog.listings.iter().position(|l| l.manifest.id == inspected.manifest.id) {
            self.catalog.listings[pos] = new_listing;
        } else {
            self.catalog.listings.push(new_listing);
        }
        self.catalog.updated_at = now;
        self.recompute_ratings();
        self.persist_catalog()?;

        Ok(RegistrySubmission {
            extension_id: inspected.manifest.id,
            version: inspected.manifest.version,
            package_path: dest,
            sha256,
        })
    }

    /// Exports a catalog JSON document containing strictly published extensions.
    pub fn export_public_catalog_json(&self) -> Result<String> {
        let public = RegistryCatalog {
            schema_version: self.catalog.schema_version,
            updated_at: self.catalog.updated_at.clone(),
            listings: self
                .catalog
                .listings
                .iter()
                .filter(|l| l.status == ListingStatus::Published)
                .cloned()
                .collect(),
        };
        Ok(serde_json::to_string_pretty(&public)?)
    }

    pub fn record_download(&mut self, id: &str) -> Result<()> {
        if let Some(listing) = self
            .catalog
            .listings
            .iter_mut()
            .find(|l| l.manifest.id == id && l.status == ListingStatus::Published)
        {
            listing.downloads = listing.downloads.saturating_add(1);
            self.persist_catalog()?;
        }
        Ok(())
    }

    pub fn add_review(
        &mut self,
        extension_id: &str,
        author: &str,
        rating: u8,
        title: &str,
        body: &str,
    ) -> Result<ExtensionReview> {
        if !(1..=5).contains(&rating) {
            return Err(ExtensionError::Registry("rating must be between 1 and 5 stars".into()));
        }
        if self.find(extension_id).is_none() {
            return Err(ExtensionError::Registry(format!("extension `{extension_id}` is not in registry")));
        }
        let author_clean = if author.trim().is_empty() { "FilmCraft User" } else { author.trim() };
        let review = ExtensionReview {
            id: format!("rev-{}", Utc::now().timestamp_millis()),
            extension_id: extension_id.to_string(),
            author: author_clean.to_string(),
            rating,
            title: title.trim().to_string(),
            body: body.trim().to_string(),
            created_at: Utc::now().to_rfc3339(),
        };
        self.reviews.push(review.clone());
        self.recompute_ratings();
        self.persist_reviews()?;
        self.persist_catalog()?;
        Ok(review)
    }

    pub fn reviews_for(&self, extension_id: &str) -> Vec<&ExtensionReview> {
        self.reviews.iter().filter(|r| r.extension_id == extension_id).collect()
    }

    pub fn report_extension(
        &mut self,
        extension_id: &str,
        reason: &str,
        details: &str,
        reporter: &str,
    ) -> Result<RegistryReport> {
        if reason.trim().is_empty() {
            return Err(ExtensionError::Registry("report reason cannot be empty".into()));
        }
        let report = RegistryReport {
            id: format!("rep-{}", Utc::now().timestamp_millis()),
            extension_id: extension_id.to_string(),
            reason: reason.trim().to_string(),
            details: details.trim().to_string(),
            reporter: if reporter.trim().is_empty() { "Anonymous".into() } else { reporter.trim().into() },
            created_at: Utc::now().to_rfc3339(),
        };
        self.reports.push(report.clone());
        self.persist_reports()?;
        Ok(report)
    }

    pub fn reports(&self) -> &[RegistryReport] {
        &self.reports
    }

    /// Merges published listings from an external JSON registry catalog snapshot without accepting
    /// unapproved or invalid entries.
    pub fn import_remote_catalog_json(&mut self, json_str: &str) -> Result<usize> {
        let remote: RegistryCatalog = serde_json::from_str(json_str)?;
        let mut count = 0;
        for listing in remote.listings {
            if listing.status != ListingStatus::Published || listing.manifest.validate().is_err() {
                continue;
            }
            if let Some(pos) = self.catalog.listings.iter().position(|l| l.manifest.id == listing.manifest.id) {
                if is_newer_version(&self.catalog.listings[pos].manifest.version, &listing.manifest.version) {
                    self.catalog.listings[pos] = listing;
                    count += 1;
                }
            } else {
                self.catalog.listings.push(listing);
                count += 1;
            }
        }
        self.recompute_ratings();
        self.persist_catalog()?;
        Ok(count)
    }

    fn recompute_ratings(&mut self) {
        for listing in &mut self.catalog.listings {
            let matching: Vec<&ExtensionReview> =
                self.reviews.iter().filter(|r| r.extension_id == listing.manifest.id).collect();
            listing.rating_count = matching.len() as u32;
            listing.rating_avg = if matching.is_empty() {
                0.0
            } else {
                let sum: u32 = matching.iter().map(|r| u32::from(r.rating)).sum();
                sum as f32 / matching.len() as f32
            };
        }
    }

    fn persist_catalog(&self) -> Result<()> {
        let Some(dir) = &self.root_dir else {
            return Ok(());
        };
        std::fs::create_dir_all(dir)?;
        filmcraft_format::atomic_write(&dir.join(CATALOG_FILE), &serde_json::to_vec_pretty(&self.catalog)?)?;
        Ok(())
    }

    fn persist_likes(&self) -> Result<()> {
        let Some(dir) = &self.root_dir else {
            return Ok(());
        };
        std::fs::create_dir_all(dir)?;
        filmcraft_format::atomic_write(&dir.join(LIKES_FILE), &serde_json::to_vec_pretty(&self.liked_ids)?)?;
        Ok(())
    }

    fn persist_reviews(&self) -> Result<()> {
        let Some(dir) = &self.root_dir else {
            return Ok(());
        };
        std::fs::create_dir_all(dir)?;
        filmcraft_format::atomic_write(&dir.join(REVIEWS_FILE), &serde_json::to_vec_pretty(&self.reviews)?)?;
        Ok(())
    }

    fn persist_reports(&self) -> Result<()> {
        let Some(dir) = &self.root_dir else {
            return Ok(());
        };
        std::fs::create_dir_all(dir)?;
        filmcraft_format::atomic_write(&dir.join(REPORTS_FILE), &serde_json::to_vec_pretty(&self.reports)?)?;
        Ok(())
    }
}

fn popularity_score(l: &RegistryListing) -> u64 {
    let rating_bonus = (l.rating_avg * f32::from(l.rating_count.min(100) as u16)) as u64;
    l.downloads
        .saturating_mul(3)
        .saturating_add(l.likes.saturating_mul(5))
        .saturating_add(u64::from(l.rating_count).saturating_mul(4))
        .saturating_add(rating_bonus)
}

fn release_timestamp(l: &RegistryListing) -> &str {
    if l.created_at.is_empty() {
        l.published_at.as_str()
    } else {
        l.created_at.as_str()
    }
}

fn compare_listings(a: &RegistryListing, b: &RegistryListing, sort: MarketplaceSort) -> std::cmp::Ordering {
    match sort {
        MarketplaceSort::MostPopular => popularity_score(b)
            .cmp(&popularity_score(a))
            .then_with(|| b.downloads.cmp(&a.downloads))
            .then_with(|| b.likes.cmp(&a.likes))
            .then_with(|| b.published_at.cmp(&a.published_at))
            .then_with(|| a.manifest.id.cmp(&b.manifest.id)),
        MarketplaceSort::MostDownloaded => b
            .downloads
            .cmp(&a.downloads)
            .then_with(|| b.likes.cmp(&a.likes))
            .then_with(|| a.manifest.id.cmp(&b.manifest.id)),
        MarketplaceSort::MostLiked => b
            .likes
            .cmp(&a.likes)
            .then_with(|| b.downloads.cmp(&a.downloads))
            .then_with(|| a.manifest.id.cmp(&b.manifest.id)),
        MarketplaceSort::RecentlyUpdated => b
            .published_at
            .cmp(&a.published_at)
            .then_with(|| b.downloads.cmp(&a.downloads))
            .then_with(|| a.manifest.id.cmp(&b.manifest.id)),
        MarketplaceSort::NewReleases => release_timestamp(b)
            .cmp(release_timestamp(a))
            .then_with(|| b.downloads.cmp(&a.downloads))
            .then_with(|| a.manifest.id.cmp(&b.manifest.id)),
    }
}

pub fn format_compact_count(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}K", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    match (Version::parse(current), Version::parse(candidate)) {
        (Ok(cur), Ok(cand)) => cand > cur,
        _ => false,
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use filmcraft_extension_api::{ApiRange, DeveloperInfo, ExtensionCategory, Permission};

    use super::*;
    use crate::package::pack_extension;

    fn sample_package(dir: &Path, id: &str, name: &str, version: &str) -> PathBuf {
        let src = dir.join(format!("src-{id}-{version}"));
        std::fs::create_dir_all(&src).unwrap();
        let entry_name = if cfg!(windows) { "ext.exe" } else { "ext" };
        std::fs::write(src.join(entry_name), b"MZstub-binary").unwrap();
        let manifest = ExtensionManifest {
            schema_version: 1,
            id: id.into(),
            name: name.into(),
            version: version.into(),
            description: "Hinglish caption generator extension".into(),
            features: vec!["Realtime captions".into()],
            developer: DeveloperInfo { name: "Test Dev".into(), url: None, email: None, verified: true },
            categories: vec![ExtensionCategory::AiCaptioning],
            api_version: ApiRange { min: "1.0.0".into(), max: None },
            icon: None,
            screenshots: Vec::new(),
            entrypoints: [(std::env::consts::OS.into(), entry_name.into())].into_iter().collect(),
            args: Vec::new(),
            permissions: vec![Permission::UiPanel, Permission::CaptionsWrite],
            panels: Vec::new(),
            commands: Vec::new(),
            settings: Vec::new(),
            license: "MIT".into(),
            homepage: None,
            repository: None,
        };
        std::fs::write(src.join("manifest.json"), serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();
        let out = dir.join(format!("pkg-{id}-{version}.fcex"));
        pack_extension(&src, &out).unwrap();
        out
    }

    #[test]
    fn publish_search_like_sort_pagination_review_update_and_report() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        let mut reg = LocalRegistry::default();
        reg.set_dir(&data_dir);

        let v1 = sample_package(tmp.path(), "com.test.captions", "Test Captions", "1.0.0");
        let sub1 = reg.publish_verified_listing(&v1, "Initial release", true, Some("sub-1".into())).unwrap();
        assert_eq!(sub1.version, "1.0.0");
        assert!(sub1.package_path.is_file());

        let b1 = sample_package(tmp.path(), "com.test.grader", "Color Grader", "1.0.0");
        reg.publish_verified_listing(&b1, "First release", false, Some("sub-2".into())).unwrap();

        let hits = reg.search("hinglish", Some(ExtensionCategory::AiCaptioning));
        assert_eq!(hits.len(), 2);

        // Likes persist across reload.
        let (liked, count) = reg.toggle_like("com.test.grader").unwrap();
        assert!(liked);
        assert_eq!(count, 1);
        reg.record_download("com.test.captions").unwrap();
        reg.record_download("com.test.captions").unwrap();

        let by_dl = reg.query("", None, MarketplaceSort::MostDownloaded, 0, 10);
        assert_eq!(by_dl.listings[0].manifest.id, "com.test.captions");
        let by_likes = reg.query("", None, MarketplaceSort::MostLiked, 0, 10);
        assert_eq!(by_likes.listings[0].manifest.id, "com.test.grader");

        let page1 = reg.query("", None, MarketplaceSort::MostPopular, 0, 1);
        assert_eq!(page1.total, 2);
        assert!(page1.has_more);
        assert_eq!(page1.listings.len(), 1);
        let page2 = reg.query("", None, MarketplaceSort::MostPopular, 1, 1);
        assert!(!page2.has_more);
        assert_eq!(page2.listings.len(), 1);

        reg.add_review("com.test.captions", "Alice", 5, "Great", "Fast sync").unwrap();
        reg.add_review("com.test.captions", "Bob", 3, "Okay", "Works fine").unwrap();
        let listing = reg.find("com.test.captions").unwrap();
        assert_eq!(listing.rating_count, 2);
        assert!((listing.rating_avg - 4.0).abs() < 0.01);

        let v2 = sample_package(tmp.path(), "com.test.captions", "Test Captions", "1.1.0");
        reg.publish_verified_listing(&v2, "Hinglish improvements", true, None).unwrap();
        assert!(reg.check_update("com.test.captions", "1.0.0").is_some());
        assert!(reg.check_update("com.test.captions", "1.1.0").is_none());

        reg.report_extension("com.test.captions", "bug", "minor typo", "Bob").unwrap();
        assert_eq!(reg.reports().len(), 1);

        // Non-published listings (e.g. Draft/Rejected) never leak into public queries.
        reg.catalog.listings.push(RegistryListing {
            status: ListingStatus::Rejected,
            ..reg.find("com.test.grader").unwrap().clone()
        });
        assert_eq!(reg.query("Color Grader", None, MarketplaceSort::MostPopular, 0, 10).total, 1);

        // Seeding a different package archive at the same version refreshes the SHA-256 while keeping downloads/likes.
        let src_dir = tmp.path().join("src-com.test.captions-1.0.0");
        std::fs::write(src_dir.join(if cfg!(windows) { "ext.exe" } else { "ext" }), b"MZupdated-stub-binary").unwrap();
        let seed_dir = tmp.path().join("seed");
        std::fs::create_dir_all(&seed_dir).unwrap();
        let updated_pkg = seed_dir.join("pkg-com.test.captions-1.1.0.fcex");
        let mut manifest = reg.find("com.test.captions").unwrap().manifest.clone();
        manifest.version = "1.1.0".into();
        std::fs::write(src_dir.join("manifest.json"), serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();
        pack_extension(&src_dir, &updated_pkg).unwrap();
        let old_sha = reg.find("com.test.captions").unwrap().package_sha256.clone();
        let seeded = reg.seed_from_dir(&seed_dir).unwrap();
        assert_eq!(seeded, 1);
        let refreshed = reg.find("com.test.captions").unwrap();
        assert_ne!(refreshed.package_sha256, old_sha);
        assert_eq!(refreshed.downloads, 2);
    }
}
