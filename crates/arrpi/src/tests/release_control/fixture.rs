//! Stateful native contract fixtures: every claimed mutation must survive a new GET.
use super::super::{CLIENT_KEY, Server, server};
use crate::{config::Config, proxy::Gateway};
use axum::{
    Json, Router,
    extract::{Request, State},
    http::StatusCode,
    routing::any,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::sync::Mutex;

#[derive(Debug, Default)]
pub(super) struct Native {
    pub posts: Mutex<Vec<(String, Value)>>,
    pub queries: Mutex<Vec<(String, String)>>,
    pub queue: Mutex<Vec<Value>>,
    pub history: Mutex<Vec<Value>>,
    pub command: Mutex<Value>,
    pub no_releases: AtomicBool,
    pub all_rejected: AtomicBool,
    pub reject_grab: AtomicBool,
    pub ghost_grab: AtomicBool,
    pub ghost_import: AtomicBool,
    pub uhd_profile: AtomicBool,
    pub pending_import: AtomicBool,
    pub slow_release_read: AtomicBool,
    pub slow_release_reply: AtomicBool,
}

pub(super) fn quality(resolution: u32) -> Value {
    json!({"quality":{"id":3,"name":format!("WEBDL-{resolution}p"),"resolution":resolution,"source":"web"},"revision":{"version":1,"real":0,"isRepack":false}})
}

fn episode(id: u32, file: u64) -> Value {
    json!({"id":id,"seriesId":30,"seasonNumber":7,"episodeNumber":if id==2865 {8}else{7},"title":"Fictional episode",
        "monitored":true,"hasFile":file>0,"episodeFileId":file,"airDateUtc":"2026-11-29T00:00:00Z"})
}

fn release(guid: &str, rejected: bool) -> Value {
    json!({"guid":guid,"indexerId":2,"indexer":"Fictional NZB indexer","title":format!("Fictional.S07E08.1080p.{guid}"),
        "protocol":"usenet","size":1024,"quality":quality(if guid=="uhd" {2160}else{1080}),
        "languages":[{"id":1,"name":"English"}],"ageHours":10.5,"seeders":null,"leechers":null,
        "rejected":rejected,"rejections":if rejected {vec!["Quality for release in queue is of equal or higher preference","Unknown Series"]}else{vec![]},
        "infoUrl":"https://indexer.example/release/123?apikey=fake-private-key","downloadUrl":"https://private/download?apikey=fake-private-key",
        "mappedSeriesId":30,"mappedSeasonNumber":7,"mappedEpisodeNumbers":[8],"episodeIds":[2865]})
}

fn file(id: u32, series: u32) -> Value {
    json!({"id":id,"path":format!("/downloads/Fictional Pack/Fictional.S07E{}.mkv",if id==2865 {"08"}else{"07"}),
        "series":{"id":series,"title":"Fictional series"},"seasonNumber":7,"episodes":[{"id":id,"seriesId":series}],
        "size":1024,"releaseGroup":"Fictional","quality":quality(1080),"languages":[{"id":1,"name":"English"}],
        "downloadId":"ddl-job","rejections":[]})
}

async fn read(state: &Native, path: &str) -> Option<Value> {
    match path {
        "/api/v3/system/status" => Some(json!({"version":"4.0.20.3014"})),

        "/api/v3/series/30" | "/api/v3/movie/30" => Some(
            json!({"id":30,"title":"Fictional series","monitored":true,"qualityProfileId":3,"hasFile":false}),
        ),

        "/api/v3/qualityprofile" => Some(
            json!([{"id":3,"name":"Fictional profile","items":[{"allowed":true,"quality":{"resolution":if state.uhd_profile.load(Ordering::Relaxed){2160}else{1080}}}]}]),
        ),

        "/api/v3/episode" => Some(json!([episode(2864, 0), episode(2865, 0)])),

        "/api/v3/release" => Some(if state.no_releases.load(Ordering::Relaxed) {
            json!([])
        } else {
            json!([
                release("good", state.all_rejected.load(Ordering::Relaxed)),
                release("rejected", true),
                release("uhd", true)
            ])
        }),

        "/api/v3/indexer" => Some(
            json!([{"id":2,"name":"Fictional NZB indexer","protocol":"usenet","enableRss":true,"enableAutomaticSearch":false,"enableInteractiveSearch":true,"supportsSearch":true,"priority":25,"fields":[{"name":"apiKey","value":"fake-private-key"}]}]),
        ),

        "/api/v3/queue" => {
            let rows = state.queue.lock().await.clone();

            Some(json!({"records":rows,"totalRecords":rows.len()}))
        }

        "/api/v3/manualimport" => Some(json!([file(2865, 30), file(2864, 30), file(999, 31)])),

        "/api/v3/command/77" => {
            let command = state.command.lock().await.clone();

            Some(
                json!({"id":77,"name":command["name"],"body":command,"status":if state.pending_import.load(Ordering::Relaxed){"started"}else{"completed"},"queued":"2026-12-11T00:00:00Z","ended":"2026-12-11T00:01:00Z"}),
            )
        }

        _ => None,
    }
}

async fn library_file(state: &Native, path: &str) -> Option<Value> {
    let rows = state.history.lock().await;

    if let Some(id) = path
        .strip_prefix("/api/v3/episode/")
        .and_then(|s| s.parse::<u32>().ok())
    {
        let file = rows
            .iter()
            .find(|r| r["episodeId"] == id)
            .and_then(|r| r["data"]["fileId"].as_str())
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);

        return Some(episode(id, file));
    }

    if let Some(id) = path
        .strip_prefix("/api/v3/episodefile/")
        .and_then(|s| s.parse::<u64>().ok())
    {
        return Some(json!({"id":id,"seriesId":30,"size":1024}));
    }

    if path == "/api/v3/moviefile/90" {
        return Some(json!({"id":90,"movieId":30,"size":1024}));
    }

    None
}

