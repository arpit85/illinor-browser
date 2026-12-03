//! Standalone probe for the Tor stack: bootstrap Arti and open a stream.
//! Run: cargo run --example tor_probe

use arti_client::{TorClient, TorClientConfig};

#[tokio::main(flavor = "multi_thread")]
async fn main() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter("warn,arti=info,tor_dirmgr=debug")
        .try_init();
    let _ = rustls::crypto::ring::default_provider().install_default();

    eprintln!("[probe] bootstrapping arti...");
    match TorClient::create_bootstrapped(TorClientConfig::default()).await {
        Ok(client) => {
            eprintln!("[probe] bootstrap OK; opening stream to example.com:443 over Tor...");
            match client.connect(("example.com", 443)).await {
                Ok(_stream) => eprintln!("[probe] TOR CONNECT OK"),
                Err(e) => eprintln!("[probe] connect failed: {e}"),
            }
        }
        Err(e) => eprintln!("[probe] bootstrap failed: {e}"),
    }
}
