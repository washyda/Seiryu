mod common;

use std::time::Duration;

use common::TestServer;
use serde_json::{Value, json};

#[tokio::test]
async fn script_save_parses_qinglong_headers_and_hot_reloads_cron() {
    let srv = TestServer::start().await;
    let token = srv.setup_admin().await;

    // 1. Path traversal is rejected
    let bad_path = srv
        .client
        .put(format!("{}/api/v1/scripts/content", srv.base_url))
        .bearer_auth(&token)
        .json(&json!({
            "path": "../escape.sh",
            "content": "echo hi"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_path.status(), 400);

    // 2. Save Qinglong-formatted script -> auto creates task with parsed metadata
    let ql_script = r#"#!/usr/bin/env bash
# cron: 0 8 * * * checkin.sh
# new Env('每日签到任务')
# @timeout 90
echo "hello qinglong"
"#;

    let saved: Value = srv
        .client
        .put(format!("{}/api/v1/scripts/content", srv.base_url))
        .bearer_auth(&token)
        .json(&json!({
            "path": "daily/checkin.sh",
            "content": ql_script
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    assert_eq!(saved["task"]["name"], "每日签到任务");
    assert_eq!(saved["task"]["cron_expr"], "0 8 * * *");
    assert_eq!(saved["task"]["timeout_secs"], 90);
    assert_eq!(saved["task"]["runtime"], "shell");

    let task_id = saved["task"]["id"].as_str().unwrap().to_string();

    // 3. Hot-update cron to run every 1 second and verify scheduler triggers it automatically!
    let patched = srv
        .client
        .patch(format!("{}/api/v1/tasks/{}", srv.base_url, task_id))
        .bearer_auth(&token)
        .json(&json!({
            "cron_expr": "* * * * * *"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(patched.status(), 200);

    // Wait up to 4 seconds for cron trigger to execute and complete
    let mut fired = false;
    for _ in 0..20 {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let runs: Vec<Value> = srv
            .client
            .get(format!("{}/api/v1/runs?task_id={}", srv.base_url, task_id))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if runs
            .iter()
            .any(|r| r["trigger_type"] == "cron" && r["status"] == "success")
        {
            fired = true;
            break;
        }
    }
    assert!(fired, "Hot-reloaded cron task should have fired automatically");

    // 3b. Pin + labels + batch disable + rename script
    let pinned: Value = srv
        .client
        .patch(format!("{}/api/v1/tasks/{}", srv.base_url, task_id))
        .bearer_auth(&token)
        .json(&json!({ "pinned": true, "labels": "签到,每日" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(pinned["pinned"], 1);
    assert_eq!(pinned["labels"], "签到,每日");

    let batch_dis: Value = srv
        .client
        .post(format!("{}/api/v1/tasks/batch", srv.base_url))
        .bearer_auth(&token)
        .json(&json!({ "ids": [&task_id], "action": "disable" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(batch_dis["affected"], 1);

    let ren = srv
        .client
        .post(format!("{}/api/v1/scripts/rename", srv.base_url))
        .bearer_auth(&token)
        .json(&json!({ "from": "daily/checkin.sh", "to": "daily/checkin_v2.sh" }))
        .send()
        .await
        .unwrap();
    assert_eq!(ren.status(), 200);

    // 4. Delete script -> removes physical file and cascades task deletion
    let del = srv
        .client
        .delete(format!(
            "{}/api/v1/scripts?path=daily/checkin_v2.sh",
            srv.base_url
        ))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(del.status(), 200);

    let tasks: Vec<Value> = srv
        .client
        .get(format!("{}/api/v1/tasks", srv.base_url))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(tasks.is_empty());
}
