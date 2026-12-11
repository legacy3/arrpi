//! Native release inspection and explicit write acceptance, through the real HTTP executor.
mod fixture;
use axum::http::StatusCode;
use fixture::{Native, call, fixture};
use serde_json::{Value, json};
use std::sync::{Arc, atomic::Ordering};

#[tokio::test]
async fn rejected_releases_are_visible_and_listing_never_changes_queue() {
    let state = Arc::new(Native::default());

    state
        .queue
        .lock()
        .await
        .push(json!({"downloadId":"existing-job"}));
    let before = state.queue.lock().await.clone();
    let (_native, api) = fixture(&["shows:library-view"], Arc::clone(&state)).await;
    let (status,result)=call(&api,"list_releases",json!({"source":"shows","item_id":30,"episode_ids":[2865],"min_seeders":999,"no_cache":true})).await;

    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["summary"]["candidates"], 3);
    assert_eq!(result["summary"]["accepted"], 1);
    assert_eq!(result["summary"]["rejected"], 2);
    assert_eq!(result["items"][1]["rejections"][1], "Unknown Series");
    assert_eq!(result["items"][0]["mapped_episode_ids"], json!([2865]));
    assert_eq!(
        result["items"][0]["info_url"],
        "https://indexer.example/release/123"
    );
    assert!(!result.to_string().contains("fake-private-key"));
    assert_eq!(*state.queue.lock().await, before);
    assert!(state.posts.lock().await.is_empty());
    state.no_releases.store(true, Ordering::Relaxed);
    let (_, empty) = call(
        &api,
        "list_releases",
        json!({"source":"shows","item_id":30,"episode_ids":[2865]}),
    )
    .await;

    assert_eq!(empty["summary"]["candidates"], 0);
}

#[tokio::test]
async fn whole_series_uses_season_search_and_pagination_preserves_rejection_totals() {
    let state = Arc::new(Native::default());
    let (_n, api) = fixture(&["shows:library-view"], Arc::clone(&state)).await;
    let (_, first) = call(
        &api,
        "list_releases",
        json!({"source":"shows","item_id":30,"limit":1}),
    )
    .await;

    assert_eq!(first["items"].as_array().expect("items").len(), 1);
    assert_eq!(first["summary"]["rejected"], 2);
    assert_eq!(first["next_offset"], 1);
    assert!(
        state
            .queries
            .lock()
            .await
            .iter()
            .any(|(p, q)| p.ends_with("release") && q == "seriesId=30&seasonNumber=7")
    );
    let (_, next) = call(
        &api,
        "list_releases",
        json!({"source":"shows","item_id":30,"limit":2,"offset":1}),
    )
    .await;

    assert_eq!(next["items"][0]["rejected"], true);
}

#[tokio::test]
async fn grab_defaults_to_preview_and_success_is_derived_from_new_queue_entry() {
    let state = Arc::new(Native::default());
    let (_n, api) = fixture(&["shows:release-grab"], Arc::clone(&state)).await;
    let mut args =
        json!({"source":"shows","item_id":30,"episode_ids":[2865],"guid":"good","indexerId":2});
    let (_, preview) = call(&api, "grab_release", args.clone()).await;

    assert_eq!(preview["dry_run"], true);
    assert!(state.posts.lock().await.is_empty());
    args["confirm"] = json!(true);
    let (status, result) = call(&api, "grab_release", args).await;

    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["grabbed"], true);
    assert_eq!(result["download_id"], "SABnzbd_nzo_fixture");
    assert_eq!(result["queue_position"], 2);
    assert_eq!(state.posts.lock().await.len(), 1);
}

#[tokio::test]
async fn bad_guids_errors_and_unobserved_grabs_never_report_success_or_retry() {
    let state = Arc::new(Native::default());
    let (_n, api) = fixture(&["shows:release-grab"], Arc::clone(&state)).await;
    let mut args = json!({"source":"shows","item_id":30,"episode_ids":[2865],"guid":"invented","indexer_id":2,"confirm":true});

    assert_eq!(
        call(&api, "grab_release", args.clone()).await.0,
        StatusCode::NOT_FOUND
    );
    assert!(state.posts.lock().await.is_empty());
    args["guid"] = json!("good");
    state.reject_grab.store(true, Ordering::Relaxed);
    let (status, result) = call(&api, "grab_release", args.clone()).await;

    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(result["code"], "upstream_invalid_arguments");
    state.reject_grab.store(false, Ordering::Relaxed);
    state.ghost_grab.store(true, Ordering::Relaxed);
    let (status, result) = call(&api, "grab_release", args).await;

    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(result["code"], "unknown_outcome");
    assert_eq!(result["automatic_retry"], false);
    assert_eq!(state.posts.lock().await.len(), 2);
}

