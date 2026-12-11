//! Safe release projections exclude download URLs, credentials and provider fields.
use super::super::episodes::Episode;
use arrpi_core::{arguments::MediaType, error::ApiError, releases::Scope};
use serde_json::{Value, json};

pub(super) fn release(
    row: &Value,
    episodes: &[Episode],
    minimum: Option<u32>,
) -> Result<Value, ApiError> {
    let guid = row["guid"].as_str().ok_or(ApiError::INVALID_RESPONSE)?;
    let indexer = row["indexerId"]
        .as_u64()
        .filter(|n| *n > 0)
        .ok_or(ApiError::INVALID_RESPONSE)?;
    let rejections = rejections(&row["rejections"])?;
    let rejected = row["rejected"]
        .as_bool()
        .ok_or(ApiError::INVALID_RESPONSE)?;
    let mapped = episode_ids(row, episodes);
    let seeders = row["seeders"].as_u64();

    Ok(
        json!({"guid":guid,"indexerId":indexer,"indexer_id":indexer,"indexer":row["indexer"],"title":row["title"],
        "protocol":row["protocol"],"size":row["size"],"quality":quality(&row["quality"]),"languages":languages(&row["languages"]),
        "age_hours":row["ageHours"],"seeders":row["seeders"],"leechers":row["leechers"],
        "rejected":rejected,"rejections":rejections,"info_url":safe_url(row["infoUrl"].as_str()),"mapped_episode_ids":mapped,
        "mapped_item_id":row.get("mappedSeriesId").or_else(||row.get("mappedMovieId")),
        "mapped_season":row["mappedSeasonNumber"],
        "meets_min_seeders":minimum.and_then(|m|seeders.map(|s|s>=u64::from(m)))}),
    )
}

pub(in super::super) fn rejections(value: &Value) -> Result<Vec<String>, ApiError> {
    if value.is_null() {
        return Ok(Vec::new());
    }

    value
        .as_array()
        .ok_or(ApiError::INVALID_RESPONSE)?
        .iter()
        .map(|r| {
            r.as_str()
                .or_else(|| r["reason"].as_str())
                .or_else(|| r["message"].as_str())
                .map(str::to_owned)
                .ok_or(ApiError::INVALID_RESPONSE)
        })
        .collect()
}

pub(in super::super) fn quality(value: &Value) -> Value {
    let q = &value["quality"];
    let r = &value["revision"];

    json!({"quality":{"id":q["id"],"name":q["name"],"source":q["source"],"resolution":q["resolution"],"modifier":q["modifier"]},
        "revision":{"version":r["version"],"real":r["real"],"isRepack":r["isRepack"]}})
}

pub(in super::super) fn languages(value: &Value) -> Value {
    value.as_array().map_or(Value::Null, |rows| {
        json!(
            rows.iter()
                .map(|r| json!({"id":r["id"],"name":r["name"]}))
                .collect::<Vec<_>>()
        )
    })
}

pub(in super::super) fn no_4k(value: &Value) -> Result<(), ApiError> {
    let q = &value["quality"];
    let resolution = q["resolution"].as_u64().ok_or(ApiError::INVALID_RESPONSE)?;
    let name = q["name"]
        .as_str()
        .ok_or(ApiError::INVALID_RESPONSE)?
        .to_ascii_lowercase();

    if resolution == 0
        || resolution > 1080
        || name.contains("2160")
        || name.contains("4k")
        || name.contains("uhd")
    {
        return Err(ApiError::UNSAFE_SEARCH_PROFILE);
    }

    Ok(())
}

pub(super) fn episode_ids(row: &Value, episodes: &[Episode]) -> Vec<u32> {
    if let Some(ids) = row["episodeIds"].as_array() {
        return ids
            .iter()
            .filter_map(Value::as_u64)
            .filter_map(|n| u32::try_from(n).ok())
            .collect();
    }

    if row["mappedSeriesId"].as_u64().is_some_and(|id| {
        episodes
            .first()
            .is_some_and(|e| u64::from(e.series_id) != id)
    }) {
        return Vec::new();
    }

    let season = row["mappedSeasonNumber"]
        .as_u64()
        .or_else(|| row["seasonNumber"].as_u64());
    let numbers = row["mappedEpisodeNumbers"]
        .as_array()
        .or_else(|| row["episodeNumbers"].as_array());

    episodes
        .iter()
        .filter(|e| {
            season == Some(u64::from(e.season_number))
                && (row["fullSeason"] == true
                    || numbers
                        .is_some_and(|n| n.iter().any(|n| n.as_u64() == Some(u64::from(e.number)))))
        })
        .map(|e| e.id)
        .collect()
}

fn safe_url(value: Option<&str>) -> Option<String> {
    let mut url = url::Url::parse(value?).ok()?;

    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }

    if url.query_pairs().any(|(k, _)| {
        ["apikey", "api_key", "token", "passkey", "key"].contains(&k.to_ascii_lowercase().as_str())
    }) {
        url.set_query(None);
    }

    Some(url.into())
}

pub(super) fn grab_arguments(
    kind: MediaType,
    scope: &Scope,
    release: &Value,
    episodes: &[Episode],
    maximum: usize,
) -> Value {
    if release["mapped_item_id"]
        .as_u64()
        .is_some_and(|id| id > 0 && id != u64::from(scope.item_id))
    {
        return Value::Null;
    }

    let mut args = json!({"source":scope.source,"item_id":scope.item_id,
        "guid":release["guid"],"indexer_id":release["indexer_id"]});

    if kind == MediaType::Movie {
        return args;
    }

    if let Some(season) = scope.season {
        args["season"] = json!(season);
    } else if !scope.episode_ids.is_empty() {
        args["episode_ids"] = json!(scope.episode_ids);
    } else if let Some(ids) = release["mapped_episode_ids"].as_array().filter(|ids| {
        !ids.is_empty()
            && ids.len() <= maximum
            && ids.iter().all(|id| {
                episodes
                    .iter()
                    .any(|e| id.as_u64() == Some(u64::from(e.id)))
            })
    }) {
        args["episode_ids"] = json!(ids);
    } else if let Some(season) = release["mapped_season"].as_u64() {
        args["season"] = json!(season);
    } else {
        return Value::Null;
    }

    args
}