async fn mutate(state: &Native, path: &str, body: &Value) -> StatusCode {
    if path == "/api/v3/release" {
        if state.reject_grab.load(Ordering::Relaxed) {
            return StatusCode::BAD_REQUEST;
        }

        if !state.ghost_grab.load(Ordering::Relaxed) {
            state.queue.lock().await.push(json!({"id":1,"seriesId":body["seriesId"],"movieId":body["movieId"],"title":body["title"],"downloadId":"SABnzbd_nzo_fixture","downloadClient":"SABnzbd","indexer":body["indexer"],"position":2}));
        }

        return StatusCode::OK;
    }

    if path != "/api/v3/command" {
        return StatusCode::NOT_FOUND;
    }

    *state.command.lock().await = body.clone();

    if body["name"] == "ManualImport"
        && !state.ghost_import.load(Ordering::Relaxed)
        && !state.pending_import.load(Ordering::Relaxed)
    {
        for (index, file) in body["files"].as_array().expect("files").iter().enumerate() {
            assert_eq!(body["importMode"], "copy");

            let ids = file["episodeIds"]
                .as_array()
                .cloned()
                .unwrap_or_else(|| vec![Value::Null]);

            for id in ids {
                state.history.lock().await.push(json!({"seriesId":file["seriesId"],"movieId":file["movieId"],"episodeId":id,"date":"2026-12-11T00:00:30Z","eventType":"downloadFolderImported","data":{"droppedPath":file["path"],"fileId":(90+index).to_string(),"size":"1024"}}));
            }
        }
    }

    StatusCode::CREATED
}