#[tokio::test]
async fn no_4k_grabs_and_read_grants_cannot_write() {
    let state = Arc::new(Native::default());
    let (_n, api) = fixture(
        &["shows:release-grab", "shows:library-view"],
        Arc::clone(&state),
    )
    .await;
    let mut args = json!({"source":"shows","item_id":30,"episode_ids":[2865],"guid":"uhd","indexer_id":2,"confirm":true});

    assert_eq!(
        call(&api, "grab_release", args.clone()).await.1["code"],
        "unsafe_search_profile"
    );
    args["guid"] = json!("good");
    state.uhd_profile.store(true, Ordering::Relaxed);
    assert_eq!(
        call(&api, "grab_release", args.clone()).await.1["code"],
        "unsafe_search_profile"
    );
    let (_n, reader) = fixture(&["shows:library-view"], Arc::clone(&state)).await;

    assert_eq!(
        call(&reader, "grab_release", args).await.0,
        StatusCode::FORBIDDEN
    );
    assert!(state.posts.lock().await.is_empty());
}

#[tokio::test]
async fn indexer_read_omits_fields_and_distinguishes_automatic_interactive_flags() {
    let state = Arc::new(Native::default());
    let (_n, api) = fixture(&["shows:library-view"], state).await;
    let (_, result) = call(
        &api,
        "list_indexers",
        json!({"source":"shows","no_cache":true}),
    )
    .await;

    assert_eq!(result["items"][0]["enableSearch"], true);
    assert_eq!(result["items"][0]["enableAutomaticSearch"], false);
    assert!(!result.to_string().contains("fake-private-key"));
}

async fn scan(api: &super::Server) -> Value {
    let (status, result) = call(
        api,
        "manual_import",
        json!({"source":"shows","item_id":30,"action":"scan","folder":"/downloads/Fictional Pack"}),
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{result}");
    result
}

fn import(file: &Value) -> Value {
    json!({"source":"shows","item_id":30,"action":"import","folder":"/downloads/Fictional Pack","files":[file]})
}

#[tokio::test]
async fn scan_maps_season_pack_files_and_import_defaults_to_dry_run() {
    let state = Arc::new(Native::default());
    let (_n, api) = fixture(&["shows:library-import"], Arc::clone(&state)).await;
    let result = scan(&api).await;

    assert_eq!(result["items"][0]["episode_ids"], json!([2865]));
    assert_eq!(result["items"][1]["episode_ids"], json!([2864]));
    assert_eq!(result["items"][2]["eligible"], false);
    let args = import(&result["items"][0]["file"]);

    assert_eq!(
        call(&api, "manual_import", args.clone()).await.1["dry_run"],
        true
    );
    assert!(state.posts.lock().await.is_empty());
    let mut confirmed = args;

    confirmed["confirm"] = json!(true);
    let (status, done) = call(&api, "manual_import", confirmed).await;

    assert_eq!(status, StatusCode::OK, "{done}");
    assert_eq!(done["imported_count"], 1);
    assert_eq!(done["outcomes"][0]["imported"], true);
    assert_eq!(done["import_mode"], "copy");
    let posts = state.posts.lock().await;

    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].1["files"][0]["episodeIds"], json!([2865]));
}

#[tokio::test]
async fn forged_cross_series_or_changed_scan_files_never_dispatch() {
    let state = Arc::new(Native::default());
    let (_n, api) = fixture(&["shows:library-import"], Arc::clone(&state)).await;
    let result = scan(&api).await;

    for (field, value) in [
        ("episode_ids", json!([999])),
        ("path", json!("/outside/secret.mkv")),
        ("scan_token", json!("invented")),
    ] {
        let mut file = result["items"][0]["file"].clone();

        file[field] = value;
        let mut args = import(&file);

        args["confirm"] = json!(true);
        assert_eq!(
            call(&api, "manual_import", args).await.0,
            StatusCode::BAD_REQUEST
        );
    }

    let mut args = import(&result["items"][2]["file"]);

    args["confirm"] = json!(true);
    assert_eq!(
        call(&api, "manual_import", args).await.0,
        StatusCode::BAD_REQUEST
    );
    assert!(state.posts.lock().await.is_empty());
}

