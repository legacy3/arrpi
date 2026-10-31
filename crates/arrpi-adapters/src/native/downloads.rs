//! Resolve a single current original file using fresh native reads.
use super::Native;
use arrpi_core::{
    arguments::MediaType,
    downloads::{DownloadSource, MediaFile, Target},
    error::ApiError,
};
use async_trait::async_trait;
use serde::Deserialize;
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    id: u32,
    path: String,
    size: u64,
}
#[async_trait]
impl DownloadSource for Native {
    async fn download_file(&self, target: &Target) -> Result<MediaFile, ApiError> {
        target.validate()?;
        let (endpoint, file_id) = match (self.media_type, target.episode_id) {
            (MediaType::Movie, None) => {
                let bytes = self.fetch(&format!("movie/{}", target.item_id), "").await?;
                let item: serde_json::Value = serde_json::from_slice(&bytes)?;

                if item["id"] != target.item_id {
                    return Err(ApiError::INVALID_RESPONSE);
                }

                (
                    "moviefile",
                    item["movieFile"]["id"]
                        .as_u64()
                        .filter(|id| *id > 0)
                        .ok_or(ApiError::NOT_FOUND)?,
                )
            }

            (MediaType::Tv, Some(episode)) => {
                let bytes = self.fetch(&format!("episode/{episode}"), "").await?;
                let item: serde_json::Value = serde_json::from_slice(&bytes)?;

                if item["id"] != episode || item["seriesId"] != target.item_id {
                    return Err(ApiError::NOT_FOUND);
                }

                (
                    "episodefile",
                    item["episodeFileId"]
                        .as_u64()
                        .filter(|id| *id > 0)
                        .ok_or(ApiError::NOT_FOUND)?,
                )
            }

            _ => return Err(ApiError::BAD_QUERY),
        };
        let bytes = self.fetch(&format!("{endpoint}/{file_id}"), "").await?;
        let entry: Entry = serde_json::from_slice(&bytes)?;

        if u64::from(entry.id) != file_id || entry.size == 0 {
            return Err(ApiError::NOT_FOUND);
        }

        Ok(MediaFile {
            id: entry.id,
            path: entry.path,
            size_bytes: entry.size,
        })
    }
}
