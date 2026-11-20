use std::sync::Arc;

use kc_approval_ui::config::Config;
use kc_approval_ui::http::{router, AppState};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();
    let config = match Config::from_env() {
        Ok(c) => Arc::new(c),
        Err(e) => {
            eprintln!("kc-approval-ui: invalid configuration: {e}");
            std::process::exit(2);
        }
    };
    let state = match AppState::new(config.clone()) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("kc-approval-ui: {e}");
            std::process::exit(2);
        }
    };
    let listener = match tokio::net::TcpListener::bind(config.bind).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("kc-approval-ui: cannot bind {}: {e}", config.bind);
            std::process::exit(1);
        }
    };
    tracing::info!(bind = %config.bind, origin = %config.public_origin_str, "listening");
    let shutdown = state.shutdown.clone();
    let app = router(state).into_make_service_with_connect_info::<std::net::SocketAddr>();
    if let Err(e) = axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal(shutdown))
        .await
    {
        eprintln!("kc-approval-ui: server error: {e}");
        std::process::exit(1);
    }
}

/// Resolves on SIGTERM or SIGINT so in-flight requests can finish; open event streams are closed.
async fn shutdown_signal(shutdown: tokio_util::sync::CancellationToken) {
    use tokio::signal::unix::{signal, SignalKind};
    let mut term = signal(SignalKind::terminate()).expect("install SIGTERM handler");
    let mut int = signal(SignalKind::interrupt()).expect("install SIGINT handler");
    tokio::select! {
        _ = term.recv() => {}
        _ = int.recv() => {}
    }
    tracing::info!("shutting down");
    // Event streams never end on their own, so close them or graceful shutdown would wait forever.
    shutdown.cancel();
}
