mod common;

use std::time::Duration;

use axum::{Router, routing::get};
use common::TestServer;
use serde_json::{Value, json};
use tokio::net::TcpListener;

#[tokio::test]
async fn qinglong_parity_subscriptions_apps_config_sh_and_login_logs() {
    let srv = TestServer::start_with_trusted_proxies("127.0.0.1/8").await;
    let token = srv.setup_admin().await;

    // 1. Login logs capture failed + successful logins
    let _ = srv
        .client
        .post(format!("{}/api/v1/auth/login", srv.base_url))
        .header("x-real-ip", "192.168.1.50")
        .header("user-agent", "SeiryuTestAgent/1.0")
        .json(&json!({ "username": "admin", "password": "wrong-password" }))
        .send()
        .await
        .unwrap();

    let logs: Vec<Value> = srv
        .client
        .get(format!("{}/api/v1/system/login-logs", srv.base_url))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(logs.iter().any(|l| l["status"] == "failed" && l["ip"] == "192.168.1.50"));
    assert!(logs.iter().any(|l| l["status"] == "success"));

    // 2. OpenAPI Application token authentication & disable revocation
    let created_app: Value = srv
        .client
        .post(format!("{}/api/v1/apps", srv.base_url))
        .bearer_auth(&token)
        .json(&json!({ "name": "HomeAssistant", "scopes": "all" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let app_id = created_app["app"]["id"].as_str().unwrap().to_string();
    let api_token = created_app["api_token"].as_str().unwrap().to_string();
    assert!(api_token.starts_with("sr_"));

    let with_app_token = srv
        .client
        .get(format!("{}/api/v1/tasks", srv.base_url))
        .bearer_auth(&api_token)
        .send()
        .await
        .unwrap();
    assert_eq!(with_app_token.status(), 200);

    // Disable app -> token immediately rejected
    let _ = srv
        .client
        .patch(format!("{}/api/v1/apps/{}", srv.base_url, app_id))
        .bearer_auth(&token)
        .json(&json!({ "enabled": false }))
        .send()
        .await
        .unwrap();
    let blocked = srv
        .client
        .get(format!("{}/api/v1/tasks", srv.base_url))
        .bearer_auth(&api_token)
        .send()
        .await
        .unwrap();
    assert_eq!(blocked.status(), 401);

    // 3. config.sh persistence & runtime env injection
    let default_cfg: Value = srv
        .client
        .get(format!("{}/api/v1/config-file", srv.base_url))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(default_cfg["content"].as_str().unwrap().contains("config.sh"));

    let save_cfg: Value = srv
        .client
        .put(format!("{}/api/v1/config-file", srv.base_url))
        .bearer_auth(&token)
        .json(&json!({ "content": "export CFG_DEMO=\"hello_from_config_sh\"\n" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(save_cfg["parsed_exports"], 1);

    // 4. Subscription remote single-file sync -> auto-registers Qinglong task -> runs with config.sh env
    let mock_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_port = mock_listener.local_addr().unwrap().port();
    let mock_app = Router::new().route(
        "/remote_checkin.sh",
        get(|| async {
            "#!/usr/bin/env bash\n# cron: 30 7 * * *\n# new Env('远程拉取签到')\necho \"CFG=$CFG_DEMO\"\n"
        }),
    );
    tokio::spawn(async move {
        let _ = axum::serve(mock_listener, mock_app).await;
    });

    let sub: Value = srv
        .client
        .post(format!("{}/api/v1/subscriptions", srv.base_url))
        .bearer_auth(&token)
        .json(&json!({
            "name": "测试订阅",
            "url": format!("http://127.0.0.1:{mock_port}/remote_checkin.sh"),
            "sub_type": "file"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sub_id = sub["id"].as_str().unwrap();

    let synced: Value = srv
        .client
        .post(format!(
            "{}/api/v1/subscriptions/{}/sync",
            srv.base_url, sub_id
        ))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(synced["subscription"]["status"], "success");
    let synced_path = synced["synced_scripts"][0].as_str().unwrap().to_string();
    let short_id: String = sub_id
        .chars()
        .rev()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(8)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    assert_eq!(
        synced_path,
        format!("subs/sub_{short_id}/remote_checkin.sh"),
        "unexpected single-file subscription path: {synced_path}"
    );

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
    let task = tasks
        .iter()
        .find(|t| t["script_path"] == synced_path)
        .expect("synced task should exist");
    assert_eq!(task["name"], "远程拉取签到");
    assert_eq!(task["cron_expr"], "30 7 * * *");

    // Run synced task and verify config.sh env injection worked
    let task_id = task["id"].as_str().unwrap();
    let run_resp: Value = srv
        .client
        .post(format!("{}/api/v1/tasks/{}/run", srv.base_url, task_id))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let run_id = run_resp["run_id"].as_str().unwrap();

    let mut log_out = String::new();
    for _ in 0..20 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let run: Value = srv
            .client
            .get(format!("{}/api/v1/runs/{}", srv.base_url, run_id))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if run["status"] == "success" {
            log_out = srv
                .client
                .get(format!("{}/api/v1/runs/{}/log", srv.base_url, run_id))
                .bearer_auth(&token)
                .send()
                .await
                .unwrap()
                .text()
                .await
                .unwrap();
            break;
        }
    }
    assert!(log_out.contains("CFG=hello_from_config_sh"), "got: {log_out}");

    // 5. Two-Factor Auth (TOTP) setup -> password check -> enable & revoke -> replay block -> disable
    let bad_setup = srv
        .client
        .post(format!("{}/api/v1/auth/2fa/setup", srv.base_url))
        .bearer_auth(&token)
        .json(&json!({ "password": "wrong-password" }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_setup.status(), 400);

    let setup_2fa: Value = srv
        .client
        .post(format!("{}/api/v1/auth/2fa/setup", srv.base_url))
        .bearer_auth(&token)
        .json(&json!({ "password": "password123" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let secret = setup_2fa["secret"].as_str().unwrap();
    let base_step = chrono::Utc::now().timestamp() as u64 / 30;
    let code = seiryu::core::totp::current_totp_code(secret, base_step * 30).unwrap();
    let next_code = seiryu::core::totp::current_totp_code(secret, (base_step + 1) * 30).unwrap();

    let bad_enable = srv
        .client
        .post(format!("{}/api/v1/auth/2fa/enable", srv.base_url))
        .bearer_auth(&token)
        .json(&json!({ "code": code, "password": "wrong-password" }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_enable.status(), 400);

    let enable_resp = srv
        .client
        .post(format!("{}/api/v1/auth/2fa/enable", srv.base_url))
        .bearer_auth(&token)
        .json(&json!({ "code": code, "password": "password123" }))
        .send()
        .await
        .unwrap();
    assert_eq!(enable_resp.status(), 200);
    let enable_body: Value = enable_resp.json().await.unwrap();
    let post_2fa_token = enable_body["token"].as_str().expect("fresh token after 2fa enable").to_string();

    // Old JWT issued prior to enabling 2FA is immediately revoked
    let revoked_after_2fa = srv
        .client
        .get(format!("{}/api/v1/auth/me", srv.base_url))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(revoked_after_2fa.status(), 401);

    // Login without TOTP code must be rejected with TOTP_REQUIRED
    let no_totp = srv
        .client
        .post(format!("{}/api/v1/auth/login", srv.base_url))
        .json(&json!({ "username": "admin", "password": "password123" }))
        .send()
        .await
        .unwrap();
    assert_eq!(no_totp.status(), 401);
    assert!(no_totp.text().await.unwrap().contains("TOTP_REQUIRED"));

    // Replaying the exact same TOTP code consumed during activation must fail
    let replayed_totp = srv
        .client
        .post(format!("{}/api/v1/auth/login", srv.base_url))
        .json(&json!({ "username": "admin", "password": "password123", "totp_code": code }))
        .send()
        .await
        .unwrap();
    assert_eq!(replayed_totp.status(), 401);

    // Login with the next valid TOTP time step succeeds
    let with_totp = srv
        .client
        .post(format!("{}/api/v1/auth/login", srv.base_url))
        .json(&json!({ "username": "admin", "password": "password123", "totp_code": next_code }))
        .send()
        .await
        .unwrap();
    assert_eq!(with_totp.status(), 200);

    // Disable 2FA (must revoke previous JWT and issue a fresh token) + change username + export backup JSON
    let dis = srv
        .client
        .post(format!("{}/api/v1/auth/2fa/disable", srv.base_url))
        .bearer_auth(&post_2fa_token)
        .json(&json!({ "password": "password123" }))
        .send()
        .await
        .unwrap();
    assert_eq!(dis.status(), 200);
    let dis_body: Value = dis.json().await.unwrap();
    let post_disable_token = dis_body["token"]
        .as_str()
        .expect("fresh token after 2fa disable")
        .to_string();

    let revoked_after_disable = srv
        .client
        .get(format!("{}/api/v1/auth/me", srv.base_url))
        .bearer_auth(&post_2fa_token)
        .send()
        .await
        .unwrap();
    assert_eq!(revoked_after_disable.status(), 401);

    let rename: Value = srv
        .client
        .put(format!("{}/api/v1/auth/username", srv.base_url))
        .bearer_auth(&post_disable_token)
        .json(&json!({ "new_username": "seiryu_boss", "password": "password123" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(rename["user"]["username"], "seiryu_boss");
    let new_token = rename["token"].as_str().unwrap();

    // Old JWT issued under previous username must be immediately revoked
    let stale_after_rename = srv
        .client
        .get(format!("{}/api/v1/auth/me", srv.base_url))
        .bearer_auth(&post_disable_token)
        .send()
        .await
        .unwrap();
    assert_eq!(stale_after_rename.status(), 401);

    let backup: Value = srv
        .client
        .get(format!("{}/api/v1/system/backup", srv.base_url))
        .bearer_auth(new_token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(backup["tasks"].is_array());
    assert!(backup["subscriptions"].is_array());
}

#[tokio::test]
async fn audit_hardening_sub_cron_api_scopes_default_timeout_and_helper_save() {
    let srv = TestServer::start().await;
    let token = srv.setup_admin().await;

    // 1. default_timeout_secs setting is respected when creating a task without explicit timeout
    let _ = srv
        .client
        .put(format!("{}/api/v1/settings", srv.base_url))
        .bearer_auth(&token)
        .json(&json!({ "default_timeout_secs": 420 }))
        .send()
        .await
        .unwrap();

    let created_task: Value = srv
        .client
        .post(format!("{}/api/v1/tasks", srv.base_url))
        .bearer_auth(&token)
        .json(&json!({
            "name": "默认超时测试任务",
            "script_path": "timeout_default.sh"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(created_task["timeout_secs"], 420);

    // 2. Editing an existing unlinked helper file does NOT create a spurious task
    let helper_abs = srv.state.config.scripts_dir().join("repo_a/src/helper.ts");
    tokio::fs::create_dir_all(helper_abs.parent().unwrap())
        .await
        .unwrap();
    tokio::fs::write(&helper_abs, "export const x = 1;\n")
        .await
        .unwrap();

    let saved_helper: Value = srv
        .client
        .put(format!("{}/api/v1/scripts/content", srv.base_url))
        .bearer_auth(&token)
        .json(&json!({
            "path": "repo_a/src/helper.ts",
            "content": "export const x = 2;\n"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(saved_helper["task"].is_null());

    // 3. API App token scope enforcement & admin endpoint isolation
    let scoped_app: Value = srv
        .client
        .post(format!("{}/api/v1/apps", srv.base_url))
        .bearer_auth(&token)
        .json(&json!({ "name": "TasksOnlyApp", "scopes": "tasks" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let scoped_key = scoped_app["api_token"].as_str().unwrap();

    assert_eq!(
        srv.client
            .get(format!("{}/api/v1/tasks", srv.base_url))
            .bearer_auth(scoped_key)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        srv.client
            .get(format!("{}/api/v1/envs", srv.base_url))
            .bearer_auth(scoped_key)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );

    let all_app: Value = srv
        .client
        .post(format!("{}/api/v1/apps", srv.base_url))
        .bearer_auth(&token)
        .json(&json!({ "name": "AllScopeApp", "scopes": "all" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let all_key = all_app["api_token"].as_str().unwrap();

    assert_eq!(
        srv.client
            .get(format!("{}/api/v1/envs", srv.base_url))
            .bearer_auth(all_key)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    // Even scopes=all must never access admin auth, apps, login logs, or secret backup
    for blocked_path in [
        "/api/v1/auth/me",
        "/api/v1/apps",
        "/api/v1/system/backup",
        "/api/v1/system/login-logs",
    ] {
        let resp = srv
            .client
            .get(format!("{}{}", srv.base_url, blocked_path))
            .bearer_auth(all_key)
            .send()
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            403,
            "API key should be forbidden on {blocked_path}"
        );
    }

    // 4. Subscription scheduled cron auto-sync fires automatically via CronScheduler
    let mock_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_port = mock_listener.local_addr().unwrap().port();
    let mock_app = Router::new().route(
        "/auto_sub.sh",
        get(|| async { "#!/usr/bin/env bash\n# @name 自动订阅脚本\necho ok\n" }),
    );
    tokio::spawn(async move {
        let _ = axum::serve(mock_listener, mock_app).await;
    });

    let _sub: Value = srv
        .client
        .post(format!("{}/api/v1/subscriptions", srv.base_url))
        .bearer_auth(&token)
        .json(&json!({
            "name": "定时自动拉取测试",
            "url": format!("http://127.0.0.1:{mock_port}/auto_sub.sh"),
            "sub_type": "file",
            "cron_expr": "* * * * * *",
            "enabled": true
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    let mut auto_synced = false;
    for _ in 0..30 {
        tokio::time::sleep(Duration::from_millis(150)).await;
        let subs: Vec<Value> = srv
            .client
            .get(format!("{}/api/v1/subscriptions", srv.base_url))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if subs
            .iter()
            .any(|s| s["name"] == "定时自动拉取测试" && s["status"] == "success")
        {
            auto_synced = true;
            break;
        }
    }
    assert!(auto_synced, "Subscription cron should have triggered automatic sync");

    // 5. Duplicate script_path task creation returns 409 Conflict (not 500)
    let dup_task = srv
        .client
        .post(format!("{}/api/v1/tasks", srv.base_url))
        .bearer_auth(&token)
        .json(&json!({
            "name": "重复脚本路径",
            "script_path": "timeout_default.sh"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(dup_task.status(), 409);

    // 6. UI scope aliases (`config`, `logs`, `deps`) map cleanly to backend routes
    let ui_scoped_app: Value = srv
        .client
        .post(format!("{}/api/v1/apps", srv.base_url))
        .bearer_auth(&token)
        .json(&json!({ "name": "UiScopeApp", "scopes": "config,logs,deps" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let ui_key = ui_scoped_app["api_token"].as_str().unwrap();
    for allowed in [
        "/api/v1/config-file",
        "/api/v1/runs",
        "/api/v1/system/gc/status",
    ] {
        let resp = srv
            .client
            .get(format!("{}{}", srv.base_url, allowed))
            .bearer_auth(ui_key)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200, "UI scoped key should access {allowed}");
    }
    let denied_env = srv
        .client
        .get(format!("{}/api/v1/envs", srv.base_url))
        .bearer_auth(ui_key)
        .send()
        .await
        .unwrap();
    assert_eq!(denied_env.status(), 403);

    // 7. Reject dangerous subscription URLs / Git flag injection
    for bad_url in ["--upload-pack=id", "file:///etc/passwd"] {
        let bad_sub = srv
            .client
            .post(format!("{}/api/v1/subscriptions", srv.base_url))
            .bearer_auth(&token)
            .json(&json!({
                "name": "非法订阅",
                "url": bad_url,
                "sub_type": "repo"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(bad_sub.status(), 400, "should reject {bad_url}");
    }

    // 8. Double-triggering the same running task returns 409 Conflict
    let slow: Value = srv
        .client
        .put(format!("{}/api/v1/scripts/content", srv.base_url))
        .bearer_auth(&token)
        .json(&json!({
            "path": "dup_guard.sh",
            "content": "#!/usr/bin/env bash\nsleep 5\n"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let slow_id = slow["task"]["id"].as_str().unwrap();
    let first_run = srv
        .client
        .post(format!("{}/api/v1/tasks/{}/run", srv.base_url, slow_id))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(first_run.status(), 200);
    let second_run = srv
        .client
        .post(format!("{}/api/v1/tasks/{}/run", srv.base_url, slow_id))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(second_run.status(), 409);
    let _ = srv
        .client
        .post(format!("{}/api/v1/tasks/{}/kill", srv.base_url, slow_id))
        .bearer_auth(&token)
        .send()
        .await;
}

#[tokio::test]
async fn subscription_isolation_cron_lock_mutex_size_cap_cleanup_and_bun_env() {
    let srv = TestServer::start().await;
    let token = srv.setup_admin().await;

    let mock_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_port = mock_listener.local_addr().unwrap().port();
    let mock_app = Router::new()
        .route(
            "/a/index.sh",
            get(|| async { "#!/usr/bin/env bash\n# cron: 0 6 * * *\n# new Env('源A')\necho A\n" }),
        )
        .route(
            "/b/index.sh",
            get(|| async { "#!/usr/bin/env bash\n# cron: 0 7 * * *\n# new Env('源B')\necho B\n" }),
        )
        .route("/huge.sh", get(|| async { "x".repeat(5 * 1024 * 1024) }));
    tokio::spawn(async move {
        let _ = axum::serve(mock_listener, mock_app).await;
    });

    // 1. Same filename `index.sh` from two subscriptions does not collide
    let sub_a: Value = srv
        .client
        .post(format!("{}/api/v1/subscriptions", srv.base_url))
        .bearer_auth(&token)
        .json(&json!({
            "name": "same",
            "url": format!("http://127.0.0.1:{mock_port}/a/index.sh"),
            "sub_type": "file"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sub_b: Value = srv
        .client
        .post(format!("{}/api/v1/subscriptions", srv.base_url))
        .bearer_auth(&token)
        .json(&json!({
            "name": "same",
            "url": format!("http://127.0.0.1:{mock_port}/b/index.sh"),
            "sub_type": "file"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sub_a_id = sub_a["id"].as_str().unwrap();
    let sub_b_id = sub_b["id"].as_str().unwrap();

    let sync_a: Value = srv
        .client
        .post(format!("{}/api/v1/subscriptions/{sub_a_id}/sync", srv.base_url))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sync_b: Value = srv
        .client
        .post(format!("{}/api/v1/subscriptions/{sub_b_id}/sync", srv.base_url))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let path_a = sync_a["synced_scripts"][0].as_str().unwrap();
    let path_b = sync_b["synced_scripts"][0].as_str().unwrap();
    assert_ne!(path_a, path_b);

    // 2. User-customized cron survives re-sync and script editor save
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
    let task_a = tasks.iter().find(|t| t["script_path"] == path_a).unwrap();
    let task_a_id = task_a["id"].as_str().unwrap();
    let patched: Value = srv
        .client
        .patch(format!("{}/api/v1/tasks/{task_a_id}", srv.base_url))
        .bearer_auth(&token)
        .json(&json!({ "cron_expr": "17 9 * * *", "name": "我的自定义名称" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(patched["cron_locked"], 1);

    let resync = srv
        .client
        .post(format!("{}/api/v1/subscriptions/{sub_a_id}/sync", srv.base_url))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(resync.status(), 200);

    let task_after_sync: Value = srv
        .client
        .get(format!("{}/api/v1/tasks/{task_a_id}", srv.base_url))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(task_after_sync["cron_expr"], "17 9 * * *");
    assert_eq!(task_after_sync["name"], "我的自定义名称");

    // 2b. Renaming a single-file subscription keeps its script_path, task ID, and cron_locked intact
    let renamed_sub = srv
        .client
        .patch(format!("{}/api/v1/subscriptions/{sub_a_id}", srv.base_url))
        .bearer_auth(&token)
        .json(&json!({ "name": "renamed_alpha" }))
        .send()
        .await
        .unwrap();
    assert_eq!(renamed_sub.status(), 200);
    let resync_renamed: Value = srv
        .client
        .post(format!("{}/api/v1/subscriptions/{sub_a_id}/sync", srv.base_url))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(resync_renamed["synced_scripts"][0].as_str().unwrap(), path_a);
    let task_after_sub_rename: Value = srv
        .client
        .get(format!("{}/api/v1/tasks/{task_a_id}", srv.base_url))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(task_after_sub_rename["id"], task_a_id);
    assert_eq!(task_after_sub_rename["cron_locked"], 1);

    // 2c. Renaming a subscribed script detaches it from subscription ownership so re-sync keeps it alive
    let task_b = tasks.iter().find(|t| t["script_path"] == path_b).unwrap();
    let task_b_id = task_b["id"].as_str().unwrap();
    let rename_script_resp = srv
        .client
        .post(format!("{}/api/v1/scripts/rename", srv.base_url))
        .bearer_auth(&token)
        .json(&json!({ "from": path_b, "to": "custom/my_kept_b.sh" }))
        .send()
        .await
        .unwrap();
    assert_eq!(rename_script_resp.status(), 200);
    let resync_b = srv
        .client
        .post(format!("{}/api/v1/subscriptions/{sub_b_id}/sync", srv.base_url))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(resync_b.status(), 200);
    let kept_task_b: Value = srv
        .client
        .get(format!("{}/api/v1/tasks/{task_b_id}", srv.base_url))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(kept_task_b["script_path"], "custom/my_kept_b.sh");
    assert!(kept_task_b["subscription_id"].is_null());
    assert_eq!(kept_task_b["cron_locked"], 1);

    // 3. Shared active_subs mutex rejects overlapping manual sync and delete with 409
    srv.state.active_subs.insert(sub_a_id.to_string(), ());
    let busy_sync = srv
        .client
        .post(format!("{}/api/v1/subscriptions/{sub_a_id}/sync", srv.base_url))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(busy_sync.status(), 409);
    let busy_del = srv
        .client
        .delete(format!("{}/api/v1/subscriptions/{sub_a_id}", srv.base_url))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(busy_del.status(), 409);
    srv.state.active_subs.remove(sub_a_id);

    // 4. Oversized single-file subscription (> 4 MiB) is rejected
    let huge_sub: Value = srv
        .client
        .post(format!("{}/api/v1/subscriptions", srv.base_url))
        .bearer_auth(&token)
        .json(&json!({
            "name": "huge",
            "url": format!("http://127.0.0.1:{mock_port}/huge.sh"),
            "sub_type": "file"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let huge_sync = srv
        .client
        .post(format!(
            "{}/api/v1/subscriptions/{}/sync",
            srv.base_url,
            huge_sub["id"].as_str().unwrap()
        ))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(huge_sync.status(), 400);

    // 5. Deleting a subscription cleans up its synced file and owned task
    let abs_a = srv.state.config.scripts_dir().join(path_a);
    assert!(abs_a.exists());
    let del_a = srv
        .client
        .delete(format!("{}/api/v1/subscriptions/{sub_a_id}", srv.base_url))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(del_a.status(), 200);
    assert!(!abs_a.exists());
    let gone_task = srv
        .client
        .get(format!("{}/api/v1/tasks/{task_a_id}", srv.base_url))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(gone_task.status(), 404);

    // 6. Unified Bun base env loads config.sh proxies, effective cache dir, and npm_registry override
    tokio::fs::write(
        srv.state.config.config_file_path(),
        "export HTTP_PROXY=\"http://127.0.0.1:7890\"\nexport NPM_CONFIG_REGISTRY=\"https://from-config.example\"\n",
    )
    .await
    .unwrap();
    let _ = srv
        .client
        .put(format!("{}/api/v1/settings", srv.base_url))
        .bearer_auth(&token)
        .json(&json!({ "npm_registry": "https://registry.npmmirror.com" }))
        .send()
        .await
        .unwrap();
    let bun_env = seiryu::core::runner::TaskRunner::build_bun_base_env(
        &srv.state.pool,
        &srv.state.config,
    )
    .await;
    assert_eq!(bun_env.get("HTTP_PROXY").map(String::as_str), Some("http://127.0.0.1:7890"));
    assert_eq!(
        bun_env.get("NPM_CONFIG_REGISTRY").map(String::as_str),
        Some("https://registry.npmmirror.com")
    );
    assert_eq!(
        bun_env.get("BUN_INSTALL_CACHE_DIR").map(String::as_str),
        Some(srv.state.config.effective_bun_cache_dir().to_string_lossy().as_ref())
    );
}

#[tokio::test]
async fn extensionless_subscription_keeps_legacy_task_through_concurrent_edits() {
    let srv = TestServer::start().await;
    let token = srv.setup_admin().await;
    let source = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/download", source.local_addr().unwrap());
    let app = Router::new().route("/download", get(|| async { "echo hello" }));
    tokio::spawn(async move { axum::serve(source, app).await.unwrap() });
    let base = format!("{}/api/v1/subscriptions", srv.base_url);
    let sub: Value = srv.client.post(&base).bearer_auth(&token)
        .json(&json!({"name":"previous","url":url})).send().await.unwrap().json().await.unwrap();
    let endpoint = format!("{base}/{}", sub["id"].as_str().unwrap());
    let sync = || srv.client.post(format!("{endpoint}/sync")).bearer_auth(&token).send();
    let first: Value = sync().await.unwrap().json().await.unwrap();
    let path = first["synced_scripts"][0].as_str().unwrap();
    let old_path = path.strip_suffix("script.sh").unwrap().to_owned() + "previous.sh";
    let root = srv.state.config.scripts_dir();
    std::fs::rename(root.join(path), root.join(&old_path)).unwrap();
    let mut tx = srv.state.pool.begin_with("BEGIN IMMEDIATE").await.unwrap();
    sqlx::query("UPDATE subscription_files SET rel_path=? WHERE rel_path=?")
        .bind(&old_path).bind(path).execute(&mut *tx).await.unwrap();
    let task: String = sqlx::query_scalar("UPDATE tasks SET script_path=? WHERE script_path=? RETURNING id")
        .bind(&old_path).bind(path).fetch_one(&mut *tx).await.unwrap();
    sqlx::query("INSERT INTO task_runs (id,task_id,trigger_type,status,started_at,log_path) VALUES ('history',?,'manual','success','now','log')")
        .bind(&task).execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();

    let lock = srv.state.pool.begin_with("BEGIN IMMEDIATE").await.unwrap();
    let patch = |value| srv.client.patch(&endpoint).bearer_auth(&token).json(&value).send();
    let (a, b, ()) = tokio::join!(patch(json!({"name":"current"})), patch(json!({"enabled":false})), async {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        lock.commit().await.unwrap();
    });
    assert!(a.unwrap().status().is_success());
    assert!(b.unwrap().status().is_success());
    let second: Value = sync().await.unwrap().json().await.unwrap();
    assert_eq!(second["subscription"]["name"], "current");
    assert_eq!(second["subscription"]["enabled"], 0);
    assert_eq!(second["synced_scripts"][0], old_path);
    let retained: String = sqlx::query_scalar("SELECT task_id FROM task_runs WHERE id='history'")
        .fetch_one(&srv.state.pool).await.unwrap();
    assert_eq!(retained, task);
}
