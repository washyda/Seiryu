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

#[tokio::test]
async fn create_only_reserves_the_normalized_script_path() {
    let srv = TestServer::start().await;
    let token = srv.setup_admin().await;
    let save = |path: &str, content: &str, create_only: bool| {
        srv.client.put(format!("{}/api/v1/scripts/content", srv.base_url))
            .bearer_auth(&token)
            .json(&json!({"path":path, "content":content, "create_only":create_only}))
            .send()
    };
    let (first, second) = tokio::join!(
        save("daily/check.sh", "echo first", true),
        save("daily/./check.sh", "echo second", true),
    );
    let (a, b) = (first.unwrap().status().as_u16(), second.unwrap().status().as_u16());
    assert!(matches!((a, b), (200, 409) | (409, 200)));
    let path = srv.state.config.scripts_dir().join("daily/check.sh");
    let winner = if a == 200 { "echo first" } else { "echo second" };
    assert_eq!(tokio::fs::read_to_string(&path).await.unwrap(), winner);
    assert_eq!(save("daily/check.sh", "echo edited", false).await.unwrap().status(), 200);
    assert_eq!(tokio::fs::read_to_string(path).await.unwrap(), "echo edited");
}

#[tokio::test]
async fn rename_rejects_a_destination_reserved_by_a_task() {
    let srv = TestServer::start().await;
    let token = srv.setup_admin().await;
    for path in ["a.sh", "b.sh"] {
        let saved = srv.client.put(format!("{}/api/v1/scripts/content", srv.base_url))
            .bearer_auth(&token)
            .json(&json!({"path":path, "content":format!("echo {path}")}))
            .send().await.unwrap();
        assert_eq!(saved.status(), 200);
    }
    let dir = srv.state.config.scripts_dir();
    std::fs::remove_file(dir.join("b.sh")).unwrap();
    let result = srv.client.post(format!("{}/api/v1/scripts/rename", srv.base_url))
        .bearer_auth(&token).json(&json!({"from":"a.sh", "to":"b.sh"}))
        .send().await.unwrap();
    assert_eq!(result.status(), 409);
    assert_eq!(std::fs::read_to_string(dir.join("a.sh")).unwrap(), "echo a.sh");
    assert!(!dir.join("b.sh").exists());
}

#[tokio::test]
async fn failed_file_removal_preserves_task_and_history() {
    let srv = TestServer::start().await;
    let token = srv.setup_admin().await;
    let saved: Value = srv.client.put(format!("{}/api/v1/scripts/content", srv.base_url))
        .bearer_auth(&token).json(&json!({"path":"job.sh","content":"echo ok"}))
        .send().await.unwrap().json().await.unwrap();
    let id = saved["task"]["id"].as_str().unwrap();
    sqlx::query("INSERT INTO task_runs (id,task_id,trigger_type,status,started_at,log_path) VALUES ('previous',?,'manual','success','now','log')")
        .bind(id).execute(&srv.state.pool).await.unwrap();
    let file = srv.state.config.scripts_dir().join("job.sh");
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    let result = srv.client.delete(format!("{}/api/v1/scripts?path=job.sh", srv.base_url))
        .bearer_auth(token).send().await.unwrap();
    assert_eq!(result.status(), 409);
    let retained: String = sqlx::query_scalar("SELECT t.id FROM tasks t JOIN task_runs r ON t.id=r.task_id WHERE r.id='previous'")
        .fetch_one(&srv.state.pool).await.unwrap();
    assert_eq!(retained, id);
    assert!(file.is_dir());
}
