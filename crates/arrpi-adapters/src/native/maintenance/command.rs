//! Fixed native command endpoint, bounded pre-dispatch admission and safe receipts.

use super::super::Native;
use crate::http;
use arrpi_core::{arguments::MediaType, error::ApiError};
use serde_json::{Value, json};

impl Native {
    pub(super) async fn maintenance_version(&self) -> Result<(), ApiError> {
        let bytes = self.fetch("system/status", "").await?;
        let status: Value = serde_json::from_slice(&bytes)?;
        let version = status["version"]
            .as_str()
            .ok_or(ApiError::UNSUPPORTED_MAINTENANCE_VERSION)?;
        let mut parts = version.split('.');
        let major = parts.next().and_then(|value| value.parse::<u32>().ok());
        let mut count = 0;
        let invalid = parts.any(|part| {
            count += 1;
            part.parse::<u32>().is_err()
        });

        if invalid
            || !(2..=3).contains(&count)
            || !matches!(
                (self.media_type, major),
                (MediaType::Tv, Some(4)) | (MediaType::Movie, Some(3..=6))
            )
        {
            return Err(ApiError::UNSUPPORTED_MAINTENANCE_VERSION);
        }

        Ok(())
    }

    pub(super) async fn command_value(&self, id: u32) -> Result<Value, ApiError> {
        let bytes = self.fetch(&format!("command/{id}"), "").await?;
        let value: Value = serde_json::from_slice(&bytes)?;

        if value["id"] != id {
            return Err(ApiError::INVALID_RESPONSE);
        }

        Ok(value)
    }

    pub(super) async fn submit_command(&self, body: Value) -> Result<Value, ApiError> {
        let expected = body["name"].as_str().ok_or(ApiError::INTERNAL)?;
        let posted = self.post("command", &body).await?;
        let id = posted["id"]
            .as_u64()
            .and_then(|id| u32::try_from(id).ok())
            .filter(|id| *id > 0)
            .ok_or(ApiError::UNKNOWN_OUTCOME)?;
        let value = self
            .command_value(id)
            .await
            .map_err(|error| crate::http::redacted_error(&error, ApiError::unknown_command(id)))?;

        if !value["name"]
            .as_str()
            .is_some_and(|name| name.eq_ignore_ascii_case(expected))
        {
            return Err(ApiError::UNKNOWN_OUTCOME);
        }

        // Verify the scope decoded by the native command type, not just its name.
        for key in [
            "seriesId",
            "seriesIds",
            "movieIds",
            "episodeIds",
            "seasonNumber",
            "monitored",
            "files",
            "importMode",
        ] {
            if let Some(scope) = body.get(key)
                && !value["body"]
                    .get(key)
                    .is_some_and(|actual| scope_matches(scope, actual))
            {
                return Err(ApiError::UNKNOWN_OUTCOME);
            }
        }

        let mut receipt = project(&self.descriptor.name, &value)
            .map_err(|error| http::redacted_error(&error, ApiError::UNKNOWN_OUTCOME))?;

        receipt["accepted"] = json!(true);

        if let Some(ids) = body.get("episodeIds") {
            receipt["episode_ids"] = ids.clone();
        }

        if value["status"] == "completed" && expected.ends_with("Search") {
            return self
                .search_outcome(&value, receipt)
                .await
                .map_err(|error| http::redacted_error(&error, ApiError::unknown_command(id)));
        }

        Ok(super::releases::fresh(&self.descriptor.name, receipt, true))
    }
}

pub(super) fn project(source: &str, value: &Value) -> Result<Value, ApiError> {
    let id = value["id"]
        .as_u64()
        .filter(|id| *id > 0 && i32::try_from(*id).is_ok())
        .ok_or(ApiError::INVALID_RESPONSE)?;
    let name = value["name"].as_str().ok_or(ApiError::INVALID_RESPONSE)?;
    let status = value["status"].as_str().ok_or(ApiError::INVALID_RESPONSE)?;

    if ![
        "RefreshMovie",
        "RefreshSeries",
        "MoviesSearch",
        "SeriesSearch",
        "SeasonSearch",
        "EpisodeSearch",
        "MissingEpisodeSearch",
        "ManualImport",
    ]
    .iter()
    .any(|known| name.eq_ignore_ascii_case(known))
    {
        return Err(ApiError::NOT_FOUND);
    }

    if ![
        "queued",
        "started",
        "completed",
        "failed",
        "aborted",
        "cancelled",
        "orphaned",
    ]
    .contains(&status)
    {
        return Err(ApiError::INVALID_RESPONSE);
    }

    Ok(
        json!({"source":source,"command_id":id,"command":name,"status":status,
        "finished":!matches!(status,"queued"|"started"),"successful":match status {"completed"=>Some(true),"queued"|"started"=>None,_=>Some(false)}}),
    )
}

fn scope_matches(expected: &Value, actual: &Value) -> bool {
    let mut pending = Vec::with_capacity(8);

    pending.push((expected, actual));

    while let Some((expected, actual)) = pending.pop() {
        match (expected, actual) {
            (Value::Object(a), Value::Object(b)) => {
                for (key, value) in a {
                    let Some(other) = b.get(key) else {
                        return false;
                    };

                    pending.push((value, other));
                }
            }

            (Value::Array(a), Value::Array(b)) => {
                if a.len() != b.len() {
                    return false;
                }

                pending.extend(a.iter().zip(b));
            }

            _ => {
                if expected != actual {
                    return false;
                }
            }
        }
    }

    true
}
