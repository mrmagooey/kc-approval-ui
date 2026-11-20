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
    let listener = match tokio::net::TcpListener::bind(config.bind).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("kc-approval-ui: cannot bind {}: {e}", config.bind);
            std::process::exit(1);
        }
    };
    tracing::info!(bind = %config.bind, origin = %config.public_origin_str, "listening");
    let app =
        router(AppState { config }).into_make_service_with_connect_info::<std::net::SocketAddr>();
    if let Err(e) = axum::serve(listener, app).await {
        eprintln!("kc-approval-ui: server error: {e}");
        std::process::exit(1);
    }
}
