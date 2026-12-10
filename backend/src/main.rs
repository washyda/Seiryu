use std::net::{IpAddr, SocketAddr};

use seiryu::{AppState, build_app, config::AppConfig};
use tracing_subscriber::{EnvFilter, fmt, layer::SubscriberExt, util::SubscriberInitExt};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let worker_threads = std::env::var("SEIRYU_WORKER_THREADS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|&n| n >= 1)
        .unwrap_or(2);

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(worker_threads)
        .enable_all()
        .build()?;

    rt.block_on(async_main())
}

async fn async_main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::registry()
        .with(EnvFilter::try_from_default_env().unwrap_or_else(|_| "seiryu=info,tower_http=info".into()))
        .with(fmt::layer().compact())
        .init();

    let config = AppConfig::from_env();
    let addr: SocketAddr = match config
        .host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .parse::<IpAddr>()
    {
        Ok(ip) => SocketAddr::from((ip, config.port)),
        Err(_) => format!("{}:{}", config.host, config.port).parse()?,
    };

    let state = AppState::bootstrap(config).await?;
    state.scheduler.clone().start();

    let app = build_app(state.clone());

    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        listen = %addr,
        data_dir = %state.config.data_dir.display(),
        "Seiryu scheduler started"
    );

    let listener = tokio::net::TcpListener::bind(addr).await?;
    let shutdown_state = state.clone();

    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
        .with_graceful_shutdown(async move {
            shutdown_signal().await;
            tracing::info!("Shutdown signal received; stopping scheduler and active child processes...");
            shutdown_state.shutdown.cancel();
            shutdown_state.runner.kill_all().await;
        })
        .await?;

    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}
