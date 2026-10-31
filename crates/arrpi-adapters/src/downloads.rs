//! Expiring signed capabilities bind native coordinates and an immutable file fingerprint.
use arrpi_core::{
    downloads::{Link, LinkIssuer, MediaFile, Policy, Target},
    error::ApiError,
    source::Principal,
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, Mac as _};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::collections::BTreeMap;

#[derive(Clone, Debug)]
pub struct Issuer {
    policy: Policy,
    now: fn() -> i64,
    identities: BTreeMap<String, String>,
}
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Grant {
    pub client: String,
    identity: String,
    pub target: Target,
    file_id: u32,
    size: u64,
    fingerprint: String,
    expires: i64,
}
impl Issuer {
    /// Construct from validated private configuration and an injectable UTC clock.
    /// # Errors
    /// Rejects incomplete delivery policy.
    pub fn new(
        policy: Policy,
        now: fn() -> i64,
        clients: &[arrpi_core::config::Client],
    ) -> Result<Self, arrpi_core::config::ConfigError> {
        policy.validate()?;
        let identities = clients
            .iter()
            .map(|client| {
                client_identity(&policy, client).map(|identity| (client.name.clone(), identity))
            })
            .collect::<Result<_, _>>()?;

        Ok(Self {
            policy,
            now,
            identities,
        })
    }

    /// Verify a bounded bearer capability before any provider request.
    /// # Errors
    /// Refuses malformed, modified and expired tokens.
    pub fn verify(&self, token: &str) -> Result<Grant, ApiError> {
        if token.len() > 4096 {
            return Err(ApiError::UNAUTHORIZED);
        }

        let (body, signature) = token.split_once('.').ok_or(ApiError::UNAUTHORIZED)?;
        let signature = URL_SAFE_NO_PAD.decode(signature).map_err(invalid_token)?;

        self.signature(body.as_bytes())?
            .verify_slice(&signature)
            .map_err(invalid_token)?;
        let body = URL_SAFE_NO_PAD.decode(body).map_err(invalid_token)?;
        let grant: Grant = serde_json::from_slice(&body).map_err(invalid_token)?;

        if grant.expires <= (self.now)()
            || self.identities.get(&grant.client) != Some(&grant.identity)
        {
            return Err(ApiError::UNAUTHORIZED);
        }

        grant.target.validate()?;
        Ok(grant)
    }

    /// Recheck grants and file identity before mapping to an internal URI.
    /// # Errors
    /// Replaced files and revoked grants invalidate an existing link.
    pub fn delivery(
        &self,
        grant: &Grant,
        principal: &Principal,
        file: &MediaFile,
    ) -> Result<String, ApiError> {
        if grant.client != principal.name
            || !principal.allows(&grant.target.source, "library-download")
            || grant.expires <= (self.now)()
        {
            return Err(ApiError::UNAUTHORIZED);
        }

        if file.id != grant.file_id
            || file.size_bytes != grant.size
            || fingerprint(file) != grant.fingerprint
        {
            return Err(ApiError::NOT_FOUND);
        }

        self.internal_uri(&file.path)
    }

    fn signature(&self, body: &[u8]) -> Result<Hmac<Sha256>, ApiError> {
        let mut mac =
            <Hmac<Sha256> as hmac::KeyInit>::new_from_slice(self.policy.key.value().as_bytes())
                .map_err(|error| {
                    tracing::debug!(event="download_signing",category=?error);
                    ApiError::INTERNAL
                })?;

        mac.update(b"arrpi/download/v1\0");
        mac.update(body);
        Ok(mac)
    }

    fn internal_uri(&self, path: &str) -> Result<String, ApiError> {
        let (root, prefix) = self
            .policy
            .roots
            .iter()
            .filter(|(root, _)| path.starts_with(root.as_str()))
            .max_by_key(|(root, _)| root.len())
            .ok_or(ApiError::FORBIDDEN)?;
        let relative = path.strip_prefix(root).ok_or(ApiError::FORBIDDEN)?;

        if relative.is_empty()
            || relative.len() > 4096
            || relative.chars().any(|c| c.is_control() || c == '\\')
            || relative.split('/').any(|c| matches!(c, "" | "." | ".."))
        {
            return Err(ApiError::FORBIDDEN);
        }

        let encoded = relative
            .split('/')
            .map(|part| utf8_percent_encode(part, NON_ALPHANUMERIC).to_string())
            .collect::<Vec<_>>()
            .join("/");

        Ok(format!("{prefix}{encoded}"))
    }
}
impl LinkIssuer for Issuer {
    fn issue(&self, client: &str, target: Target, file: &MediaFile) -> Result<Link, ApiError> {
        target.validate()?;
        self.internal_uri(&file.path)?;
        let lifetime = target.expires_in_seconds.unwrap_or(self.policy.ttl_seconds);

        if lifetime > self.policy.ttl_seconds {
            return Err(ApiError::BAD_QUERY);
        }

        let expires = (self.now)()
            .checked_add(i64::from(lifetime))
            .ok_or(ApiError::INTERNAL)?;
        let grant = Grant {
            client: client.to_owned(),
            identity: self
                .identities
                .get(client)
                .ok_or(ApiError::UNAUTHORIZED)?
                .clone(),
            target,
            file_id: file.id,
            size: file.size_bytes,
            fingerprint: fingerprint(file),
            expires,
        };
        let body = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&grant)?);
        let signature =
            URL_SAFE_NO_PAD.encode(self.signature(body.as_bytes())?.finalize().into_bytes());
        let filename = file
            .path
            .rsplit('/')
            .next()
            .filter(|v| !v.is_empty())
            .ok_or(ApiError::INVALID_RESPONSE)?
            .to_owned();

        Ok(Link {
            url: format!("{}{body}.{signature}", self.policy.base_url),
            filename,
            size_bytes: file.size_bytes,
            expires_at: chrono::DateTime::from_timestamp(expires, 0)
                .ok_or(ApiError::INTERNAL)?
                .to_rfc3339(),
        })
    }
}
fn fingerprint(file: &MediaFile) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(file.path.as_bytes()))
}

#[cfg(test)]
mod tests;

fn invalid_token(error: impl std::fmt::Debug) -> ApiError {
    tracing::debug!(
        event = "invalid_download_token",
        category = std::any::type_name_of_val(&error)
    );
    ApiError::UNAUTHORIZED
}

fn client_identity(
    policy: &Policy,
    client: &arrpi_core::config::Client,
) -> Result<String, arrpi_core::config::ConfigError> {
    let mut mac = <Hmac<Sha256> as hmac::KeyInit>::new_from_slice(policy.key.value().as_bytes())
        .map_err(|error| {
            tracing::debug!(event="download_identity",category=?error);
            arrpi_core::config::ConfigError::CREDENTIAL
        })?;

    mac.update(b"arrpi/download-client/v1\0");
    mac.update(client.name.as_bytes());
    mac.update(b"\0");
    mac.update(client.key.value().as_bytes());
    Ok(URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes()))
}
