//! Tor tunneling, Tor-Browser-style.
//!
//! Architecture: an embedded [Arti](https://arti.torproject.org) client (Tor
//! implemented in pure Rust) bootstraps a connection to the Tor network. We
//! then run a small SOCKS5 server on `127.0.0.1:<port>` whose CONNECT
//! requests are carried over Tor circuits via `TorClient::connect`.
//! Content webviews are created with a `socks5://127.0.0.1:<port>` proxy, so
//! all of their traffic exits through Tor — no system-wide proxy changes and
//! no external `tor` binary required.

use std::collections::HashMap;
use std::future::Future;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::pin::Pin;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use serde::Serialize;
use serde_json::json;
use tauri::{AppHandle, Emitter, Manager};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;

use crate::state::AppState;
use crate::tabs;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TorStatusInfo {
    /// "off" | "bootstrapping" | "ready" | "error"
    pub state: String,
    pub socks_addr: Option<String>,
    pub detail: Option<String>,
}

impl TorStatusInfo {
    fn off() -> Self {
        Self {
            state: "off".into(),
            socks_addr: None,
            detail: None,
        }
    }
}

/// Type-erased "open a stream through Tor" so we never have to name
/// Arti's runtime type parameter.
type ConnectFn = Arc<
    dyn Fn(
            String,
            u16,
        )
            -> Pin<Box<dyn Future<Output = arti_client::Result<arti_client::DataStream>> + Send>>
        + Send
        + Sync,
>;

/// Creates a fresh connector on its own Tor circuit (stream isolation).
type ConnectFactory = Arc<dyn Fn() -> ConnectFn + Send + Sync>;

pub struct TorManager {
    status: Arc<Mutex<TorStatusInfo>>,
    stop_tx: Mutex<Option<oneshot::Sender<()>>>,
    port: u16,
    /// Factory for per-tab isolated Tor clients; set while Tor is ready.
    client_factory: Arc<Mutex<Option<ConnectFactory>>>,
    /// Shutdown handles for per-tab SOCKS listeners, by tab id.
    tab_socks: Mutex<HashMap<u64, oneshot::Sender<()>>>,
}

impl TorManager {
    pub fn new(port: u16) -> Self {
        Self {
            status: Arc::new(Mutex::new(TorStatusInfo::off())),
            stop_tx: Mutex::new(None),
            port,
            client_factory: Arc::new(Mutex::new(None)),
            tab_socks: Mutex::new(HashMap::new()),
        }
    }

    /// Start a dedicated SOCKS listener for a tab, backed by an isolated
    /// Tor circuit. Returns its port; None while Tor isn't ready.
    pub fn socks_for_tab(&self, tab_id: u64) -> Option<u16> {
        let factory = self
            .client_factory
            .lock()
            .expect("client_factory poisoned")
            .clone()?;
        let connector = factory();
        let std_listener = std::net::TcpListener::bind(("127.0.0.1", 0)).ok()?;
        let port = std_listener.local_addr().ok()?.port();
        std_listener.set_nonblocking(true).ok()?;
        let (tx, rx) = oneshot::channel();
        self.tab_socks
            .lock()
            .expect("tab_socks poisoned")
            .insert(tab_id, tx);
        tauri::async_runtime::spawn(async move {
            if let Ok(listener) = TcpListener::from_std(std_listener) {
                run_socks_listener(listener, connector, rx).await;
            }
        });
        Some(port)
    }

