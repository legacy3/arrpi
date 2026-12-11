//! Command completion is separate from fresh, scope/time-bound grab/import evidence.
use super::super::Native;
use super::releases::fresh;
use arrpi_core::{
    arguments::MediaType,
    error::ApiError,
    releases::{Listing, Scope},
};
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub(super) fn data<'a>(row: &'a Value, key: &str) -> Option<&'a Value> {
    row["data"]
        .as_object()?
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v)
}

pub(super) fn number(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| value.as_str()?.parse().ok())
}

pub(super) fn in_window(row: &Value, command: &Value) -> bool {
    let parse = |v: &Value| {
        v.as_str()
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
    };

    match (
        parse(&row["date"]),
        parse(&command["queued"]),
        parse(&command["ended"]),
    ) {
        (Some(date), Some(start), Some(end)) => date >= start && date <= end,
        _ => false,
    }
}

impl Native {
    pub(super) async fn history_rows(&self, item: u32, event: u32) -> Result<Vec<Value>, ApiError> {
        let field = if self.media_type == MediaType::Movie {
            "movieIds"
        } else {
            "seriesIds"
        };
        let mut rows = Vec::new();
        let mut page = 1;
        let mut total_bytes = 0;

        loop {
            let query = format!(
                "{field}={item}&eventType={event}&page={page}&pageSize=500&sortKey=date&sortDirection=descending"
            );
            let bytes = self.fetch("history", &query).await?;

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

        let item_field = if self.media_type == MediaType::Movie {
            "movieId"
        } else {
            "seriesId"
        };
        let event_name = match event {
            1 => "grabbed",
            3 => "downloadFolderImported",
            _ => return Err(ApiError::BAD_QUERY),
        };

        rows.retain(|row| {
            row[item_field] == item && (row["eventType"] == event || row["eventType"] == event_name)
        });
        Ok(rows)
    }

    pub(super) async fn search_outcome(
        &self,
        command: &Value,
        mut result: Value,
    ) -> Result<Value, ApiError> {
        let scope = self.command_scope(command).await?;

        if command["queued"]
            .as_str()
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
            .is_none()
            || command["ended"]
                .as_str()
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .is_none()
        {
            return Err(ApiError::INVALID_RESPONSE);
        }

        let history = self.history_rows(scope.item_id, 1).await?;
        let selected = if self.media_type == MediaType::Tv {
            self.episode_list(scope.item_id)
                .await?
                .into_iter()
                .filter(|e| {
                    scope.season.is_none_or(|s| s == e.season_number)
                        && (scope.episode_ids.is_empty() || scope.episode_ids.contains(&e.id))
                })
                .map(|e| u64::from(e.id))
                .collect()
        } else {
            BTreeSet::new()
        };
        let mut downloads = BTreeSet::new();
        let item_field = if self.media_type == MediaType::Movie {
            "movieId"
        } else {
            "seriesId"
        };

        for row in history.iter().filter(|r| {
            in_window(r, command)
                && r[item_field] == scope.item_id
                && (self.media_type == MediaType::Movie
                    || r["episodeId"]
                        .as_u64()
                        .is_some_and(|id| selected.contains(&id)))
        }) {
            let id = row["downloadId"]
                .as_str()
                .filter(|id| !id.is_empty())
                .ok_or(ApiError::INVALID_RESPONSE)?;

            downloads.insert(id.to_owned());
        }

        let grabbed = downloads.len();

        result["command_successful"] = result["successful"].clone();
        result["successful"] = json!(grabbed > 0);
        result["grabbed"] = json!(grabbed);
        result["download_ids"] = json!(downloads);
        result["item_id"] = json!(scope.item_id);
        result["verification"] = json!(
            "native grab history for selected media during command window; concurrent searches may share attribution"
        );

        if grabbed == 0 {
            let releases = self
                .release_listing(Listing {
                    scope,
                    min_seeders: None,
                    offset: 0,
                    limit: 100,
                })
                .await?;

            result["reason"] = json!(if releases["summary"]["candidates"] == 0 {
                "no_releases"
            } else if releases["summary"]["accepted"] == 0 {
                "all_rejected"
            } else {
                "no_grabs_observed"
            });
            result["releases"] = releases;
        } else {
            result["reason"] = json!("grabs_observed");
        }

        Ok(fresh(&self.descriptor.name, result, true))
    }

    async fn command_scope(&self, command: &Value) -> Result<Scope, ApiError> {
        let body = &command["body"];
        let mut scope = Scope {
            source: self.descriptor.name.clone(),
            item_id: 0,
            season: None,
            episode_ids: Vec::new(),
            no_cache: true,
        };

        if self.media_type == MediaType::Movie {
            scope.item_id = body["movieIds"]
                .as_array()
                .filter(|v| v.len() == 1)
                .and_then(|v| v[0].as_u64())
                .and_then(|id| u32::try_from(id).ok())
                .ok_or(ApiError::INVALID_RESPONSE)?;
        } else if let Some(item) = body["seriesId"].as_u64() {
            scope.item_id = u32::try_from(item)
                .map_err(|error| crate::http::redacted_error(&error, ApiError::INVALID_RESPONSE))?;
            scope.season = body["seasonNumber"]
                .as_u64()
                .and_then(|n| u32::try_from(n).ok());
        } else {
            scope.episode_ids = body["episodeIds"]
                .as_array()
                .ok_or(ApiError::INVALID_RESPONSE)?
                .iter()
                .map(|v| {
                    v.as_u64()
                        .and_then(|n| u32::try_from(n).ok())
                        .ok_or(ApiError::INVALID_RESPONSE)
                })
                .collect::<Result<_, _>>()?;

            if scope.episode_ids.is_empty() || scope.episode_ids.len() > self.max_episode_search {
                return Err(ApiError::INVALID_RESPONSE);
            }

            let bytes = self
                .fetch(&format!("episode/{}", scope.episode_ids[0]), "")
                .await?;
            let episode: Value = serde_json::from_slice(&bytes)?;

            scope.item_id = episode["seriesId"]
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .ok_or(ApiError::INVALID_RESPONSE)?;
        }

        scope.validate(self.max_episode_search)?;
        Ok(scope)
    }
}
