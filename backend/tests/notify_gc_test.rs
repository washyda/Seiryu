mod common;

use std::sync::Arc;
use std::time::Duration;

use axum::{Json, Router, extract::State, routing::post};
use common::TestServer;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::Mutex;

#[tokio::test]
async fn smtp_masking_webhook_delivery_script_emit_and_gc() {
    let srv = TestServer::start().await;
    let token = srv.setup_admin().await;

    // 1. Start local mock webhook receiver
    let received: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let hook_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hook_port = hook_listener.local_addr().unwrap().port();
    let hook_app = Router::new()
        .route(
            "/hook",
            post(
                |State(store): State<Arc<Mutex<Vec<Value>>>>, Json(body): Json<Value>| async move {
                    store.lock().await.push(body);
                    Json(json!({ "ok": true }))
                },
            ),
        )
        .with_state(Arc::clone(&received));
    tokio::spawn(async move {
        let _ = axum::serve(hook_listener, hook_app).await;
    });

    // 2. Create SMTP channel and verify password is masked in responses
    let smtp_ch: Value = srv
        .client
        .post(format!("{}/api/v1/notify/channels", srv.base_url))
        .bearer_auth(&token)
        .json(&json!({
            "name": "My SMTP",
            "kind": "smtp",
            "enabled": false,
            "on_success": false,
            "on_failure": true,
            "config": {
                "host": "smtp.example.com",
                "port": 465,
                "tls_mode": "ssl",
                "username": "bot@example.com",
                "password": "real-smtp-password",
                "from": "Seiryu <bot@example.com>",
                "to": ["admin@example.com"]
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(smtp_ch["config"]["password"], "********");

    // 3. Create Webhook channel pointing to local mock server
    let hook_ch: Value = srv
        .client
        .post(format!("{}/api/v1/notify/channels", srv.base_url))
        .bearer_auth(&token)
        .json(&json!({
            "name": "Mock Webhook",
            "kind": "webhook",
            "enabled": true,
            "on_success": true,
            "on_failure": true,
            "config": {
                "url": format!("http://127.0.0.1:{hook_port}/hook"),
                "method": "POST"
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let hook_id = hook_ch["id"].as_str().unwrap();

    // 4. Test channel delivery button
    let test_resp = srv
        .client
        .post(format!(
            "{}/api/v1/notify/channels/{}/test",
            srv.base_url, hook_id
        ))
        .bearer_auth(&token)
        .json(&json!({
            "title": "Test Title",
            "content": "Test Body"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(test_resp.status(), 200);

    {
        let msgs = received.lock().await;
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0]["title"], "Test Title");
        assert_eq!(msgs[0]["content"], "Test Body");
    }

    // 5. Script-internal emit endpoint rejects invalid token and accepts internal token
    let bad_emit = srv
        .client
        .post(format!("{}/api/v1/notify/emit", srv.base_url))
        .header("x-seiryu-notify-token", "wrong-token")
        .json(&json!({ "title": "No", "content": "No" }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_emit.status(), 401);

    let ok_emit: Value = srv
        .client
        .post(format!("{}/api/v1/notify/emit", srv.base_url))
        .header("x-seiryu-notify-token", "test-internal-notify-token")
        .json(&json!({
            "title": "Script Report",
            "content": "Signed in +10 coins"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ok_emit["succeeded"], 1);

    {
        let msgs = received.lock().await;
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[1]["title"], "Script Report");
    }

    // 6. System info & Dependency GC lifecycle
    let info: Value = srv
        .client
        .get(format!("{}/api/v1/system/info", srv.base_url))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(info["runtimes"].is_array());
    assert!(info["rss_bytes"].as_u64().is_some());

    let gc_start = srv
        .client
        .post(format!("{}/api/v1/system/gc", srv.base_url))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(gc_start.status(), 200);

    let mut gc_done = false;
    for _ in 0..20 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let st: Value = srv
            .client
            .get(format!("{}/api/v1/system/gc/status", srv.base_url))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if st["phase"] == "done" && st["running"] == false {
            gc_done = true;
            break;
        }
    }
    assert!(gc_done, "GC should complete cleanly");
}
