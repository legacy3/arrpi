//! Short-lived HMAC receipts bind every scanned file field to its native source and folder.
use super::super::super::Native;
use arrpi_core::{error::ApiError, releases::ImportFile};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, Mac as _};
use secrecy::ExposeSecret as _;
use sha2::Sha256;

pub(super) fn path(path: &str) -> Result<(), ApiError> {
    let normalized = path.replace('\\', "/");
    let absolute = normalized.starts_with('/')
        || normalized.as_bytes().get(1) == Some(&b':')
            && normalized.as_bytes().get(2) == Some(&b'/');

    if !absolute
        || path.len() > 4096
        || path.chars().any(char::is_control)
        || normalized.split('/').any(|p| matches!(p, "." | ".."))
    {
        return Err(ApiError::BAD_QUERY);
    }

    Ok(())
}

pub(super) fn child(folder: &str, file: &str) -> bool {
    path(folder).is_ok()
        && path(file).is_ok()
        && file
            .replace('\\', "/")
            .starts_with(&(folder.replace('\\', "/").trim_end_matches('/').to_owned() + "/"))
}

impl Native {
    pub(super) fn sign_scan(
        &self,
        item: u32,
        folder: &str,
        file: &ImportFile,
    ) -> Result<String, ApiError> {
        let expires = chrono::Utc::now().timestamp() + 900;
        let signature = self
            .scan_mac(item, folder, file, expires)?
            .finalize()
            .into_bytes();

        Ok(format!("{expires}.{}", URL_SAFE_NO_PAD.encode(signature)))
    }

    pub(super) fn verify_scan(
        &self,
        item: u32,
        folder: &str,
        file: &ImportFile,
    ) -> Result<(), ApiError> {
        if file.scan_token.len() > 128 {
            return Err(ApiError::BAD_QUERY);
        }

        let (expires, signature) = file.scan_token.split_once('.').ok_or(ApiError::BAD_QUERY)?;
        let expires = expires
            .parse::<i64>()
            .map_err(|error| crate::http::redacted_error(&error, ApiError::BAD_QUERY))?;

        if expires <= chrono::Utc::now().timestamp() {
            return Err(ApiError::BAD_QUERY);
        }

        let bytes = URL_SAFE_NO_PAD
            .decode(signature)
            .map_err(|error| crate::http::redacted_error(&error, ApiError::BAD_QUERY))?;

        self.scan_mac(item, folder, file, expires)?
            .verify_slice(&bytes)
            .map_err(|error| crate::http::redacted_error(&error, ApiError::BAD_QUERY))
    }

    fn scan_mac(
        &self,
        item: u32,
        folder: &str,
        file: &ImportFile,
        expires: i64,
    ) -> Result<Hmac<Sha256>, ApiError> {
        let mut mac =
            <Hmac<Sha256> as hmac::KeyInit>::new_from_slice(self.key.expose_secret().as_bytes())
                .map_err(|error| crate::http::redacted_error(&error, ApiError::INTERNAL))?;
        let mut file = file.clone();

        file.scan_token.clear();
        let bytes = serde_json::to_vec(&(
            "arrpi:manual-import:v1",
            self.base.as_str(),
            &self.descriptor.name,
            item,
            folder,
            file,
            expires,
        ))?;

        mac.update(&bytes);
        Ok(mac)
    }
}
