//! `kca-fake`: a contract-faithful fake of kubeclaw's coordinator admin API (`/v1/session` (login, describe, logout),
//! `/v1/approvals*`, `/v1/activity*`, `/admin/registry/tools*`, `/admin/tasks*`, `/v1/notice-grants*`, `/v1/delegated/*`, `/v1/access-grants`) and of an OIDC IdP, plus a JSON control surface for tests.
//!
//! Three listeners on ephemeral ports: `admin_url` (the coordinator), `idp_url` (the IdP) and `control`
//! (`/control/*`, never part of the product surface).

mod activity;
mod admin;
mod approval_stream;
mod control;
mod delegated;
mod idp;
mod json;
mod notice_grants;
mod state;
mod tasks;
mod tools;

use std::net::SocketAddr;
use std::sync::Arc;

use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

pub use state::{canonical_args, canonical_digest};

/// Where each listener binds.
pub struct Addrs {
    pub admin: SocketAddr,
    pub idp: SocketAddr,
    pub control: SocketAddr,
}

impl Default for Addrs {
    fn default() -> Self {
        let a: SocketAddr = ([127, 0, 0, 1], 0).into();
        Addrs {
            admin: a,
            idp: a,
            control: a,
        }
    }
}

/// A running fake. Dropping it stops all three listeners.
pub struct FakeHandle {
    /// Coordinator admin API base URL, e.g. `http://127.0.0.1:41234`.
    pub admin_url: String,
    /// IdP base URL; it is also the `iss` of every id_token. Endpoints: `/authorize`, `/token`,
    /// `/.well-known/openid-configuration`.
    pub idp_url: String,
    /// Control surface base URL; see `control.rs` for the endpoints.
    pub control: String,
    /// The `aud` of every id_token (and the only accepted `client_id`).
    pub idp_client_id: String,
    /// The HS256 key id_tokens are signed with.
    pub idp_secret: String,
    shutdown: CancellationToken,
}

impl Drop for FakeHandle {
    /// Shuts everything down: listeners stop, open event streams end (clients see EOF) and delayed decisions are
    /// abandoned.
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

pub struct Fake;

impl Fake {
    /// Starts all three listeners on ephemeral loopback ports.
    pub async fn start() -> FakeHandle {
        Self::start_on(Addrs::default()).await
    }

    pub async fn start_on(addrs: Addrs) -> FakeHandle {
        let admin_l = TcpListener::bind(addrs.admin).await.expect("bind admin");
        let idp_l = TcpListener::bind(addrs.idp).await.expect("bind idp");
        let control_l = TcpListener::bind(addrs.control)
            .await
            .expect("bind control");
        let url = |l: &TcpListener| format!("http://{}", l.local_addr().expect("addr"));
        let (admin_url, idp_url, control) = (url(&admin_l), url(&idp_l), url(&control_l));

        let shared = Arc::new(state::Shared::new(idp_url.clone()));
        let serve = |l: TcpListener, app: axum::Router| {
            let token = shared.shutdown.clone();
            tokio::spawn(async move {
                let _ = axum::serve(l, app)
                    .with_graceful_shutdown(async move { token.cancelled().await })
                    .await;
            });
        };
        {
            let s = shared.clone();
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        _ = s.shutdown.cancelled() => break,
                        _ = tokio::time::sleep(std::time::Duration::from_millis(100)) => s.sweep(),
                    }
                }
            });
        }
        serve(admin_l, admin::router(shared.clone()));
        serve(idp_l, idp::router(shared.clone()));
        serve(control_l, control::router(shared.clone()));
        FakeHandle {
            admin_url,
            idp_url,
            control,
            idp_client_id: state::CLIENT_ID.into(),
            idp_secret: state::IDP_SECRET.into(),
            shutdown: shared.shutdown.clone(),
        }
    }
}
