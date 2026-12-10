mod common;

use common::TestServer;
use serde_json::{Value, json};

#[tokio::test]
async fn auth_setup_login_password_change_and_rate_limit() {
    let srv = TestServer::start().await;

    // 1. Initially uninitialized
    let status: Value = srv
        .client
        .get(format!("{}/api/v1/auth/status", srv.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status["initialized"], false);

    // 2. Protected endpoint rejects anonymous requests
    let unauth = srv
        .client
        .get(format!("{}/api/v1/tasks", srv.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), 401);

    // 3. Setup admin account
    let token = srv.setup_admin().await;

    // 4. Duplicate setup is blocked with 409 Conflict
    let dup = srv
        .client
        .post(format!("{}/api/v1/auth/setup", srv.base_url))
        .json(&json!({ "username": "other", "password": "password123" }))
        .send()
        .await
        .unwrap();
    assert_eq!(dup.status(), 409);

    // 5. Auth status now initialized
    let status2: Value = srv
        .client
        .get(format!("{}/api/v1/auth/status", srv.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status2["initialized"], true);

    // 6. /auth/me works with Bearer token and rejects URL query ?token=
    let query_tok = srv
        .client
        .get(format!("{}/api/v1/auth/me?token={}", srv.base_url, token))
        .send()
        .await
        .unwrap();
    assert_eq!(query_tok.status(), 401);

    let me: Value = srv
        .client
        .get(format!("{}/api/v1/auth/me", srv.base_url))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(me["username"], "admin");

    // 6b. Wrong current password returns 400 (does not force logout with 401)
    let bad_pw = srv
        .client
        .put(format!("{}/api/v1/auth/password", srv.base_url))
        .bearer_auth(&token)
        .json(&json!({
            "current_password": "wrong-current-password",
            "new_password": "newPassword456!"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_pw.status(), 400);

    // 7. Change password -> old JWT must be immediately invalidated, returned fresh token works
    let ch_resp = srv
        .client
        .put(format!("{}/api/v1/auth/password", srv.base_url))
        .bearer_auth(&token)
        .json(&json!({
            "current_password": "password123",
            "new_password": "newPassword456!"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(ch_resp.status(), 200);
    let ch_body: Value = ch_resp.json().await.unwrap();
    let fresh_token = ch_body["token"].as_str().expect("fresh token").to_string();

    let old_token_check = srv
        .client
        .get(format!("{}/api/v1/auth/me", srv.base_url))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(old_token_check.status(), 401);

    let fresh_token_check = srv
        .client
        .get(format!("{}/api/v1/auth/me", srv.base_url))
        .bearer_auth(&fresh_token)
        .send()
        .await
        .unwrap();
    assert_eq!(fresh_token_check.status(), 200);

    // 7b. Issue one-time WS ticket and verify single consumption
    let ticket_resp: Value = srv
        .client
        .post(format!("{}/api/v1/auth/ws-ticket", srv.base_url))
        .bearer_auth(&fresh_token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let ticket = ticket_resp["ticket"].as_str().expect("ws ticket");
    assert!(ticket.starts_with("wst_"));
    assert!(srv.state.auth.consume_ws_ticket(ticket).is_ok());
    assert!(srv.state.auth.consume_ws_ticket(ticket).is_err());

    // 8. Old password fails, unknown username returns identical error message (no enumeration)
    let bad_login = srv
        .client
        .post(format!("{}/api/v1/auth/login", srv.base_url))
        .json(&json!({ "username": "admin", "password": "password123" }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_login.status(), 401);
    let bad_login_body: Value = bad_login.json().await.unwrap();

    let unknown_user = srv
        .client
        .post(format!("{}/api/v1/auth/login", srv.base_url))
        .json(&json!({ "username": "nonexistent_user", "password": "password123" }))
        .send()
        .await
        .unwrap();
    assert_eq!(unknown_user.status(), 401);
    let unknown_user_body: Value = unknown_user.json().await.unwrap();
    assert_eq!(bad_login_body["message"], unknown_user_body["message"]);

    let ok_login = srv
        .client
        .post(format!("{}/api/v1/auth/login", srv.base_url))
        .json(&json!({ "username": "admin", "password": "newPassword456!" }))
        .send()
        .await
        .unwrap();
    assert_eq!(ok_login.status(), 200);

    // 9. Repeated wrong logins trigger 429 rate limit even when spoofing forwarded headers from an untrusted peer
    for i in 0..8 {
        let _ = srv
            .client
            .post(format!("{}/api/v1/auth/login", srv.base_url))
            .header("x-forwarded-for", format!("198.51.100.{i}"))
            .header("x-real-ip", format!("10.0.0.{i}"))
            .json(&json!({ "username": "admin", "password": "wrongpassword" }))
            .send()
            .await
            .unwrap();
    }
    let limited = srv
        .client
        .post(format!("{}/api/v1/auth/login", srv.base_url))
        .header("x-forwarded-for", "198.51.100.250")
        .header("x-real-ip", "10.0.0.250")
        .json(&json!({ "username": "admin", "password": "newPassword456!" }))
        .send()
        .await
        .unwrap();
    assert_eq!(limited.status(), 429);
}

#[tokio::test]
async fn trusted_proxy_extracts_rightmost_untrusted_xff() {
    let srv = TestServer::start_with_trusted_proxies("127.0.0.1/8, 10.0.0.0/8").await;
    let token = srv.setup_admin().await;

    for i in 0..8 {
        let _ = srv
            .client
            .post(format!("{}/api/v1/auth/login", srv.base_url))
            .header("x-forwarded-for", format!("1.2.3.{i}, 203.0.113.77, 10.0.0.5"))
            .json(&json!({ "username": "admin", "password": "wrongpassword" }))
            .send()
            .await
            .unwrap();
    }

    // Same real client IP behind trusted proxies is blocked even with a brand new spoofed prefix
    let blocked = srv
        .client
        .post(format!("{}/api/v1/auth/login", srv.base_url))
        .header("x-forwarded-for", "9.9.9.9, 203.0.113.77, 10.0.0.6")
        .json(&json!({ "username": "admin", "password": "password123" }))
        .send()
        .await
        .unwrap();
    assert_eq!(blocked.status(), 429);

    // Distinct real client IP is unaffected
    let other_client = srv
        .client
        .post(format!("{}/api/v1/auth/login", srv.base_url))
        .header("x-forwarded-for", "203.0.113.88")
        .json(&json!({ "username": "admin", "password": "password123" }))
        .send()
        .await
        .unwrap();
    assert_eq!(other_client.status(), 200);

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
    assert!(logs.iter().any(|l| l["status"] == "rate_limited" && l["ip"] == "203.0.113.77"));

    // Multiple separate X-Forwarded-For header lines must be walked in reverse header order
    let multi_hdr = srv
        .client
        .post(format!("{}/api/v1/auth/login", srv.base_url))
        .header("x-forwarded-for", "1.1.1.1")
        .header("x-forwarded-for", "203.0.113.99, 10.0.0.5")
        .json(&json!({ "username": "admin", "password": "wrongpassword" }))
        .send()
        .await
        .unwrap();
    assert_eq!(multi_hdr.status(), 401);

    let logs_after: Vec<Value> = srv
        .client
        .get(format!("{}/api/v1/system/login-logs", srv.base_url))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(logs_after.iter().any(|l| l["status"] == "failed" && l["ip"] == "203.0.113.99"));

    // Authenticated sensitive endpoints (e.g. password change) enforce rate limiting
    for _ in 0..8 {
        let r = srv
            .client
            .put(format!("{}/api/v1/auth/password", srv.base_url))
            .bearer_auth(&token)
            .json(&json!({
                "current_password": "wrong-current-password",
                "new_password": "newPassword456!"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 400);
    }
    let pw_limited = srv
        .client
        .put(format!("{}/api/v1/auth/password", srv.base_url))
        .bearer_auth(&token)
        .json(&json!({
            "current_password": "password123",
            "new_password": "newPassword456!"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(pw_limited.status(), 429);
}

#[tokio::test]
async fn totp_guessing_with_valid_password_is_rate_limited_across_ips() {
    let srv = TestServer::start_with_trusted_proxies("127.0.0.1/8").await;
    let token = srv.setup_admin().await;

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
    let now_secs = chrono::Utc::now().timestamp() as u64;
    let code = seiryu::core::totp::current_totp_code(secret, now_secs).unwrap();
    let enable = srv
        .client
        .post(format!("{}/api/v1/auth/2fa/enable", srv.base_url))
        .bearer_auth(&token)
        .json(&json!({ "code": code, "password": "password123" }))
        .send()
        .await
        .unwrap();
    assert_eq!(enable.status(), 200);

    // Rotating source IP on every attempt still hits the account-wide TOTP cap after 10 failures
    for i in 1..=10 {
        let wrong_code = if code == "000000" { "999999" } else { "000000" };
        let resp = srv
            .client
            .post(format!("{}/api/v1/auth/login", srv.base_url))
            .header("x-forwarded-for", format!("198.51.100.{i}"))
            .json(&json!({
                "username": "admin",
                "password": "password123",
                "totp_code": wrong_code
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 401);
    }

    let next_code = seiryu::core::totp::current_totp_code(secret, now_secs + 30).unwrap();
    let blocked = srv
        .client
        .post(format!("{}/api/v1/auth/login", srv.base_url))
        .header("x-forwarded-for", "198.51.100.200")
        .json(&json!({
            "username": "admin",
            "password": "password123",
            "totp_code": next_code
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(blocked.status(), 429);
}
