//! Optional scoped original-file links; providers resolve files, gateways deliver bytes.
use crate::{config::ConfigError, error::ApiError, secret::Secret};
use async_trait::async_trait;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fmt::Debug};

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "DownloadPolicy")]
pub struct Policy {
    /// Public, credential-free URL prefix ending in a slash.
    pub base_url: String,
    /// Signing credential lives only in the private settings database.
    pub key: Secret,
    #[serde(default = "lifetime")]
    #[schemars(range(min = 1, max = 86400))]
    pub ttl_seconds: u32,
    /// Absolute native POSIX directory prefixes mapped to internal NGINX URI prefixes.
    pub roots: BTreeMap<String, String>,
}
const fn lifetime() -> u32 {
    14400
}
impl Policy {
    /// Validate explicit delivery configuration without accessing the filesystem.
    /// # Errors
    /// Rejects unsafe roots, URLs, missing credentials and unbounded lifetimes.
    pub fn validate(&self) -> Result<(), ConfigError> {
        let url = url::Url::parse(&self.base_url).map_err(|error| {
            tracing::debug!(event="invalid_download_url",category=?error);
            ConfigError::invalid("invalid download URL")
        })?;

        if !matches!(url.scheme(), "http" | "https")
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || !self.base_url.ends_with('/')
            || !(32..=128).contains(&self.key.value().len())
            || !(1..=86400).contains(&self.ttl_seconds)
            || self.roots.is_empty()
            || self.roots.len() > 16
        {
            return Err(ConfigError::invalid("invalid download policy"));
        }

        for (root, prefix) in &self.roots {
            if !safe_directory(root) || !safe_directory(prefix) || root == "/" || prefix == "/" {
                return Err(ConfigError::invalid("invalid download root mapping"));
            }
        }

        Ok(())
    }
}
fn safe_directory(value: &str) -> bool {
    value.len() > 2
        && value.starts_with('/')
        && value.ends_with('/')
        && value.len() <= 2048
        && !value
            .chars()
            .any(|c| c.is_control() || matches!(c, '\\' | '?' | '#'))
        && value[1..value.len() - 1]
            .split('/')
            .all(|c| !matches!(c, "" | "." | ".."))
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "DownloadTarget")]
pub struct Target {
    pub source: String,
    /// Native Radarr movie ID or Sonarr series ID from `search_library`.
    #[schemars(range(min = 1, max = 2_147_483_647))]
    pub item_id: u32,
    /// Required for TV: a native episode ID from `series_episodes`, not an episode number.
    #[schemars(range(min = 1, max = 2_147_483_647))]
    pub episode_id: Option<u32>,
    /// Optionally shorten this link's lifetime, never beyond the operator's configured maximum.
    #[schemars(range(min = 1, max = 86400))]
    pub expires_in_seconds: Option<u32>,
}
impl Target {
    /// Reject invalid native coordinates before any source read.
    /// # Errors
    /// IDs must be positive signed 32-bit integers.
    pub fn validate(&self) -> Result<(), ApiError> {
        crate::maintenance::validate_id(self.item_id)?;

        if self
            .expires_in_seconds
            .is_some_and(|seconds| !(1..=86400).contains(&seconds))
        {
            return Err(ApiError::BAD_QUERY);
        }

        if let Some(id) = self.episode_id {
            crate::maintenance::validate_id(id)?;
        }

        Ok(())
    }
}
/// Private native file identity, never returned directly by a public tool.
pub struct MediaFile {
    pub id: u32,
    pub path: String,
    pub size_bytes: u64,
}
impl Debug for MediaFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MediaFile")
            .field("id", &self.id)
            .field("size_bytes", &self.size_bytes)
            .finish_non_exhaustive()
    }
}
#[async_trait]
pub trait DownloadSource: Debug + Send + Sync {
    async fn download_file(&self, target: &Target) -> Result<MediaFile, ApiError>;
}
#[derive(Serialize)]
pub struct Link {
    pub url: String,
    pub filename: String,
    pub size_bytes: u64,
    pub expires_at: String,
}
impl Debug for Link {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Link")
            .field("size_bytes", &self.size_bytes)
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}
pub trait LinkIssuer: Debug + Send + Sync {
    /// Issue a scoped link without publishing native paths.
    /// # Errors
    /// Rejects files outside configured roots and invalid lifetimes.
    fn issue(&self, client: &str, target: Target, file: &MediaFile) -> Result<Link, ApiError>;
}

/// Shared signing capability, configured separately from provider reads.
#[derive(Clone, Debug)]
pub struct Links {
    inner: std::sync::Arc<dyn LinkIssuer>,
}
impl Links {
    pub fn new(issuer: impl LinkIssuer + 'static) -> Self {
        Self {
            inner: std::sync::Arc::new(issuer),
        }
    }

    /// Sign a link for an authorized caller and resolved file.
    /// # Errors
    /// Returns signing policy and file validation failures.
    pub fn issue(&self, client: &str, target: Target, file: &MediaFile) -> Result<Link, ApiError> {
        self.inner.issue(client, target, file)
    }
}
