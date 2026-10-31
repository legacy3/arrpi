//! NGINX consumes X-Accel-Redirect; no media bytes or paths cross the MCP boundary.
use crate::{
    error::{ApiError, HttpError},
    proxy::Gateway,
};
use axum::{
    extract::{Path, RawQuery, State},
    http::{HeaderValue, header},
    response::{IntoResponse as _, Response},
};
use std::sync::Arc;

pub(crate) async fn deliver(
    State(gateway): State<Arc<Gateway>>,
    Path(token): Path<String>,
    RawQuery(query): RawQuery,
) -> Result<Response, HttpError> {
    if query.is_some_and(|q| !q.is_empty()) {
        return Err(ApiError::BAD_QUERY.into());
    }

    let issuer = gateway.downloads.as_ref().ok_or(ApiError::NOT_FOUND)?;
    let grant = issuer.verify(&token)?;
    let principal = gateway
        .clients
        .iter()
        .find(|client| client.name == grant.client)
        .ok_or(ApiError::UNAUTHORIZED)?;

    if !principal.allows(&grant.target.source, "library-download") {
        return Err(ApiError::UNAUTHORIZED.into());
    }

    let native = gateway
        .commands
        .sources
        .source(&grant.target.source)
        .and_then(|source| source.downloads())
        .ok_or(ApiError::NOT_FOUND)?;
    let file = native.download_file(&grant.target).await?;
    let internal = issuer.delivery(&grant, principal, &file)?;
    let filename = file
        .path
        .rsplit('/')
        .next()
        .ok_or(ApiError::INVALID_RESPONSE)?;
    let mut response = ().into_response();
    let headers = response.headers_mut();

    headers.insert(
        "X-Accel-Redirect",
        HeaderValue::from_str(&internal).map_err(|error| header_error(&error))?,
    );
    headers.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&format!(
            "attachment; filename=\"media\"; filename*=UTF-8''{}",
            url::form_urlencoded::byte_serialize(filename.as_bytes())
                .collect::<String>()
                .replace('+', "%20")
        ))
        .map_err(|error| header_error(&error))?,
    );
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    Ok(response)
}

fn header_error(error: &axum::http::header::InvalidHeaderValue) -> ApiError {
    tracing::debug!(
        event = "invalid_download_header",
        category = std::any::type_name_of_val(&error)
    );
    ApiError::INTERNAL
}
