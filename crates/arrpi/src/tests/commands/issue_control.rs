//! Comments and closures require persisted native evidence, never optimistic POST receipts.
use super::{CLIENT_KEY, Ordering, StatusCode, call, json, response_json, setup};

#[tokio::test]
async fn comment_is_visible_in_a_fresh_issue_list_without_closing_issue() {
    let (api, _native, _state) = setup().await;
    let result = response_json(
        call(
            &api,
            CLIENT_KEY,
            "comment_issue",
            json!({"issue_id":8,"message":"Still investigating; this is not fixed."}),
        )
        .await,
    )
    .await;

    assert_eq!(result["comment_id"], 1);
    assert_eq!(result["status"], 1);
    assert_eq!(result["created_at"], "2026-12-11T00:00:00Z");
    let list =
        response_json(call(&api, CLIENT_KEY, "list_issues", json!({"no_cache":true})).await).await;

    assert_eq!(list["items"][0]["comments"][0]["id"], result["comment_id"]);
    assert_eq!(list["items"][0]["status_name"], "open");
}

#[tokio::test]
async fn reason_is_required_and_nonfixed_closure_cannot_claim_a_fix() {
    let (api, _native, state) = setup().await;

    for input in [
        json!({"issue_id":8}),
        json!({"issue_id":8,"reason":"looks_good"}),
    ] {
        assert_eq!(
            call(&api, CLIENT_KEY, "close_issue", input).await.status(),
            StatusCode::BAD_REQUEST
        );
    }

    let result = response_json(
        call(
            &api,
            CLIENT_KEY,
            "close_issue",
            json!({"issue_id":8,"reason":"external","message":"Waiting for a new release"}),
        )
        .await,
    )
    .await;

    assert_eq!(result["reason"], "external");
    assert_eq!(result["fixed"], false);
    assert_eq!(result["status"], 2);
    assert!(
        result["native_status_semantics"]
            .as_str()
            .expect("semantics")
            .contains("does not establish a fix")
    );
    assert_eq!(
        result["comments"][0]["message"],
        "[arrpi-close:external] Waiting for a new release"
    );
    let reopened =
        response_json(call(&api, CLIENT_KEY, "reopen_issue", json!({"issue_id":8})).await).await;

    assert_eq!(reopened["status"], 1);
    assert_eq!(reopened["closed"], false);
    assert_eq!(reopened["fixed"], serde_json::Value::Null);
    assert!(
        state
            .calls
            .lock()
            .await
            .iter()
            .any(|(path, _, _)| path.ends_with("/8/open"))
    );
}

#[tokio::test]
async fn only_owned_resolved_issues_can_be_reopened_or_commented() {
    let (api, _native, state) = setup().await;

    assert_eq!(
        call(&api, CLIENT_KEY, "reopen_issue", json!({"issue_id":8}))
            .await
            .status(),
        StatusCode::CONFLICT
    );

    for name in ["reopen_issue", "comment_issue", "close_issue"] {
        let input = match name {
            "comment_issue" => json!({"issue_id":99,"message":"test"}),
            "close_issue" => json!({"issue_id":99,"reason":"duplicate"}),
            _ => json!({"issue_id":99}),
        };

        assert_eq!(
            call(&api, CLIENT_KEY, name, input).await.status(),
            StatusCode::FORBIDDEN
        );
    }

    assert!(
        !state
            .calls
            .lock()
            .await
            .iter()
            .any(|(path, _, body)| path.contains("/99/") && !body.is_null())
    );
}

#[tokio::test]
async fn phantom_issue_receipt_is_unknown_not_a_successful_nonexistent_id() {
    let (api, _native, state) = setup().await;

    state.phantom_issue.store(true, Ordering::Relaxed);
    let response=call(&api,CLIENT_KEY,"report_issue",json!({"media_type":"movie","tmdb_id":42,"category":"other","message":"Test phantom response"})).await;

    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let result = response_json(response).await;

    assert_eq!(result["code"], "unknown_outcome");
    assert!(result.get("issue_id").is_none());
    assert_eq!(
        state
            .calls
            .lock()
            .await
            .iter()
            .filter(|(p, _, b)| p == "/api/v1/issue" && !b.is_null())
            .count(),
        1
    );
}

#[tokio::test]
async fn ignored_comment_is_unknown_and_is_not_retried() {
    let (api, _native, state) = setup().await;

    state.ghost_comment.store(true, Ordering::Relaxed);
    let response = call(
        &api,
        CLIENT_KEY,
        "comment_issue",
        json!({"issue_id":8,"message":"Not persisted"}),
    )
    .await;

    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let result = response_json(response).await;

    assert_eq!(result["code"], "unknown_outcome");
    assert!(result.get("comment_id").is_none());
    assert_eq!(
        state
            .calls
            .lock()
            .await
            .iter()
            .filter(|(p, _, b)| p.ends_with("/comment") && !b.is_null())
            .count(),
        1
    );
}
