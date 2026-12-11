//! Maintenance authorization is per source, independent of requester account versions.

use super::Commands;
use crate::{arguments, error::ApiError, maintenance as args, registry::ToolId, source::Principal};
use serde_json::Value;

impl Commands {
    pub(super) async fn maintenance(
        &self,
        principal: &Principal,
        tool: ToolId,
        input: Value,
    ) -> Result<Value, ApiError> {
        let name = input["source"].as_str().ok_or(ApiError::BAD_QUERY)?;
        let source = self.sources.source(name).ok_or(ApiError::FORBIDDEN)?;

        if !maintenance_permitted(principal, name, tool) {
            return Err(ApiError::FORBIDDEN);
        }

        let native = source.maintenance().ok_or(ApiError::FORBIDDEN)?;

        match tool {
            ToolId::ListReleases
            | ToolId::GrabRelease
            | ToolId::ManualImport
            | ToolId::ListIndexers => self.release_control(native, tool, input).await,

            ToolId::RefreshMedia => {
                let args: args::MediaTarget = arguments::decode(input)?;

                args::validate_id(args.item_id)?;
                native.refresh(args.item_id).await
            }

            ToolId::SearchReleases => {
                let args: args::ReleaseSearch = arguments::decode(input)?;

                args.validate(self.policy.limits.max_batch_items)?;
                native.search(args).await
            }

            ToolId::SeriesEpisodes => {
                let args: args::Episodes = arguments::decode(input)?;

                args::validate_id(args.item_id)?;

                if !(1..=self.policy.limits.max_page_items).contains(&args.limit)
                    || args
                        .season
                        .is_some_and(|season| i32::try_from(season).is_err())
                {
                    return Err(ApiError::BAD_QUERY);
                }

                native.episodes(args).await
            }

            ToolId::MediaCommandStatus => {
                let args: args::CommandStatus = arguments::decode(input)?;

                args::validate_id(args.command_id)?;
                let result = native.command(args.command_id).await?;

                if result["command"] == "ManualImport"
                    && !principal.allows(&source.descriptor().name, "library-import")
                {
                    return Err(ApiError::FORBIDDEN);
                }

                Ok(result)
            }

            _ => Err(ApiError::NOT_FOUND),
        }
    }

    async fn release_control(
        &self,
        native: &dyn args::MaintenanceSource,
        tool: ToolId,
        input: Value,
    ) -> Result<Value, ApiError> {
        match tool {
            ToolId::ListReleases => {
                let args: crate::releases::Listing = arguments::decode(input)?;

                args.scope.validate(self.policy.limits.max_batch_items)?;
                native.list_releases(args).await
            }

            ToolId::GrabRelease => {
                let args: crate::releases::Grab = arguments::decode(input)?;

                args.scope.validate(self.policy.limits.max_batch_items)?;
                native.grab_release(args).await
            }

            ToolId::ManualImport => {
                let args: crate::releases::ManualImport = arguments::decode(input)?;

                args::validate_id(args.item_id)?;

                if args.files.len() > self.policy.limits.max_batch_items {
                    return Err(ApiError::BAD_QUERY);
                }

                native.manual_import(args).await
            }

            ToolId::ListIndexers => {
                let args: crate::releases::Indexers = arguments::decode(input)?;

                native.indexers(args.no_cache).await
            }

            _ => Err(ApiError::NOT_FOUND),
        }
    }
}

pub(super) fn maintenance_permitted(principal: &Principal, source: &str, tool: ToolId) -> bool {
    match tool {
        ToolId::ListReleases | ToolId::ListIndexers | ToolId::SeriesEpisodes => {
            principal.allows(source, "library-view")
        }

        ToolId::GrabRelease => principal.allows(source, "release-grab"),

        ToolId::ManualImport => principal.allows(source, "library-import"),

        ToolId::RefreshMedia => principal.allows(source, "library-refresh"),

        ToolId::SearchReleases => principal.allows(source, "library-search"),

        ToolId::MediaCommandStatus => {
            principal.allows(source, "library-refresh")
                || principal.allows(source, "library-search")
                || principal.allows(source, "library-import")
                || principal.allows(source, "release-grab")
        }

        _ => false,
    }
}