async fn native(State(state): State<Arc<Native>>, request: Request) -> (StatusCode, Json<Value>) {
    assert_eq!(request.headers()["x-api-key"], "fake-native-key");
    let path = request.uri().path().to_owned();
    let query = request.uri().query().unwrap_or_default().to_owned();

    state
        .queries
        .lock()
        .await
        .push((path.clone(), query.clone()));

    if request.method() == "POST" {
        let bytes = axum::body::to_bytes(request.into_body(), 1024 * 1024)
            .await
            .expect("body");
        let body: Value = serde_json::from_slice(&bytes).expect("JSON body");

        state.posts.lock().await.push((path.clone(), body.clone()));
        let status = mutate(&state, &path, &body).await;

        if path.ends_with("release") && state.slow_release_reply.load(Ordering::Relaxed) {
            tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        }

        let value = if path.ends_with("command") {
            json!({"id":77,"name":body["name"]})
        } else {
            body
        };

        return (status, Json(value));
    }

    if path == "/api/v3/history" {
        let query: BTreeMap<_, _> = url::form_urlencoded::parse(query.as_bytes())
            .into_owned()
            .collect();
        let rows = state
            .history
            .lock()
            .await
            .iter()
            .filter(|r| {
                query.get("eventType").is_none_or(|v| {
                    if v == "3" {
                        r["eventType"] == "downloadFolderImported"
                    } else {
                        r["eventType"] == "grabbed"
                    }
                })
            })
            .cloned()
            .collect::<Vec<_>>();

        return (
            StatusCode::OK,
            Json(json!({"records":rows,"totalRecords":rows.len()})),
        );
    }

    if path.ends_with("release") && state.slow_release_read.load(Ordering::Relaxed) {
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    }

    if let Some(mut value) = read(&state, &path).await {
        if query.contains("movieId=") && path.ends_with("/release") {
            for row in value.as_array_mut().expect("releases") {
                row["mappedMovieId"] = json!(30);
            }
        }

        if query.contains("movieId=") && path.ends_with("/manualimport") {
            value = json!([{"path":"/downloads/Fictional Pack/Fictional.Movie.mkv","size":1024,"movie":{"id":30},"quality":quality(1080),"languages":[{"id":1,"name":"English"}],"rejections":[]}]);
        }

        if path == "/api/v3/movie/30"
            && state
                .history
                .lock()
                .await
                .iter()
                .any(|r| r["movieId"] == 30)
        {
            value["movieFile"] = json!({"id":90});
        }

        return (StatusCode::OK, Json(value));
    }

    if let Some(value) = library_file(&state, &path).await {
        return (StatusCode::OK, Json(value));
    }

    (
        StatusCode::NOT_FOUND,
        Json(json!({"private":"not returned"})),
    )
}

pub(super) async fn fixture(grants: &[&str], state: Arc<Native>) -> (Server, Server) {
    let upstream = server(Router::new().fallback(any(native)).with_state(state)).await;
    let config:Config=serde_json::from_value(json!({"listen":"127.0.0.1:0","mcp":{"enabled":true,"limits":{"batch_timeout_seconds":1}},
        "seerr":{"url":upstream.url,"api_key":"fake-broker-key"},
        "sources":{"shows":{"kind":"sonarr","url":upstream.url,"api_key":"fake-native-key"},"movies":{"kind":"radarr","url":upstream.url,"api_key":"fake-native-key"}},
        "clients":[{"name":"test","key":CLIENT_KEY,"permissions":grants}]})).expect("config");

    config.validate().expect("valid grants");
    let api = server(crate::proxy::router(
        Gateway::new(&config, tokio::time::Instant::now).expect("gateway"),
    ))
    .await;

    (upstream, api)
}

pub(super) async fn call(api: &Server, name: &str, input: Value) -> (StatusCode, Value) {
    let response = reqwest::Client::new()
        .post(format!("{}v1/tools/{name}", api.url))
        .bearer_auth(CLIENT_KEY)
        .header("content-type", "application/json")
        .body(input.to_string())
        .send()
        .await
        .expect("tool");
    let status = response.status();
    let body = serde_json::from_slice(&response.bytes().await.expect("body")).expect("JSON result");

    (status, body)
}
