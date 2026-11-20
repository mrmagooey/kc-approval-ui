//! Runs the fake standalone. `KCA_FAKE_ADMIN_ADDR`, `KCA_FAKE_IDP_ADDR` and `KCA_FAKE_CONTROL_ADDR` pick the listen
//! addresses (default `127.0.0.1:0`). Prints one JSON line with the URLs, then serves until killed.

use std::net::SocketAddr;

use kca_fake::{Addrs, Fake};

fn addr(var: &str) -> SocketAddr {
    std::env::var(var)
        .unwrap_or_else(|_| "127.0.0.1:0".into())
        .parse()
        .unwrap_or_else(|e| panic!("{var}: {e}"))
}

#[tokio::main]
async fn main() {
    let h = Fake::start_on(Addrs {
        admin: addr("KCA_FAKE_ADMIN_ADDR"),
        idp: addr("KCA_FAKE_IDP_ADDR"),
        control: addr("KCA_FAKE_CONTROL_ADDR"),
    })
    .await;
    println!(
        "{}",
        serde_json::json!({
            "admin_url": h.admin_url, "idp_url": h.idp_url, "control": h.control,
            "idp_client_id": h.idp_client_id, "idp_secret": h.idp_secret,
        })
    );
    std::future::pending::<()>().await;
}
