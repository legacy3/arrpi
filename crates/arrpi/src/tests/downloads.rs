//! Native lookup, command authorization and bearer delivery work without Plex or file streaming.
use super::{CLIENT_KEY, Server, server};
use crate::{config::Config, proxy::Gateway};
use arrpi_adapters::downloads::Issuer;
use axum::{
    Json, Router,
    extract::{Request, State},
    http::StatusCode,
    routing::any,
};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
#[derive(Default)]
struct Native {
    replaced: AtomicBool,
    reads: AtomicUsize,
}
async fn native(State(state): State<Arc<Native>>, request: Request) -> (StatusCode, Json<Value>) {
    assert_eq!(request.method(), "GET");
    assert_eq!(request.headers()["x-api-key"], "fake-native-key");
    state.reads.fetch_add(1, Ordering::Relaxed);
    let value = match request.uri().path() {
        "/api/v3/movie/7" => json!({"id":7,"movieFile":{"id":9}}),

        "/api/v3/movie/8" => json!({"id":8}),

        "/api/v3/episode/11" => json!({"id":11,"seriesId":7,"episodeFileId":9}),

        "/api/v3/episode/12" => json!({"id":12,"seriesId":88,"episodeFileId":9}),

        "/api/v3/moviefile/9" | "/api/v3/episodefile/9" => {
            json!({"id":9,"path":if state.replaced.load(Ordering::Relaxed){"/data/media/movies/replaced.mkv"}else{"/data/media/movies/Test Ä & Movie.mkv"},"size":9_876_543_210_u64})
        }

        _ => return (StatusCode::NOT_FOUND, Json(json!({}))),
    };

    (StatusCode::OK, Json(value))
}

async fn fixture(grants: &[&str], enabled: bool) -> (Server, Server, Arc<Native>) {
    let state = Arc::new(Native::default());
    let upstream = server(
        Router::new()
            .fallback(any(native))
            .with_state(Arc::clone(&state)),
    )
    .await;
    let mut document = json!({"listen":"127.0.0.1:0","mcp":{"enabled":true},"seerr":{"url":upstream.url,"api_key":"fake-broker-key"},"sources":{"movies":{"kind":"radarr","url":upstream.url,"api_key":"fake-native-key"},"shows":{"kind":"sonarr","url":upstream.url,"api_key":"fake-native-key"}},"clients":[{"name":"operator","key":CLIENT_KEY,"permissions":grants}]});

    if enabled {
        document["downloads"] = json!({"base_url":"https://example.test/downloads/","key":"fake-download-key-00000000000000000000000000000000","ttl_seconds":60,"roots":{"/data/media/":"/_files/"}});
    }

    let config: Config = serde_json::from_value(document).expect("config");

    config.validate().expect("validated");
    let mut gateway = Gateway::new(&config, tokio::time::Instant::now).expect("gateway");

    if let Some(policy) = config.downloads {
        let issuer = Issuer::new(policy, || 1000, &config.clients).expect("issuer");

        gateway.commands.downloads = Some(arrpi_core::downloads::Links::new(issuer.clone()));
        gateway.downloads = Some(issuer);
    }

    (upstream, server(crate::proxy::router(gateway)).await, state)
}

async fn call(api: &Server, input: Value) -> reqwest::Response {
    reqwest::Client::new()
        .post(format!("{}v1/tools/download_link", api.url))
        .bearer_auth(CLIENT_KEY)
        .json(&input)
        .send()
        .await
        .expect("command")
}

fn path(link: &Value) -> String {
    format!(
        "v1/downloads/{}",
        link["url"]
            .as_str()
            .expect("URL")
            .strip_prefix("https://example.test/downloads/")
            .expect("prefix")
    )
}

#[tokio::test]
async fn links_return_only_public_coordinates_and_redeem_to_internal_files() {
    let (_upstream, api, _state) =
        fixture(&["movies:library-download", "shows:library-download"], true).await;

    for input in [
        json!({"source":"movies","item_id":7}),
        json!({"source":"shows","item_id":7,"episode_id":11}),
    ] {
        let response = call(&api, input).await;

        assert_eq!(response.status(), StatusCode::OK);
        let link: Value = response.json().await.expect("link");

        assert_eq!(link["filename"], "Test Ä & Movie.mkv");
        assert_eq!(link["size_bytes"], 9_876_543_210_u64);
        assert!(!link.to_string().contains("/data/media/"));
        let response = reqwest::get(format!("{}{}", api.url, path(&link)))
            .await
            .expect("download auth");

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()["x-accel-redirect"],
            "/_files/movies/Test%20%C3%84%20%26%20Movie%2Emkv"
        );
        assert!(
            response.headers()["content-disposition"]
                .to_str()
                .expect("attachment")
                .contains("filename*=UTF-8''Test%20%C3%84%20%26%20Movie.mkv")
        );
        assert_eq!(response.bytes().await.expect("empty body").len(), 0);
    }
}

#[tokio::test]
async fn browsing_does_not_grant_downloads_and_disabled_delivery_has_no_tool() {
    for (grants, enabled) in [
        (&["movies:library-view"][..], true),
        (&["movies:library-download"][..], false),
    ] {
        let (_upstream, api, state) = fixture(grants, enabled).await;
        let response = call(&api, json!({"source":"movies","item_id":7})).await;

        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert_eq!(state.reads.load(Ordering::Relaxed), 0);
        let tools: Value = reqwest::Client::new()
            .get(format!("{}v1/tools", api.url))
            .bearer_auth(CLIENT_KEY)
            .send()
            .await
            .expect("catalog")
            .json()
            .await
            .expect("tools");

        assert!(
            !tools["tools"]
                .as_array()
                .expect("list")
                .iter()
                .any(|tool| tool["name"] == "download_link")
        );
    }
}

#[tokio::test]
async fn invalid_tokens_scopes_and_replaced_files_cannot_be_redeemed() {
    let (_upstream, api, state) =
        fixture(&["movies:library-download", "shows:library-download"], true).await;

    for input in [
        json!({"source":"movies","item_id":7,"episode_id":11}),
        json!({"source":"shows","item_id":7}),
        json!({"source":"shows","item_id":7,"episode_id":12}),
        json!({"source":"movies","item_id":8}),
        json!({"source":"movies","item_id":0}),
        json!({"source":"movies","item_id":7,"path":"/etc/passwd"}),
    ] {
        assert_ne!(call(&api, input).await.status(), StatusCode::OK);
    }

    let response = reqwest::get(format!("{}v1/downloads/invalid", api.url))
        .await
        .expect("bad token");

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let link: Value = call(&api, json!({"source":"movies","item_id":7}))
        .await
        .json()
        .await
        .expect("link");

    state.replaced.store(true, Ordering::Relaxed);
    let response = reqwest::get(format!("{}{}", api.url, path(&link)))
        .await
        .expect("replaced");

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}
