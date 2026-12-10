use std::net::SocketAddr;

use reqwest::Client;
use seiryu::{AppState, build_app, config::AppConfig};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;

pub struct TestServer {
    pub _tmp: TempDir,
    pub base_url: String,
    #[allow(dead_code)]
    pub ws_base_url: String,
    pub state: AppState,
    pub client: Client,
}

impl TestServer {
    pub async fn start() -> Self {
        Self::start_with_trusted_proxies("").await
    }

    #[allow(dead_code)]
    pub async fn start_with_trusted_proxies(trusted_raw: &str) -> Self {
        let tmp = TempDir::new().expect("tempdir");
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr: SocketAddr = listener.local_addr().expect("local_addr");

        let config = AppConfig {
            host: "127.0.0.1".to_string(),
            port: addr.port(),
            data_dir: tmp.path().to_path_buf(),
            jwt_secret: Some("integration-test-secret".to_string()),
            bun_cache_dir: Some(tmp.path().join("bun_cache")),
            notify_internal_token: "test-internal-notify-token".to_string(),
            base_loopback_url: format!("http://127.0.0.1:{}", addr.port()),
            cors_origins: Vec::new(),
            trusted_proxies: seiryu::config::parse_trusted_proxies(trusted_raw),
        };

        let state = AppState::bootstrap(config).await.expect("bootstrap");
        state.scheduler.clone().start();
        let app = build_app(state.clone());

        tokio::spawn(async move {
            let _ = axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await;
        });

        Self {
            _tmp: tmp,
            base_url: format!("http://127.0.0.1:{}", addr.port()),
            ws_base_url: format!("ws://127.0.0.1:{}", addr.port()),
            state,
            client: Client::new(),
        }
    }

    pub async fn setup_admin(&self) -> String {
        let resp = self
            .client
            .post(format!("{}/api/v1/auth/setup", self.base_url))
            .json(&json!({
                "username": "admin",
                "password": "password123"
            }))
            .send()
            .await
            .expect("setup req");
        assert_eq!(resp.status(), 200);
        let body: Value = resp.json().await.expect("json");
        body["token"].as_str().expect("token").to_string()
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.state.shutdown.cancel();
    }
}