#[tokio::test]
async fn completed_import_without_files_is_uncertain_and_never_resubmitted() {
    let state = Arc::new(Native::default());

    state.ghost_import.store(true, Ordering::Relaxed);
    let (_n, api) = fixture(&["shows:library-import"], Arc::clone(&state)).await;
    let result = scan(&api).await;
    let mut args = import(&result["items"][0]["file"]);

    args["confirm"] = json!(true);
    let (_, done) = call(&api, "manual_import", args).await;

    assert_eq!(done["code"], "unknown_outcome");
    assert_eq!(done["successful"], false);
    assert_eq!(done["complete"], false);
    assert_eq!(done["imported_count"], 0);
    assert_eq!(state.posts.lock().await.len(), 1);
}

#[tokio::test]
async fn automatic_search_completion_explains_zero_grabs() {
    let state = Arc::new(Native::default());
    let (_n, api) = fixture(&["shows:library-search"], Arc::clone(&state)).await;

    let (_, receipt) = call(
        &api,
        "search_releases",
        json!({"source":"shows","item_id":30,"episode_ids":[2865]}),
    )
    .await;
    let status_args = json!({"source":"shows","command_id":77});

    state.no_releases.store(true, Ordering::Relaxed);
    let (_, empty) = call(&api, "media_command_status", status_args.clone()).await;

    assert_eq!(receipt["grabbed"], 0);
    assert_eq!(receipt["successful"], false);
    assert_eq!(empty["grabbed"], 0);
    assert_eq!(empty["reason"], "no_releases");
    assert_eq!(empty["successful"], false);
    state.no_releases.store(false, Ordering::Relaxed);
    state.all_rejected.store(true, Ordering::Relaxed);
    let (_, rejected) = call(&api, "media_command_status", status_args).await;

    assert_eq!(rejected["reason"], "all_rejected");
    assert!(
        rejected["releases"]["summary"]["rejection_reasons"]
            .get("Unknown Series")
            .is_some()
    );
    assert_eq!(state.posts.lock().await.len(), 1);
}

#[tokio::test]
async fn movie_listing_grab_and_copy_import_use_movie_coordinates() {
    let state = Arc::new(Native::default());
    let (_n, api) = fixture(
        &[
            "movies:library-view",
            "movies:release-grab",
            "movies:library-import",
        ],
        Arc::clone(&state),
    )
    .await;
    let (_, listing) = call(
        &api,
        "list_releases",
        json!({"source":"movies","item_id":30}),
    )
    .await;

    assert_eq!(listing["summary"]["candidates"], 3);
    let (_, grabbed) = call(
        &api,
        "grab_release",
        json!({"source":"movies","item_id":30,"guid":"good","indexer_id":2,"confirm":true}),
    )
    .await;

    assert_eq!(grabbed["grabbed"], true);
    let (_,scan)=call(&api,"manual_import",json!({"source":"movies","item_id":30,"action":"scan","folder":"/downloads/Fictional Pack"})).await;
    let (status,result)=call(&api,"manual_import",json!({"source":"movies","item_id":30,"action":"import","folder":"/downloads/Fictional Pack","files":[scan["items"][0]["file"]],"confirm":true})).await;

    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["imported_count"], 1);
    let posts = state.posts.lock().await;

    assert_eq!(posts.len(), 2);
    assert_eq!(posts[1].1["files"][0]["movieId"], 30);
    assert!(posts[1].1["files"][0].get("seriesId").is_none());
}

#[tokio::test]
async fn import_poll_timeout_preserves_command_id_and_never_resubmits() {
    let state = Arc::new(Native::default());

    state.pending_import.store(true, Ordering::Relaxed);
    let (_n, api) = fixture(&["shows:library-import"], Arc::clone(&state)).await;
    let scan = scan(&api).await;
    let mut args = import(&scan["items"][0]["file"]);

    args["confirm"] = json!(true);
    let (status, result) = call(&api, "manual_import", args).await;

    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(result["code"], "unknown_outcome");
    assert_eq!(result["command_id"], 77);
    assert_eq!(state.posts.lock().await.len(), 1);
}

#[tokio::test]
async fn unrecognized_fields_and_cross_item_episodes_are_refused_before_any_mutation() {
    let state = Arc::new(Native::default());
    let (_n, api) = fixture(
        &["shows:release-grab", "shows:library-view"],
        Arc::clone(&state),
    )
    .await;

    for input in [
        json!({"source":"shows","item_id":30,"episode_ids":[999]}),
        json!({"source":"shows","item_id":30,"unexpected":true}),
        json!({"source":"shows","item_id":30,"episode_ids":[2865],"season":7}),
    ] {
        assert_eq!(
            call(&api, "list_releases", input).await.0,
            StatusCode::BAD_REQUEST
        );
    }

    assert!(state.posts.lock().await.is_empty());
}

