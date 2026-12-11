//! Native import history and installed file identity, not command completion, prove imports.
use super::super::super::Native;
use super::super::{outcomes, releases::fresh};
use arrpi_core::{arguments::MediaType, error::ApiError};
use serde_json::{Value, json};

impl Native {
    pub(in super::super) async fn import_outcome(
        &self,
        command: &Value,
        mut result: Value,
    ) -> Result<Value, ApiError> {
        let files = command
            .pointer("/body/files")
            .and_then(Value::as_array)
            .filter(|files| !files.is_empty())
            .ok_or(ApiError::INVALID_RESPONSE)?;

        if files.len() > 100 {
            return Err(ApiError::INVALID_RESPONSE);
        }

        let item_field = if self.media_type == MediaType::Movie {
            "movieId"
        } else {
            "seriesId"
        };
        let item = files[0][item_field]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .ok_or(ApiError::INVALID_RESPONSE)?;

        if files.iter().any(|f| f[item_field] != item) {
            return Err(ApiError::INVALID_RESPONSE);
        }

        let history = self.history_rows(item, 3).await?;
        let mut outcomes = Vec::new();
        let mut imported = 0;

        for file in files {
            let path = file["path"].as_str().ok_or(ApiError::INVALID_RESPONSE)?;
            let matching: Vec<_> = history
                .iter()
                .filter(|row| {
                    outcomes::in_window(row, command)
                        && outcomes::data(row, "droppedPath").and_then(Value::as_str) == Some(path)
                })
                .collect();
            let verified = self.imported_file(file, item, &matching).await?;

            if verified {
                imported += 1;
            }

            outcomes.push(json!({"path":path,"imported":verified,"status":if verified {"imported"}else{"not_verified"},
                "episode_ids":file["episodeIds"],"verification":if verified {"native_import_history_and_installed_file"}else{"no_matching_verified_import"}}));
        }

        let complete = imported == files.len();

        result["command_successful"] = result["successful"].clone();
        result["successful"] = json!(complete);
        result["ok"] = json!(complete);
        result["item_id"] = json!(item);
        result["imported_count"] = json!(imported);
        result["outcomes"] = json!(outcomes);
        result["import_mode"] = json!("copy");
        let mut result = fresh(&self.descriptor.name, result, true);

        if !complete {
            result["complete"] = json!(false);
            result["code"] = json!("unknown_outcome");
            result["automatic_retry"] = json!(false);
            result["follow_up"] = json!(
                "Read media_command_status and installed files; never resubmit this import automatically."
            );
        }

        Ok(result)
    }

    async fn imported_file(
        &self,
        file: &Value,
        item: u32,
        history: &[&Value],
    ) -> Result<bool, ApiError> {
        if history.is_empty() {
            return Ok(false);
        }

        let ids: Vec<_> = file["episodeIds"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_u64)
            .collect();

        if self.media_type == MediaType::Tv
            && (ids.is_empty()
                || ids
                    .iter()
                    .any(|id| !history.iter().any(|h| h["episodeId"] == *id)))
        {
            return Ok(false);
        }

        let Some(file_id) = outcomes::data(history[0], "fileId").and_then(outcomes::number) else {
            return Ok(false);
        };
        let endpoint = if self.media_type == MediaType::Tv {
            "episodefile"
        } else {
            "moviefile"
        };
        let bytes = self.fetch(&format!("{endpoint}/{file_id}"), "").await?;
        let installed: Value = serde_json::from_slice(&bytes)?;

        if installed["id"] != file_id
            || installed[if self.media_type == MediaType::Tv {
                "seriesId"
            } else {
                "movieId"
            }] != item
        {
            return Ok(false);
        }

        let size = outcomes::data(history[0], "size").and_then(outcomes::number);

        if size.is_none() || installed["size"].as_u64() != size {
            return Ok(false);
        }

        if self.media_type == MediaType::Movie {
            let bytes = self.fetch(&format!("movie/{item}"), "").await?;
            let movie: Value = serde_json::from_slice(&bytes)?;

            return Ok(movie["movieFile"]["id"] == file_id);
        }

        for id in ids {
            let bytes = self.fetch(&format!("episode/{id}"), "").await?;
            let episode: Value = serde_json::from_slice(&bytes)?;

            if episode["id"] != id
                || episode["seriesId"] != item
                || episode["episodeFileId"] != file_id
            {
                return Ok(false);
            }
        }

        Ok(true)
    }
}
