pub mod apps;
pub mod auth;
pub mod config_file;
pub mod envs;
pub mod notify;
pub mod runs;
pub mod scripts;
pub mod subscriptions;
pub mod system;
pub mod tasks;

use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderValue, Method, header},
    middleware::{self, Next},
    response::Response,
    routing::{get, patch, post, put},
};
use tower_http::{
    compression::CompressionLayer,
    cors::{AllowOrigin, CorsLayer},
    trace::TraceLayer,
};

use crate::AppState;
use crate::embed::serve_spa;
use crate::error::AppError;

pub fn build_router(state: AppState) -> Router {
    let public_api = Router::new()
        .route("/health", get(system::health))
        .route("/auth/status", get(auth::status))
        .route("/auth/setup", post(auth::setup))
        .route("/auth/login", post(auth::login))
        .route("/notify/emit", post(notify::emit_from_script));

    let protected_api = Router::new()
        // Auth & Security (2FA, username, password, one-time WS ticket)
        .route("/auth/me", get(auth::me))
        .route("/auth/ws-ticket", post(auth::issue_ws_ticket))
        .route("/auth/password", put(auth::change_password))
        .route("/auth/username", put(auth::change_username))
        .route("/auth/2fa/status", get(auth::twofa_status))
        .route("/auth/2fa/setup", post(auth::twofa_setup))
        .route("/auth/2fa/enable", post(auth::twofa_enable))
        .route("/auth/2fa/disable", post(auth::twofa_disable))
        // Scripts
        .route("/scripts", get(scripts::list_scripts).delete(scripts::delete_script))
        .route(
            "/scripts/content",
            get(scripts::get_script_content).put(scripts::save_script),
        )
        .route("/scripts/precache", post(scripts::precache_script))
        .route("/scripts/rename", post(scripts::rename_script))
        // Tasks
        .route("/tasks", get(tasks::list_tasks).post(tasks::create_task))
        .route("/tasks/batch", post(tasks::batch_tasks))
        .route(
            "/tasks/{id}",
            get(tasks::get_task)
                .patch(tasks::update_task)
                .delete(tasks::delete_task),
        )
        .route("/tasks/{id}/run", post(tasks::run_task_now))
        .route("/tasks/{id}/kill", post(tasks::kill_task))
        // Runs & Live WS logs
        .route("/runs", get(runs::list_runs))
        .route("/runs/{run_id}", get(runs::get_run))
        .route("/runs/{run_id}/log", get(runs::get_run_log))
        .route("/runs/{run_id}/kill", post(runs::kill_run))
        .route("/ws/runs/{run_id}", get(runs::ws_run_logs))
        // Envs
        .route("/envs", get(envs::list_envs).post(envs::create_env))
        .route("/envs/batch", post(envs::batch_envs))
        .route("/envs/{id}", patch(envs::update_env).delete(envs::delete_env))
        .route("/envs/delimiter/{key}", put(envs::set_delimiter))
        // Notifications
        .route(
            "/notify/channels",
            get(notify::list_channels).post(notify::create_channel),
        )
        .route(
            "/notify/channels/{id}",
            patch(notify::update_channel).delete(notify::delete_channel),
        )
        .route("/notify/channels/{id}/test", post(notify::test_channel))
        // Subscriptions (Qinglong repo/file sync)
        .route(
            "/subscriptions",
            get(subscriptions::list_subscriptions).post(subscriptions::create_subscription),
        )
        .route(
            "/subscriptions/{id}",
            patch(subscriptions::update_subscription).delete(subscriptions::delete_subscription),
        )
        .route(
            "/subscriptions/{id}/sync",
            post(subscriptions::sync_subscription),
        )
        // Config file (config.sh)
        .route(
            "/config-file",
            get(config_file::get_config_file).put(config_file::save_config_file),
        )
        // OpenAPI Applications
        .route("/apps", get(apps::list_apps).post(apps::create_app))
        .route("/apps/{id}", patch(apps::update_app).delete(apps::delete_app))
        .route("/apps/{id}/reset", post(apps::reset_app_secret))
        // System & GC & Login Logs
        .route("/system/info", get(system::system_info))
        .route("/system/gc", post(system::trigger_gc))
        .route("/system/gc/status", get(system::gc_status))
        .route(
            "/system/login-logs",
            get(system::list_login_logs).delete(system::clear_login_logs),
        )
        .route("/system/backup", get(system::export_backup))
        .route(
            "/settings",
            get(system::get_settings).put(system::update_settings),
        )
        .layer(middleware::from_fn_with_state(state.clone(), require_auth));

    let cors_origins = state.config.cors_origins.clone();
    let mut router = Router::new()
        .nest("/api/v1", public_api.merge(protected_api))
        .fallback(serve_spa)
        .with_state(state)
        .layer(CompressionLayer::new())
        .layer(TraceLayer::new_for_http());

    if !cors_origins.is_empty() {
        let origins: Vec<HeaderValue> = cors_origins
            .iter()
            .filter_map(|o| HeaderValue::from_str(o).ok())
            .collect();
        if !origins.is_empty() {
            let cors = CorsLayer::new()
                .allow_origin(AllowOrigin::list(origins))
                .allow_methods([
                    Method::GET,
                    Method::POST,
                    Method::PUT,
                    Method::PATCH,
                    Method::DELETE,
                    Method::OPTIONS,
                ])
                .allow_headers([header::AUTHORIZATION, header::CONTENT_TYPE]);
            router = router.layer(cors);
        }
    }

    router
}