#[tokio::test]
async fn unrelated_native_history_cannot_prove_an_import() {
    let state = Arc::new(Native::default());

    state.ghost_import.store(true, Ordering::Relaxed);
    state.history.lock().await.push(json!({
        "seriesId":31,"episodeId":2865,"eventType":"downloadFolderImported",
        "date":"2026-12-11T00:00:30Z",
        "data":{"droppedPath":"/downloads/Fictional Pack/Fictional.S07E08.mkv","fileId":"90","size":"1024"}
    }));
    let (_n, api) = fixture(&["shows:library-import"], Arc::clone(&state)).await;
    let scan = scan(&api).await;
    let mut args = import(&scan["items"][0]["file"]);

    args["confirm"] = json!(true);
    let (_, result) = call(&api, "manual_import", args).await;

    assert_eq!(result["code"], "unknown_outcome");
    assert_eq!(result["imported_count"], 0);
    assert_eq!(state.posts.lock().await.len(), 1);
}

#[tokio::test]
async fn unscoped_tv_grab_never_searches_seasons_or_posts() {
    let state = Arc::new(Native::default());
    let (_n, api) = fixture(&["shows:release-grab"], Arc::clone(&state)).await;
    let (status, value) = call(
        &api,
        "grab_release",
        json!({"source":"shows","item_id":30,"guid":"good","indexer_id":2,"confirm":true}),
    )
    .await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(value["code"], "release_scope_required");
    assert_eq!(value["dispatched"], false);
    assert_eq!(value["retry_safe"], true);
    assert!(state.queries.lock().await.is_empty());
    assert!(state.posts.lock().await.is_empty());
}

#[tokio::test]
async fn whole_series_listing_supplies_narrow_preview_and_confirm_arguments() {
    let state = Arc::new(Native::default());
    let (_n, api) = fixture(
        &["shows:release-grab", "shows:library-view"],
        Arc::clone(&state),
    )
    .await;
    let (_, listing) = call(
        &api,
        "list_releases",
        json!({"source":"shows","item_id":30}),
    )
    .await;
    let mut args = listing["items"][0]["grab_arguments"].clone();

    assert_eq!(args["episode_ids"], json!([2865]));
    let (_, preview) = call(&api, "grab_release", args.clone()).await;

    assert_eq!(preview["dry_run"], true);
    assert!(state.posts.lock().await.is_empty());
    args["confirm"] = json!(true);
    let (_, grabbed) = call(&api, "grab_release", args).await;

    assert_eq!(grabbed["grabbed"], true);
    let queries = state.queries.lock().await;
    let releases: Vec<_> = queries
        .iter()
        .filter(|(p, q)| p.ends_with("release") && !q.is_empty())
        .collect();

    assert_eq!(releases.len(), 3);
    assert!(
        releases
            .iter()
            .skip(1)
            .all(|(_, q)| q == "seriesId=30&episodeId=2865")
    );
    assert_eq!(state.posts.lock().await.len(), 1);
}

#[tokio::test]
async fn grab_time_budget_distinguishes_preflight_from_dispatched_uncertainty() {
    for dispatched in [false, true] {
        let state = Arc::new(Native::default());

        state
            .slow_release_read
            .store(!dispatched, Ordering::Relaxed);
        state
            .slow_release_reply
            .store(dispatched, Ordering::Relaxed);
        let (_n, api) = fixture(&["shows:release-grab"], Arc::clone(&state)).await;
        let (status,value) = call(&api,"grab_release",json!({"source":"shows","item_id":30,"episode_ids":[2865],"guid":"good","indexer_id":2,"confirm":true})).await;

        assert_eq!(
            value["code"],
            if dispatched {
                "unknown_outcome"
            } else {
                "upstream_timeout"
            }
        );
        assert_eq!(
            status,
            if dispatched {
                StatusCode::BAD_GATEWAY
            } else {
                StatusCode::GATEWAY_TIMEOUT
            }
        );
        assert_eq!(state.posts.lock().await.len(), usize::from(dispatched));
        assert_eq!(state.queue.lock().await.len(), usize::from(dispatched));

        if dispatched {
            assert_eq!(value["automatic_retry"], false);
        }
    }
}
