//! Interactive indexer queries preserve every native rejection, including unmapped releases.
mod grab;
pub(super) mod project;

use super::super::Native;
use arrpi_core::{
    arguments::MediaType,
    error::ApiError,
    releases::{Listing, Scope},
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn fresh(source: &str, mut result: Value, no_cache: bool) -> Value {
    result["source"] = json!(source);
    result["complete"] = json!(true);
    result["no_cache"] = json!(no_cache);
    result["freshness"] = json!({"cache":"not_cached","bypass_requested":no_cache,"checked_at":chrono::Utc::now().to_rfc3339()});
    result
}

impl Native {
    pub(in super::super) async fn release_rows(
        &self,
        scope: &Scope,
    ) -> Result<Vec<Value>, ApiError> {
        scope.validate(self.max_episode_search)?;
        tokio::time::timeout(self.command_timeout, self.query_release_rows(scope))
            .await
            .map_err(|error| crate::http::redacted_error(&error, ApiError::TIMEOUT))?
    }

    pub(in super::super) async fn release_listing(&self, args: Listing) -> Result<Value, ApiError> {
        if args.limit == 0 || args.limit > 500 {
            return Err(ApiError::BAD_QUERY);
        }

        let raw = self.release_rows(&args.scope).await?;
        let episodes = if self.media_type == MediaType::Tv {
            self.episode_list(args.scope.item_id).await?
        } else {
            Vec::new()
        };
        let mut reasons = BTreeMap::<String, usize>::new();
        let mut rejected = 0;
        let mut items = Vec::new();

        for (index, row) in raw.iter().enumerate() {
            let mut item = project::release(row, &episodes, args.min_seeders)?;

            item["grab_arguments"] = project::grab_arguments(
                self.media_type,
                &args.scope,
                &item,
                &episodes,
                self.max_episode_search,
            );

            if item["rejected"] == true {
                rejected += 1;
            }

            for reason in item["rejections"]
                .as_array()
                .ok_or(ApiError::INVALID_RESPONSE)?
            {
                *reasons
                    .entry(
                        reason
                            .as_str()
                            .ok_or(ApiError::INVALID_RESPONSE)?
                            .to_owned(),
                    )
                    .or_default() += 1;
            }

            if index >= args.offset && items.len() < args.limit {
                items.push(item);
            }
        }

        let total = raw.len();
        let end = args
            .offset
            .checked_add(items.len())
            .ok_or(ApiError::BAD_QUERY)?;

        Ok(fresh(
            &self.descriptor.name,
            json!({"item_id":args.scope.item_id,"items":items,
            "offset":args.offset,"limit":args.limit,"next_offset":(end<total).then_some(end),
            "summary":{"candidates":total,"accepted":total-rejected,"rejected":rejected,"rejection_reasons":reasons},
            "summary_scope":"all native decisions before pagination; repeated releases across episode/season queries are retained"}),
            args.scope.no_cache,
        ))
    }

    pub(in super::super) async fn indexer_listing(
        &self,
        no_cache: bool,
    ) -> Result<Value, ApiError> {
        let bytes = self.fetch("indexer", "").await?;
        let rows: Vec<Value> = serde_json::from_slice(&bytes)?;
        let items:Vec<_>=rows.iter().map(|r|json!({"id":r["id"],"name":r["name"],"protocol":r["protocol"],
            "enableRss":r["enableRss"],"enableSearch":r["enableInteractiveSearch"],"enableAutomaticSearch":r["enableAutomaticSearch"],
            "enableInteractiveSearch":r["enableInteractiveSearch"],"priority":r["priority"],"supportsSearch":r["supportsSearch"]})).collect();

        Ok(fresh(
            &self.descriptor.name,
            json!({"items":items,"enableSearch_semantics":"native enableInteractiveSearch; enableAutomaticSearch is reported separately"}),
            no_cache,
        ))
    }

    async fn query_release_rows(&self, scope: &Scope) -> Result<Vec<Value>, ApiError> {
        self.item(scope.item_id).await?;
        let queries = self.release_queries(scope).await?;
        let _lease = self.normalizations.try_acquire()?;
        let mut rows = Vec::new();
        let mut size = 0usize;

        for query in queries {
            let bytes = self.fetch("release", &query).await?;

            size = size
                .checked_add(bytes.len())
                .ok_or(ApiError::RESPONSE_TOO_LARGE)?;

            if size > self.limit {
                return Err(ApiError::RESPONSE_TOO_LARGE);
            }

            let page: Vec<Value> = serde_json::from_slice(&bytes)?;

            rows.extend(page);
        }

        Ok(rows)
    }

    async fn release_queries(&self, scope: &Scope) -> Result<Vec<String>, ApiError> {
        if self.media_type == MediaType::Movie {
            if scope.season.is_some() || !scope.episode_ids.is_empty() {
                return Err(ApiError::BAD_QUERY);
            }

            return Ok(vec![format!("movieId={}", scope.item_id)]);
        }

        let episodes = self.episode_list(scope.item_id).await?;

        if scope
            .episode_ids
            .iter()
            .any(|id| !episodes.iter().any(|e| e.id == *id))
        {
            return Err(ApiError::BAD_QUERY);
        }

        if !scope.episode_ids.is_empty() {
            return Ok(scope
                .episode_ids
                .iter()
                .map(|id| format!("seriesId={}&episodeId={id}", scope.item_id))
                .collect());
        }

        let seasons = if let Some(season) = scope.season {
            BTreeSet::from([season])
        } else {
            episodes.iter().map(|e| e.season_number).collect()
        };

        if seasons.len() > self.max_episode_search {
            return Err(ApiError::SEARCH_TOO_LARGE);
        }

        Ok(seasons
            .into_iter()
            .map(|season| format!("seriesId={}&seasonNumber={season}", scope.item_id))
            .collect())
    }
}