    /// Shut down a tab's dedicated SOCKS listener (tab closed or rebuilt).
    pub fn drop_tab(&self, tab_id: u64) {
        if let Some(tx) = self
            .tab_socks
            .lock()
            .expect("tab_socks poisoned")
            .remove(&tab_id)
        {
            let _ = tx.send(());
        }
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn status(&self) -> TorStatusInfo {
        self.status.lock().expect("tor status poisoned").clone()
    }

    fn set_status(&self, app: &AppHandle, info: TorStatusInfo) {
        *self.status.lock().expect("tor status poisoned") = info.clone();
        let _ = app.emit("tor-status", info);
    }

    /// Begin bootstrapping Arti in the background. When the SOCKS listener is
    /// up, all tabs are rebuilt to use it.
    pub fn start(&self, app: &AppHandle) {
        let (tx, rx) = oneshot::channel();
        {
            let mut stop = self.stop_tx.lock().expect("tor stop_tx poisoned");
            if stop.is_some() {
                return; // already running
            }
            *stop = Some(tx);
        }
        self.set_status(
            app,
            TorStatusInfo {
                state: "bootstrapping".into(),
                socks_addr: None,
                detail: Some("Connecting to the Tor network…".into()),
            },
        );
        let app = app.clone();
        let status = Arc::clone(&self.status);
        let port = self.port;
        tauri::async_runtime::spawn(run_tor(app, port, rx, status));
    }

    /// Signal the background task to shut down. Status + tab rebuild happen
    /// when the task finishes unwinding.
    pub fn stop(&self) {
        if let Some(tx) = self.stop_tx.lock().expect("tor stop_tx poisoned").take() {
            let _ = tx.send(());
        }
    }
}

async fn run_tor(
    app: AppHandle,
    port: u16,
    stop_rx: oneshot::Receiver<()>,
    status: Arc<Mutex<TorStatusInfo>>,
) {
    let set = |info: TorStatusInfo| {
        *status.lock().expect("tor status poisoned") = info.clone();
        let _ = app.emit("tor-status", info);
    };

    let result = async {
        let config = arti_client::TorClientConfig::default();
        let client = arti_client::TorClient::create_bootstrapped(config)
            .await
            .map_err(|e| format!("Tor bootstrap failed: {e}"))?;
        let listener = TcpListener::bind(("127.0.0.1", port))
            .await
            .map_err(|e| format!("Cannot bind SOCKS5 listener on 127.0.0.1:{port}: {e}"))?;
        Ok::<_, String>((client, listener))
    }
    .await;

    let (client, listener) = match result {
        Ok(ok) => ok,
        Err(message) => {
            set(TorStatusInfo {
                state: "error".into(),
                socks_addr: None,
                detail: Some(message),
            });
            return;
        }
    };

    let socks_addr = format!("127.0.0.1:{port}");
    set(TorStatusInfo {
        state: "ready".into(),
        socks_addr: Some(socks_addr.clone()),
        detail: Some("All tab traffic is now routed through Tor".into()),
    });

    // Per-tab stream isolation: each tab's SOCKS listener is backed by an
    // isolated client, so its streams use different circuits than other tabs.
    {
        let state = app.state::<AppState>();
        let client_for_factory = client.clone();
        let factory: ConnectFactory = Arc::new(move || {
            let isolated = client_for_factory.isolated_client();
            Arc::new(move |host: String, port: u16| {
                let c = isolated.clone();
                Box::pin(async move { c.connect((host.as_str(), port)).await })
            })
        });
        *state
            .tor
            .client_factory
            .lock()
            .expect("client_factory poisoned") = Some(factory);

        state.tor_active.store(true, Ordering::SeqCst);
        tabs::rebuild_all(&app, &state);
    }

    let connector: ConnectFn = Arc::new(move |host: String, port: u16| {
        let client = client.clone();
        Box::pin(async move { client.connect((host.as_str(), port)).await })
    });

    run_socks_listener(listener, connector, stop_rx).await;

    // Shutdown: clear the factory, flip the flag back and rebuild tabs
    // without the proxy (each rebuild also drops the tab's listener).
    {
        let state = app.state::<AppState>();
        *state
            .tor
            .client_factory
            .lock()
            .expect("client_factory poisoned") = None;
        state.tor_active.store(false, Ordering::SeqCst);
        tabs::rebuild_all(&app, &state);
    }
    set(TorStatusInfo::off());
    let _ = app.emit(
        "guard-event",
        json!({"kind": "info", "from": "tor", "to": "Tor tunnel disconnected"}),
    );
}

/// Accept loop for a SOCKS listener until the shutdown signal fires.
async fn run_socks_listener(
    listener: TcpListener,
    connector: ConnectFn,
    mut stop_rx: oneshot::Receiver<()>,
) {
    loop {
        tokio::select! {
            accept = listener.accept() => {
                match accept {
                    Ok((stream, _peer)) => {
                        let connector = Arc::clone(&connector);
                        tauri::async_runtime::spawn(async move {
                            if let Err(e) = serve_socks5(connector, stream).await {
                                tracing::debug!("SOCKS session ended: {e:#}");
                            }
                        });
                    }
                    Err(e) => {
                        tracing::warn!("SOCKS accept failed: {e}");
                        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                    }
                }
            }
            _ = &mut stop_rx => break,
        }
    }
}

/// Minimal SOCKS5 (CONNECT only, no auth) bridging to Tor streams.
async fn serve_socks5(connector: ConnectFn, mut stream: TcpStream) -> anyhow::Result<()> {
    // --- greeting ---------------------------------------------------------
    let mut head = [0u8; 2];
    stream.read_exact(&mut head).await?;
    anyhow::ensure!(head[0] == 0x05, "not a SOCKS5 greeting");
    let mut methods = vec![0u8; head[1] as usize];
    stream.read_exact(&mut methods).await?;
    // "no authentication required"
    stream.write_all(&[0x05, 0x00]).await?;

    // --- request ----------------------------------------------------------
    let mut req = [0u8; 4];
    stream.read_exact(&mut req).await?;
    anyhow::ensure!(req[0] == 0x05, "not a SOCKS5 request");
    if req[1] != 0x01 {
        // Only CONNECT is supported.
        let _ = stream
            .write_all(&[0x05, 0x07, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
            .await;
        anyhow::bail!("unsupported SOCKS command {}", req[1]);
    }
    let host = match req[3] {
        0x01 => {
            let mut a = [0u8; 4];
            stream.read_exact(&mut a).await?;
            Ipv4Addr::from(a).to_string()
        }
        0x03 => {
            let mut len = [0u8; 1];
            stream.read_exact(&mut len).await?;
            let mut domain = vec![0u8; len[0] as usize];
            stream.read_exact(&mut domain).await?;
            String::from_utf8(domain)?
        }
        0x04 => {
            let mut a = [0u8; 16];
            stream.read_exact(&mut a).await?;
            Ipv6Addr::from(a).to_string()
        }
        other => anyhow::bail!("unknown SOCKS address type {other}"),
    };
    let mut port = [0u8; 2];
    stream.read_exact(&mut port).await?;
    let port = u16::from_be_bytes(port);

    // --- connect through Tor ----------------------------------------------
    match connector(host, port).await {
        Ok(mut tor_stream) => {
            stream
                .write_all(&[0x05, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
                .await?;
            let _ = tokio::io::copy_bidirectional(&mut stream, &mut tor_stream).await;
        }
        Err(e) => {
            // general SOCKS server failure
            let _ = stream
                .write_all(&[0x05, 0x01, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
                .await;
            tracing::warn!("Tor connect failed: {e}");
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn tor_status(state: tauri::State<'_, AppState>) -> TorStatusInfo {
    state.tor.status()
}

/// Shared by the tor_set_enabled command and the native menu shortcut.
pub fn set_enabled(app: &AppHandle, state: &AppState, enabled: bool) -> Result<TorStatusInfo, String> {
    {
        let mut settings = state.lock_settings();
        settings.tor.enabled = enabled;
        crate::settings::save(&state.config_dir, &settings).map_err(|e| e.to_string())?;
    }
    if enabled {
        state.tor.start(app);
    } else {
        // The background task's shutdown path clears `tor_active` and rebuilds
        // the tabs once the SOCKS listener is actually gone.
        state.tor.stop();
    }
    Ok(state.tor.status())
}

#[tauri::command]
pub async fn tor_set_enabled(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    enabled: bool,
) -> Result<TorStatusInfo, String> {
    set_enabled(&app, &state, enabled)
}
