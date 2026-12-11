//! Two-step closures preserve comment provenance and never reinterpret resolved as fixed.
use super::{Backend, issue, model};
use arrpi_core::{
    arguments,
    error::ApiError,
    issues::{Close, Comment},
    policy::Binding,
    source::SourceRead,
};
use reqwest::Method;
use serde_json::{Value, json};
use std::collections::BTreeSet;

fn message_valid(message: &str) -> Result<(), ApiError> {
    if message.trim().is_empty()
        || message.len() > 2000
        || message.chars().any(|c| c.is_control() && c != '\n')
    {
        return Err(ApiError::BAD_QUERY);
    }

    Ok(())
}

fn stamp(mut result: Value, saved: &SourceRead<Value>) -> Value {
    result["source"] = json!("seerr");
    result["complete"] = json!(true);
    result["no_cache"] = json!(true);
    result["freshness"] = saved.freshness.public(true);
    result
}

impl Backend {
    pub(crate) async fn comment_issue(
        &self,
        binding: &Binding,
        args: Comment,
    ) -> Result<Value, ApiError> {
        arguments::positive(args.issue_id)?;
        message_valid(&args.message)?;
        let _slot = self.write_slot().await?;

        self.add_comment(binding, args.issue_id, args.message).await
    }

    pub(crate) async fn reopen_issue(&self, binding: &Binding, id: u64) -> Result<Value, ApiError> {
        let _slot = self.write_slot().await?;

        self.authorize_issue(binding).await?;
        let before = self.owned_issue(binding, id).await?;

        if before["status"] != 2 {
            return Err(ApiError::CONFLICT);
        }

        self.call(
            binding,
            Method::POST,
            &format!("issue/{id}/open"),
            &[],
            None,
        )
        .await?;
        let saved = self
            .owned_issue(binding, id)
            .await
            .map_err(|error| crate::http::redacted_error(&error, ApiError::UNKNOWN_OUTCOME))?;

        if saved["status"] != 1 {
            return Err(ApiError::UNKNOWN_OUTCOME);
        }

        Ok(stamp(
            issue(&saved, binding.id)
                .map_err(|error| crate::http::redacted_error(&error, ApiError::UNKNOWN_OUTCOME))?,
            &saved,
        ))
    }

    pub(crate) async fn close_issue(
        &self,
        binding: &Binding,
        args: Close,
    ) -> Result<Value, ApiError> {
        arguments::positive(args.issue_id)?;
        let message = format!(
            "[arrpi-close:{}] {}",
            args.reason.name(),
            args.message.trim()
        );

        message_valid(&message)?;
        let _slot = self.write_slot().await?;

        self.authorize_issue(binding).await?;
        let before = self.owned_issue(binding, args.issue_id).await?;
        let current = issue(&before, binding.id)?;

        if before["status"] == 2 {
            if current["close_reason"] != args.reason.name() {
                return Err(ApiError::CONFLICT);
            }

            return Ok(stamp(current, &before));
        }

        let comment = self.add_comment(binding, args.issue_id, message).await?;

        self.call(
            binding,
            Method::POST,
            &format!("issue/{}/resolved", args.issue_id),
            &[],
            None,
        )
        .await
        .map_err(|error| crate::http::redacted_error(&error, ApiError::UNKNOWN_OUTCOME))?;
        let saved = self
            .owned_issue(binding, args.issue_id)
            .await
            .map_err(|error| crate::http::redacted_error(&error, ApiError::UNKNOWN_OUTCOME))?;
        let mut result = issue(&saved, binding.id)
            .map_err(|error| crate::http::redacted_error(&error, ApiError::UNKNOWN_OUTCOME))?;

        if saved["status"] != 2 || result["close_reason"] != args.reason.name() {
            return Err(ApiError::UNKNOWN_OUTCOME);
        }

        result["reason"] = json!(args.reason);
        result["comment_id"] = comment["comment_id"].clone();
        Ok(stamp(result, &saved))
    }

    async fn owned_issue(&self, binding: &Binding, id: u64) -> Result<SourceRead<Value>, ApiError> {
        arguments::positive(id)?;
        let saved = self
            .call(binding, Method::GET, &format!("issue/{id}"), &[], None)
            .await?;

        if saved["id"] != id {
            return Err(ApiError::INVALID_RESPONSE);
        }

        issue(&saved, binding.id)?;
        Ok(saved)
    }

    async fn add_comment(
        &self,
        binding: &Binding,
        id: u64,
        message: String,
    ) -> Result<Value, ApiError> {
        message_valid(&message)?;
        let before = self.owned_issue(binding, id).await?;
        let seen: BTreeSet<_> = before
            .get("comments")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|c| c["id"].as_u64())
            .collect();

        self.authorize_issue(binding).await?;
        self.call(
            binding,
            Method::POST,
            &format!("issue/{id}/comment"),
            &[],
            Some(json!({"message":message})),
        )
        .await?;
        let saved = self
            .owned_issue(binding, id)
            .await
            .map_err(|error| crate::http::redacted_error(&error, ApiError::UNKNOWN_OUTCOME))?;
        let new: Vec<_> = saved
            .get("comments")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|c| {
                c["id"]
                    .as_u64()
                    .is_some_and(|n| n > 0 && !seen.contains(&n))
                    && c["message"].as_str() == Some(message.as_str())
                    && c.pointer("/user/id").and_then(Value::as_u64) == Some(binding.id)
            })
            .collect();

        if new.len() != 1 {
            return Err(ApiError::UNKNOWN_OUTCOME);
        }

        let comment = new[0];
        let timestamp = comment["createdAt"]
            .as_str()
            .filter(|s| chrono::DateTime::parse_from_rfc3339(s).is_ok())
            .ok_or(ApiError::UNKNOWN_OUTCOME)?;

        Ok(stamp(
            json!({"issue_id":id,"comment_id":model::id(comment,"id")?,"created_at":timestamp,"message":message,"status":saved["status"]}),
            &saved,
        ))
    }
}
