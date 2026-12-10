mod common;

use std::time::Duration;

use common::TestServer;
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio_tungstenite::connect_async;

#[tokio::test]
async fn runner_merges_envs_streams_ws_logs_and_supports_timeout_and_kill() {
    let srv = TestServer::start().await;
    let token = srv.setup_admin().await;

    // 1. Seed multi-account environment pool (same key merged + disabled skipped + custom delimiter)
    for (k, v, enabled, order) in [
        ("JD_COOKIE", "acct1", true, 1),
        ("JD_COOKIE", "acct2", true, 2),
        ("JD_COOKIE", "acct_disabled", false, 3),
        ("MULTI_LINE", "lineA", true, 1),
        ("MULTI_LINE", "lineB", true, 2),
    ] {
        let r = srv
            .client
            .post(format!("{}/api/v1/envs", srv.base_url))
            .bearer_auth(&token)
            .json(&json!({
                "key": k,
                "value": v,
                "enabled": enabled,
                "sort_order": order
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200);
    }

    let delim_resp = srv
        .client
        .put(format!("{}/api/v1/envs/delimiter/MULTI_LINE", srv.base_url))
        .bearer_auth(&token)
        .json(&json!({ "delimiter": "\\n" }))
        .send()
        .await
        .unwrap();
    assert_eq!(delim_resp.status(), 200);

    // 2. Save a shell script that prints merged envs + stderr + ANSI output
    let script = r#"#!/usr/bin/env bash
echo "COOKIE=$JD_COOKIE"
echo "LINE_COUNT=$(printf '%s\n' "$MULTI_LINE" | wc -l)"
echo "NOTIFY_URL=$SEIRYU_NOTIFY_URL"
sleep 0.15
echo "STDERR_CHECK" >&2
printf "\033[32mGREEN_OK\033[0m\n"
"#;
    let saved: Value = srv
        .client
        .put(format!("{}/api/v1/scripts/content", srv.base_url))
        .bearer_auth(&token)
        .json(&json!({ "path": "env_echo.sh", "content": script }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let task_id = saved["task"]["id"].as_str().unwrap().to_string();

    // 3. Trigger Run Now and connect WebSocket immediately
    let trigger: Value = srv
        .client
        .post(format!("{}/api/v1/tasks/{}/run", srv.base_url, task_id))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let run_id = trigger["run_id"].as_str().unwrap().to_string();

    // Query ?token= is rejected on WebSocket upgrades; must use single-use ?ticket=
    let legacy_ws_url = format!("{}/api/v1/ws/runs/{}?token={}", srv.ws_base_url, run_id, token);
    assert!(connect_async(&legacy_ws_url).await.is_err());

    let ticket_body: Value = srv
        .client
        .post(format!("{}/api/v1/auth/ws-ticket", srv.base_url))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let ticket = ticket_body["ticket"].as_str().unwrap();
    let ws_url = format!("{}/api/v1/ws/runs/{}?ticket={}", srv.ws_base_url, run_id, ticket);
    let (mut ws_stream, _) = connect_async(&ws_url).await.expect("ws connect");

    let mut received_lines = Vec::new();
    let mut final_status = None;

    while let Ok(Some(Ok(msg))) =
        tokio::time::timeout(Duration::from_secs(5), ws_stream.next()).await
    {
        if let tokio_tungstenite::tungstenite::Message::Text(txt) = msg {
            let evt: Value = serde_json::from_str(&txt).unwrap();
            match evt["type"].as_str() {
                Some("log") => {
                    received_lines.push(evt["line"].as_str().unwrap_or("").to_string());
                }
                Some("status") => {
                    final_status = Some(evt);
                    break;
                }
                _ => {}
            }
        }
    }

    let joined = received_lines.join("\n");
    assert!(joined.contains("COOKIE=acct1&acct2"), "got:\n{joined}");
    assert!(!joined.contains("acct_disabled"), "got:\n{joined}");
    assert!(joined.contains("LINE_COUNT=2"), "got:\n{joined}");
    assert!(joined.contains("STDERR_CHECK"), "got:\n{joined}");
    assert!(joined.contains("GREEN_OK"), "got:\n{joined}");

    let st = final_status.expect("final WS status frame");
    assert_eq!(st["status"], "success");
    assert_eq!(st["exit_code"], 0);

    // 4. Persisted log matches
    let log_text = srv
        .client
        .get(format!("{}/api/v1/runs/{}/log", srv.base_url, run_id))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(log_text.contains("COOKIE=acct1&acct2"));

    // 5. Timeout protection test (1s timeout on a 15s sleep script)
    let timeout_saved: Value = srv
        .client
        .put(format!("{}/api/v1/scripts/content", srv.base_url))
        .bearer_auth(&token)
        .json(&json!({
            "path": "slow_timeout.sh",
            "content": "#!/usr/bin/env bash\n# @timeout 1\necho start_timeout\nsleep 15\n"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let timeout_task_id = timeout_saved["task"]["id"].as_str().unwrap().to_string();

    let tr: Value = srv
        .client
        .post(format!(
            "{}/api/v1/tasks/{}/run",
            srv.base_url, timeout_task_id
        ))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let timeout_run_id = tr["run_id"].as_str().unwrap().to_string();

    let mut timed_out = false;
    for _ in 0..25 {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let run: Value = srv
            .client
            .get(format!("{}/api/v1/runs/{}", srv.base_url, timeout_run_id))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if run["status"] == "timeout" {
            timed_out = true;
            break;
        }
    }
    assert!(timed_out, "Slow task should have been killed by timeout");

    // 6. Manual Kill Process Tree test
    let kill_saved: Value = srv
        .client
        .put(format!("{}/api/v1/scripts/content", srv.base_url))
        .bearer_auth(&token)
        .json(&json!({
            "path": "hang_kill.sh",
            "content": "#!/usr/bin/env bash\n(sleep 20) &\necho spawned_child\nwait\n"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let kill_task_id = kill_saved["task"]["id"].as_str().unwrap().to_string();

    let kr: Value = srv
        .client
        .post(format!("{}/api/v1/tasks/{}/run", srv.base_url, kill_task_id))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let kill_run_id = kr["run_id"].as_str().unwrap().to_string();

    tokio::time::sleep(Duration::from_millis(250)).await;
    let kill_resp: Value = srv
        .client
        .post(format!("{}/api/v1/tasks/{}/kill", srv.base_url, kill_task_id))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(kill_resp["killed"], true);

    let mut was_killed = false;
    for _ in 0..20 {
        tokio::time::sleep(Duration::from_millis(150)).await;
        let run: Value = srv
            .client
            .get(format!("{}/api/v1/runs/{}", srv.base_url, kill_run_id))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if run["status"] == "killed" {
            was_killed = true;
            break;
        }
    }
    assert!(was_killed, "Task should transition to killed after killpg");
}

#[tokio::test]
async fn ws_log_stream_preserves_repeated_lines_after_attach() {
    let srv = TestServer::start().await;
    let token = srv.setup_admin().await;

    let script = "#!/usr/bin/env bash\necho '----'\necho ''\necho 'REPEAT_MARKER'\nsleep 0.25\necho '----'\necho ''\necho 'REPEAT_MARKER'\n";
    let saved: Value = srv
        .client
        .put(format!("{}/api/v1/scripts/content", srv.base_url))
        .bearer_auth(&token)
        .json(&json!({ "path": "repeat_lines.sh", "content": script }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let task_id = saved["task"]["id"].as_str().unwrap();

    let trigger: Value = srv
        .client
        .post(format!("{}/api/v1/tasks/{task_id}/run", srv.base_url))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let run_id = trigger["run_id"].as_str().unwrap();

    // Wait briefly so the first batch is flushed to disk before subscribing
    tokio::time::sleep(Duration::from_millis(120)).await;

    let ticket_body: Value = srv
        .client
        .post(format!("{}/api/v1/auth/ws-ticket", srv.base_url))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let ticket = ticket_body["ticket"].as_str().unwrap();
    let ws_url = format!("{}/api/v1/ws/runs/{run_id}?ticket={ticket}", srv.ws_base_url);
    let (mut ws_stream, _) = connect_async(&ws_url).await.expect("ws connect");

    let mut lines = Vec::new();
    while let Ok(Some(Ok(msg))) =
        tokio::time::timeout(Duration::from_secs(5), ws_stream.next()).await
    {
        if let tokio_tungstenite::tungstenite::Message::Text(txt) = msg {
            let evt: Value = serde_json::from_str(&txt).unwrap();
            match evt["type"].as_str() {
                Some("log") => lines.push(evt["line"].as_str().unwrap_or("").to_string()),
                Some("status") => break,
                _ => {}
            }
        }
    }

    assert_eq!(lines.iter().filter(|l| l.as_str() == "----").count(), 2, "got: {lines:?}");
    assert_eq!(lines.iter().filter(|l| l.is_empty()).count(), 2, "got: {lines:?}");
    assert_eq!(
        lines.iter().filter(|l| l.as_str() == "REPEAT_MARKER").count(),
        2,
        "got: {lines:?}"
    );
}
