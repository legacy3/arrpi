//! Scan receipts are signed, revalidated natively and imported only through copy mode.
mod outcome;
mod receipt;

use super::super::Native;
use super::releases::{fresh, project};
use arrpi_core::{
    arguments::MediaType,
    error::ApiError,
    releases::{ImportAction, ImportFile, ManualImport},
};
use serde_json::{Value, json};
use std::{collections::BTreeSet, time::Duration};

impl Native {
    pub(in super::super) async fn import(&self, args: ManualImport) -> Result<Value, ApiError> {
        if args.files.len() > self.max_episode_search {
            return Err(ApiError::BAD_QUERY);
        }

        if args.action == ImportAction::Scan && (!args.files.is_empty() || args.confirm) {
            return Err(ApiError::BAD_QUERY);
        }

        let scan = self.scan_files(args.item_id, &args.folder).await?;

        if args.action == ImportAction::Scan {
            return Ok(fresh(
                &self.descriptor.name,
                json!({"item_id":args.item_id,"folder":args.folder,"action":"scan","items":scan}),
                args.no_cache,
            ));
        }

        if args.files.is_empty() {
            return Err(ApiError::BAD_QUERY);
        }

        self.maintenance_version().await?;
        self.safe_profile(args.item_id).await?;
        let files = self.confirm_files(&args, &scan)?;
        let preview = json!({"item_id":args.item_id,"status":"dry_run","dry_run":true,"import_mode":"copy","files":args.files});

        if !args.confirm {
            return Ok(fresh(&self.descriptor.name, preview, args.no_cache));
        }

        let command = self
            .submit_command(json!({"name":"ManualImport","importMode":"copy","files":files}))
            .await?;
        let id = command["command_id"]
            .as_u64()
            .and_then(|id| u32::try_from(id).ok())
            .ok_or(ApiError::UNKNOWN_OUTCOME)?;

        tokio::time::timeout(self.command_timeout, self.wait_import(id))
            .await
            .map_err(|error| crate::http::redacted_error(&error, ApiError::unknown_command(id)))?
    }

    async fn wait_import(&self, id: u32) -> Result<Value, ApiError> {
        loop {
            let value = self.command_value(id).await.map_err(|error| {
                crate::http::redacted_error(&error, ApiError::unknown_command(id))
            })?;

            if !matches!(value["status"].as_str(), Some("queued" | "started")) {
                let result =
                    super::command::project(&self.descriptor.name, &value).map_err(|error| {
                        crate::http::redacted_error(&error, ApiError::unknown_command(id))
                    })?;

                return self.import_outcome(&value, result).await.map_err(|error| {
                    crate::http::redacted_error(&error, ApiError::unknown_command(id))
                });
            }

            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    async fn scan_files(&self, item: u32, folder: &str) -> Result<Vec<Value>, ApiError> {
        receipt::path(folder)?;
        self.item(item).await?;
        let id_field = if self.media_type == MediaType::Movie {
            "movieId"
        } else {
            "seriesId"
        };
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("folder", folder)
            .append_pair(id_field, &item.to_string())
            .finish();
        let bytes = self.fetch("manualimport", &query).await?;
        let rows: Vec<Value> = serde_json::from_slice(&bytes)?;
        let episodes = if self.media_type == MediaType::Tv {
            self.episode_list(item).await?
        } else {
            Vec::new()
        };
        let mut output = Vec::with_capacity(rows.len());

        for row in rows {
            let parsed = row[if self.media_type == MediaType::Movie {
                "movie"
            } else {
                "series"
            }]["id"]
                .as_u64();
            let ids: Vec<u32> = row["episodes"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|e| e["id"].as_u64())
                .filter_map(|id| u32::try_from(id).ok())
                .collect();
            let mut file = ImportFile {
                path: row["path"]
                    .as_str()
                    .ok_or(ApiError::INVALID_RESPONSE)?
                    .to_owned(),
                size: row["size"].as_u64().ok_or(ApiError::INVALID_RESPONSE)?,
                episode_ids: ids,
                quality: row["quality"].clone(),
                languages: row["languages"].clone(),
                release_group: row["releaseGroup"].as_str().map(str::to_owned),
                download_id: row["downloadId"].as_str().map(str::to_owned),
                scan_token: String::new(),
            };
            let belongs = parsed == Some(u64::from(item))
                && (self.media_type == MediaType::Movie
                    || (!file.episode_ids.is_empty()
                        && file
                            .episode_ids
                            .iter()
                            .all(|id| episodes.iter().any(|e| e.id == *id))));
            let eligible = belongs
                && receipt::child(folder, &file.path)
                && project::no_4k(&file.quality).is_ok();

            if eligible {
                file.scan_token = self.sign_scan(item, folder, &file)?;
            }

            output.push(json!({"path":file.path,"parsed_item_id":parsed,"season":row["seasonNumber"],
                "episode_ids":file.episode_ids,"quality":project::quality(&file.quality),"downloadId":file.download_id,
                "rejections":project::rejections(&row["rejections"] )?,"eligible":eligible,
                "policy_rejection":if !belongs {Some("parsed item/episodes do not belong to requested item")}else if !eligible {Some("unsafe path or quality above 1080p")}else{None},
                "file":file}));
        }

        Ok(output)
    }

    fn confirm_files(&self, args: &ManualImport, scan: &[Value]) -> Result<Vec<Value>, ApiError> {
        let mut seen = BTreeSet::new();
        let mut files = Vec::with_capacity(args.files.len());

        for file in &args.files {
            self.verify_scan(args.item_id, &args.folder, file)?;

            if !seen.insert(&file.path) {
                return Err(ApiError::BAD_QUERY);
            }

            let current = scan
                .iter()
                .find(|r| r["path"] == file.path && r["eligible"] == true)
                .ok_or(ApiError::BAD_QUERY)?;
            let mut actual: ImportFile = serde_json::from_value(current["file"].clone())?;
            let mut expected = file.clone();

            actual.scan_token.clear();
            expected.scan_token.clear();

            if actual != expected {
                return Err(ApiError::CONFLICT);
            }

            let mut body = json!({"path":file.path,"quality":file.quality,"languages":file.languages,
                "releaseGroup":file.release_group,"downloadId":file.download_id});

            if self.media_type == MediaType::Movie {
                body["movieId"] = json!(args.item_id);
            } else {
                body["seriesId"] = json!(args.item_id);
                body["episodeIds"] = json!(file.episode_ids);
            }

            files.push(body);
        }

        Ok(files)
    }
}
