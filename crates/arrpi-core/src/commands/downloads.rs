//! Link creation is separate from library reads and never accepts a caller path.
use super::Commands;
use crate::{downloads::Target, error::ApiError, source::Principal};
use serde_json::Value;
impl Commands {
    pub(super) async fn download_link(
        &self,
        principal: &Principal,
        target: Target,
    ) -> Result<Value, ApiError> {
        target.validate()?;

        if !principal.allows(&target.source, "library-download") {
            return Err(ApiError::FORBIDDEN);
        }

        let issuer = self.downloads.as_ref().ok_or(ApiError::FORBIDDEN)?;
        let native = self
            .sources
            .source(&target.source)
            .and_then(|source| source.downloads())
            .ok_or(ApiError::FORBIDDEN)?;
        let file = native.download_file(&target).await?;

        Ok(serde_json::to_value(issuer.issue(
            &principal.name,
            target,
            &file,
        )?)?)
    }
}
