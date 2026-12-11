//! Stateful issue persistence for account-command integration tests.
use super::{Native, Ordering, Response, StatusCode, Value, json, native_json};
use axum::http::Method;
pub(super) async fn reply(
    state: &Native,
    path: &str,
    method: &Method,
    id: u64,
    body: &Value,
) -> Option<Response> {
    let value = match path {
        "/api/v1/issue" if *method == Method::POST => {
            assert_eq!(body["mediaId"], 900);
            let row = json!({"id":8,"createdBy":{"id":id},"status":1,"issueType":body["issueType"],"media":{"id":900,"tmdbId":42},"problemSeason":body["problemSeason"],"problemEpisode":body["problemEpisode"],"comments":[{"id":1,"user":{"id":id},"message":body["message"],"createdAt":"2026-12-11T00:00:00Z"}]});

            if !state.phantom_issue.load(Ordering::Relaxed) {
                state.issues.lock().await.insert(id, row.clone());
            }

            row
        }

        "/api/v1/issue/8"
        | "/api/v1/issue/8/resolved"
        | "/api/v1/issue/8/open"
        | "/api/v1/issue/8/comment" => {
            if path == "/api/v1/issue/8" && state.phantom_issue.load(Ordering::Relaxed) {
                return Some(native_json(
                    StatusCode::NOT_FOUND,
                    &json!({"error":"missing"}),
                ));
            }

            let mut rows = state.issues.lock().await;
            let row=rows.entry(id).or_insert_with(||json!({"id":8,"createdBy":{"id":id},"status":1,"issueType":4,"media":{"id":900,"tmdbId":42},"comments":[]}));

            if *method == Method::POST {
                if path.ends_with("/comment") && !state.ghost_comment.load(Ordering::Relaxed) {
                    let comments = row["comments"].as_array_mut().expect("comments");

                    comments.push(json!({"id":comments.len()+1,"user":{"id":id},"message":body["message"],"createdAt":"2026-12-11T00:00:00Z"}));
                } else if !path.ends_with("/comment") {
                    row["status"] = json!(if path.ends_with("/open") { 1 } else { 2 });
                }
            }

            row.clone()
        }

        "/api/v1/issue/99" => json!({"id":99,"createdBy":{"id":999},"status":1,"issueType":4}),

        "/api/v1/issue" => {
            let owned = state
                .issues
                .lock()
                .await
                .get(&id)
                .cloned()
                .into_iter()
                .collect::<Vec<_>>();

            json!({"pageInfo":{"page":1,"pages":1,"results":owned.len()},"results":owned})
        }

        _ => return None,
    };

    Some(native_json(StatusCode::OK, &value))
}
