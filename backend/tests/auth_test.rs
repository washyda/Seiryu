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

    // 6. /auth/me works with valid token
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

    // 9. Repeated wrong logins trigger 429 rate limit
    for _ in 0..8 {
        let _ = srv
            .client
            .post(format!("{}/api/v1/auth/login", srv.base_url))
            .header("x-real-ip", "10.0.0.99")
            .json(&json!({ "username": "admin", "password": "wrongpassword" }))
            .send()
            .await
            .unwrap();
    }
    let limited = srv
        .client
        .post(format!("{}/api/v1/auth/login", srv.base_url))
        .header("x-real-ip", "10.0.0.99")
        .json(&json!({ "username": "admin", "password": "newPassword456!" }))
        .send()
        .await
        .unwrap();
    assert_eq!(limited.status(), 429);
}
