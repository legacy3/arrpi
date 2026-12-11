//! Explicit release inspection/grabs and scan-backed native imports.

use crate::{error::ApiError, maintenance::ReleaseSearch};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Deserialize, JsonSchema)]
pub struct Scope {
    pub source: String,
    #[schemars(range(min = 1, max = 2_147_483_647))]
    pub item_id: u32,
    pub season: Option<u32>,
    #[serde(default)]
    #[schemars(length(max = 100))]
    pub episode_ids: Vec<u32>,
    #[serde(default)]
    pub no_cache: bool,
}

impl Scope {
    /// Reject ambiguous/invalid coordinates before consulting an upstream.
    ///
    /// # Errors
    /// Returns invalid arguments for invalid or oversized scopes.
    pub fn validate(&self, maximum: usize) -> Result<(), ApiError> {
        ReleaseSearch {
            source: self.source.clone(),
            item_id: self.item_id,
            season: self.season,
            episode_ids: self.episode_ids.clone(),
            missing_only: false,
        }
        .validate(maximum)
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Listing {
    #[serde(flatten)]
    pub scope: Scope,
    /// Annotates candidates; never hides native rejection decisions.
    pub min_seeders: Option<u32>,
    #[serde(default)]
    pub offset: usize,
    #[serde(default = "page_size")]
    #[schemars(range(min = 1, max = 500))]
    pub limit: usize,
}

const fn page_size() -> usize {
    100
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Grab {
    /// Copy `candidate.grab_arguments` from `list_releases`. TV requires `episode_ids` or season.
    #[serde(flatten)]
    pub scope: Scope,
    pub guid: String,
    #[serde(alias = "indexerId")]
    pub indexer_id: u32,
    /// Omitted/false previews only. Each confirmed call dispatches at most once.
    #[serde(default)]
    pub confirm: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Indexers {
    pub source: String,
    #[serde(default)]
    pub no_cache: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum ImportAction {
    Scan,
    Import,
}

#[derive(Clone, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ImportFile {
    pub path: String,
    pub size: u64,
    #[serde(default)]
    pub episode_ids: Vec<u32>,
    pub quality: Value,
    pub languages: Value,
    pub release_group: Option<String>,
    pub download_id: Option<String>,
    /// Opaque signed receipt from a prior scan. Do not construct or modify it.
    pub scan_token: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ManualImport {
    pub source: String,
    #[schemars(range(min = 1, max = 2_147_483_647))]
    pub item_id: u32,
    pub action: ImportAction,
    /// Absolute path as seen by this Arr instance, never an `ArrPi` host path.
    pub folder: String,
    #[serde(default)]
    #[schemars(length(max = 100))]
    pub files: Vec<ImportFile>,
    #[serde(default)]
    pub confirm: bool,
    #[serde(default)]
    pub no_cache: bool,
}

impl std::fmt::Debug for ImportFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImportFile")
            .field("episode_count", &self.episode_ids.len())
            .finish_non_exhaustive()
    }
}
