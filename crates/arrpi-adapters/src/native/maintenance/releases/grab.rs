//! Explicit grabs require fresh native release identity and subsequent queue evidence.
use super::super::super::Native;
use super::{fresh, project};
use arrpi_core::{
    arguments::MediaType, error::ApiError, releases::Grab, source::LibrarySource as _,
};
use serde_json::{Value, json};
use std::{collections::BTreeSet, time::Duration};

impl Native {
    pub(in super::super) async fn safe_profile(&self, item_id: u32) -> Result<(), ApiError> {
        let item = self.item(item_id).await?;

        if !self
            .profiles()
            .await?
            .iter()
            .any(|p| p.id == item.quality_profile_id && p.non_4k)
        {
            return Err(ApiError::UNSAFE_SEARCH_PROFILE);
        }

        Ok(())
    }

    pub(in super::super) async fn queue_records(&self) -> Result<Vec<Value>, ApiError> {
        let mut rows = Vec::new();
        let mut page = 1usize;
        let mut total_bytes = 0;

        loop {
            let bytes=self.fetch("queue",&format!("page={page}&pageSize=500&includeUnknownSeriesItems=true&includeUnknownMovieItems=true")).await?;

            total_bytes += bytes.len();

            if total_bytes > self.limit {
                return Err(ApiError::RESPONSE_TOO_LARGE);
            }

            let value: Value = serde_json::from_slice(&bytes)?;
            let records = value["records"]
                .as_array()
                .ok_or(ApiError::INVALID_RESPONSE)?;
            let total = value["totalRecords"]
                .as_u64()
                .ok_or(ApiError::INVALID_RESPONSE)?;

            rows.extend(records.iter().cloned());

            if u64::try_from(rows.len()).unwrap_or(u64::MAX) >= total {
                break;
            }

            if records.is_empty() || page >= 100 {
                return Err(ApiError::INVALID_RESPONSE);
            }

            page += 1;
        }

        Ok(rows)
    }

    pub(in super::super) async fn grab(&self, args: Grab) -> Result<Value, ApiError> {
        if args.guid.is_empty() || args.guid.len() > 4096 || args.indexer_id == 0 {
            return Err(ApiError::BAD_QUERY);
        }

        if self.media_type == MediaType::Tv
            && args.scope.episode_ids.is_empty()
            && args.scope.season.is_none()
        {
            return Err(ApiError::RELEASE_SCOPE_REQUIRED);
        }

        let mut dispatched = false;

        tokio::time::timeout(
            self.command_timeout,
            self.prepare_grab(args, &mut dispatched),
        )
        .await
        .map_err(|error| {
            crate::http::redacted_error(
                &error,
                if dispatched {
                    ApiError::UNKNOWN_OUTCOME
                } else {
                    ApiError::TIMEOUT
                },
            )
        })?
    }

    async fn prepare_grab(&self, args: Grab, dispatched: &mut bool) -> Result<Value, ApiError> {
        self.maintenance_version().await?;
        let rows = self.release_rows(&args.scope).await?;
        let row = rows
            .iter()
            .find(|r| r["guid"] == args.guid && r["indexerId"] == args.indexer_id)
            .ok_or(ApiError::NOT_FOUND)?;

        self.safe_profile(args.scope.item_id).await?;
        project::no_4k(&row["quality"])?;
        let mapping = if self.media_type == MediaType::Movie {
            "mappedMovieId"
        } else {
            "mappedSeriesId"
        };

        if row[mapping]
            .as_u64()
            .is_some_and(|id| id != 0 && id != u64::from(args.scope.item_id))
        {
            return Err(ApiError::BAD_QUERY);
        }

        if !args.confirm {
            let episodes = if self.media_type == MediaType::Tv {
                self.episode_list(args.scope.item_id).await?
            } else {
                Vec::new()
            };

            return Ok(fresh(
                &self.descriptor.name,
                json!({"item_id":args.scope.item_id,"status":"dry_run","dry_run":true,"grabbed":false,
                "release":project::release(row,&episodes,None)?}),
                args.scope.no_cache,
            ));
        }

        self.dispatch_grab(&args, row, dispatched).await
    }

    async fn dispatch_grab(
        &self,
        args: &Grab,
        row: &Value,
        dispatched: &mut bool,
    ) -> Result<Value, ApiError> {
        let before = self.queue_records().await?;

        if before
            .iter()
            .any(|q| self.matches_release(q, row, args.scope.item_id))
        {
            return Ok(fresh(
                &self.descriptor.name,
                json!({"item_id":args.scope.item_id,"grabbed":false,"reason":"already_in_queue"}),
                true,
            ));
        }

        let mut seen: BTreeSet<_> = before
            .iter()
            .filter_map(|r| r["downloadId"].as_str().map(str::to_owned))
            .collect();
        let history = self.history_rows(args.scope.item_id, 1).await?;

        seen.extend(
            history
                .iter()
                .filter_map(|r| r["downloadId"].as_str().map(str::to_owned)),
        );
        let mut body = row.clone();
        let id_field = if self.media_type == MediaType::Movie {
            "movieId"
        } else {
            "seriesId"
        };

        body[id_field] = json!(args.scope.item_id);

        if args.scope.episode_ids.len() == 1 {
            body["episodeId"] = json!(args.scope.episode_ids[0]);
        }

        body["shouldOverride"] = json!(false);
        *dispatched = true;
        self.post("release", &body).await?;
        self.wait_grab(args, row, &seen).await
    }

    async fn wait_grab(
        &self,
        args: &Grab,
        row: &Value,
        seen: &BTreeSet<String>,
    ) -> Result<Value, ApiError> {
        loop {
            let queue = self
                .queue_records()
                .await
                .map_err(|error| crate::http::redacted_error(&error, ApiError::UNKNOWN_OUTCOME))?;

            let mut matching = queue.iter().find(|q| {
                self.matches_release(q, row, args.scope.item_id)
                    && q["downloadId"]
                        .as_str()
                        .is_some_and(|id| !id.is_empty() && !seen.contains(id))
            });

            if matching.is_none() {
                let history = self
                    .history_rows(args.scope.item_id, 1)
                    .await
                    .map_err(|error| {
                        crate::http::redacted_error(&error, ApiError::UNKNOWN_OUTCOME)
                    })?;

                matching = queue.iter().find(|q| {
                    q["downloadId"]
                        .as_str()
                        .is_some_and(|id| !id.is_empty() && !seen.contains(id))
                        && history.iter().any(|h| {
                            h["downloadId"] == q["downloadId"]
                                && super::super::outcomes::data(h, "guid") == row.get("guid")
                        })
                });
            }

            if let Some(q) = matching {
                return Ok(fresh(
                    &self.descriptor.name,
                    json!({"item_id":args.scope.item_id,"grabbed":true,
                    "download_id":q["downloadId"],"client":q["downloadClient"],"queue_position":q.get("position"),
                    "verification":"fresh_arr_queue","dry_run":false}),
                    true,
                ));
            }

            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    fn matches_release(&self, queue: &Value, release: &Value, item: u32) -> bool {
        let field = if self.media_type == MediaType::Movie {
            "movieId"
        } else {
            "seriesId"
        };

        queue[field] == item
            && queue["title"].as_str() == release["title"].as_str()
            && queue["title"].as_str().is_some()
            && queue
                .get("indexer")
                .and_then(Value::as_str)
                .is_none_or(|name| release["indexer"].as_str() == Some(name))
    }
}