// Serde calls this only when the field is present, including an explicit JSON null.
fn deserialize_nullable_patch<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::Deserialize<'de>,
{
    <Option<T> as serde::Deserialize>::deserialize(deserializer).map(Some)
}

fn query_param(query: Option<&str>, key: &str) -> Option<String> {
    query?.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        if k == key && !v.is_empty() {
            Some(v.to_string())
        } else {
            None
        }
    })
}

fn api_app_allowed(path: &str, scopes: Option<&str>) -> bool {
    let rel = path.strip_prefix("/api/v1").unwrap_or(path);
    // API apps are never allowed to touch admin account/security, OpenAPI apps, login logs, or secret backups
    if rel.starts_with("/auth/")
        || rel == "/auth"
        || rel.starts_with("/apps")
        || rel.starts_with("/system/backup")
        || rel.starts_with("/system/login-logs")
    {
        return false;
    }

    let raw_scopes = scopes.unwrap_or("all").trim();
    if raw_scopes.is_empty() || raw_scopes.eq_ignore_ascii_case("all") {
        return true;
    }

    // Accept both UI scope labels (`config`, `deps`, `logs`, `system`) and raw route prefixes
    let accepted: &[&str] = if rel.starts_with("/tasks") {
        &["tasks"]
    } else if rel.starts_with("/subscriptions") {
        &["subscriptions"]
    } else if rel.starts_with("/envs") {
        &["envs"]
    } else if rel.starts_with("/config-file") {
        &["config", "config-file"]
    } else if rel.starts_with("/scripts/precache") {
        &["deps", "scripts"]
    } else if rel.starts_with("/scripts") {
        &["scripts"]
    } else if rel.starts_with("/runs") || rel.starts_with("/ws/") {
        &["logs", "runs"]
    } else if rel.starts_with("/system/gc") || rel.starts_with("/system/info") {
        &["deps", "system"]
    } else if rel.starts_with("/settings") || rel.starts_with("/notify") {
        &["system", "settings", "notify"]
    } else {
        &[]
    };

    raw_scopes.split(',').map(str::trim).any(|s| {
        s.eq_ignore_ascii_case("all")
            || accepted.iter().any(|alias| s.eq_ignore_ascii_case(alias))
    })
}

async fn require_auth(
    State(state): State<AppState>,
    mut req: Request,
    next: Next,
) -> Result<Response, AppError> {
    let path = req.uri().path().to_string();
    let rel = path.strip_prefix("/api/v1").unwrap_or(&path);

    let bearer = req
        .headers()
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .map(str::to_string);

    let claims = if let Some(tok) = bearer {
        authenticate_token(&state, &tok).await?
    } else if rel.starts_with("/ws/") {
        if let Some(ticket) = query_param(req.uri().query(), "ticket") {
            state.auth.consume_ws_ticket(&ticket)?
        } else {
            return Err(AppError::Unauthorized(
                "Missing WebSocket authorization ticket".to_string(),
            ));
        }
    } else {
        return Err(AppError::Unauthorized(
            "Missing authorization token".to_string(),
        ));
    };

    if claims.is_api_app() && !api_app_allowed(&path, claims.scopes.as_deref()) {
        return Err(AppError::Forbidden(
            "API 应用密钥无权访问该接口".to_string(),
        ));
    }

    req.extensions_mut().insert(claims);
    Ok(next.run(req).await)
}

async fn authenticate_token(
    state: &AppState,
    tok: &str,
) -> Result<crate::core::auth::Claims, AppError> {
    if tok.starts_with("sr_") {
        let app = apps::verify_api_app_token(state, tok)
            .await
            .ok_or_else(|| AppError::Unauthorized("Invalid or disabled API token".to_string()))?;
        Ok(crate::core::auth::Claims {
            sub: app.id,
            username: format!("app:{}", app.name),
            exp: usize::MAX,
            iat: 0,
            ver: 0,
            role: "app".to_string(),
            scopes: Some(app.scopes),
        })
    } else {
        state.auth.verify_token(tok)
    }
}

#[cfg(test)]
mod patch_tests {
    use super::{subscriptions::UpdateSubscriptionRequest, tasks::UpdateTaskRequest};

    #[test]
    fn task_and_subscription_cron_distinguish_absent_null_and_value() {
        for (json, expected) in [
            ("{}", None),
            (r#"{"cron_expr":null}"#, Some(None)),
            (r#"{"cron_expr":"0 8 * * 1"}"#, Some(Some("0 8 * * 1".to_string()))),
        ] {
            assert_eq!(serde_json::from_str::<UpdateTaskRequest>(json).unwrap().cron_expr, expected);
            assert_eq!(serde_json::from_str::<UpdateSubscriptionRequest>(json).unwrap().cron_expr, expected);
        }
    }
}
