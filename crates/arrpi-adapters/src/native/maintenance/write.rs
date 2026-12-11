//! One bounded native mutation, with no redirects or automatic retries.
use super::super::Native;
use crate::http::{self, Intent};
use arrpi_core::error::ApiError;
use reqwest::header::{self, HeaderValue};
use secrecy::ExposeSecret as _;
use serde_json::Value;

impl Native {
    pub(super) async fn post(&self, endpoint: &str, body: &Value) -> Result<Value, ApiError> {
        let _slot = tokio::time::timeout(self.queue_timeout, self.writes.acquire())
            .await
            .map_err(|error| crate::http::redacted_error(&error, ApiError::QUEUE_TIMEOUT))?
            .map_err(|error| crate::http::redacted_error(&error, ApiError::UNAVAILABLE))?;
        let _upstream = tokio::time::timeout(self.queue_timeout, self.upstream.acquire())
            .await
            .map_err(|error| crate::http::redacted_error(&error, ApiError::QUEUE_TIMEOUT))?
            .map_err(|error| crate::http::redacted_error(&error, ApiError::UNAVAILABLE))?;
        let limit = self.limit.min(1024 * 1024);
        let reserved = self.budget.reserve(limit).await?;
        let url = self
            .base
            .join(&format!("api/v3/{endpoint}"))
            .map_err(|error| crate::http::redacted_error(&error, ApiError::BAD_QUERY))?;
        let mut key = HeaderValue::from_str(self.key.expose_secret())
            .map_err(|error| crate::http::redacted_error(&error, ApiError::REJECTED))?;

        key.set_sensitive(true);
        let body = serde_json::to_vec(body)?;

        if body.len() > limit {
            return Err(ApiError::BAD_QUERY);
        }

        let response = self
            .http
            .client()
            .post(url)
            .timeout(self.command_timeout)
            .header("X-Api-Key", key)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, "application/json")
            .body(body)
            .send()
            .await
            .map_err(|error| crate::http::redacted_error(&error, ApiError::UNKNOWN_OUTCOME))?;
        let status = response.status();

        if status.is_client_error() {
            return Err(ApiError::upstream_read(status.as_u16()));
        }

        if !status.is_success() {
            return Err(ApiError::UNKNOWN_OUTCOME);
        }

        let bytes = http::collect(response, limit, Intent::Write, Some(reserved)).await?;

        if bytes.is_empty() {
            return Ok(Value::Null);
        }

        serde_json::from_slice(&bytes)
            .map_err(|error| crate::http::redacted_error(&error, ApiError::UNKNOWN_OUTCOME))
    }
}
