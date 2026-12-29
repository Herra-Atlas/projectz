//! The listener: bind, serve, and let go.
//!
//! # Why both protocols listen at once
//!
//! The plain listener on **43129** is always bound. It is the address a client on
//! this machine or the local network is configured with, and it must keep
//! answering whether or not HTTPS is on -- that is what makes
//! `http://192.168.1.117:43129/v1` survive a certificate.
//!
//! TLS is a **second** listener on **443**, because that is the only port a name
//! can be validated on: TLS-ALPN-01 answers its challenge inside the handshake,
//! and the authority always dials 443.
//!
//! # Why the server is aborted rather than drained
//!
//! A streamed API answer is a response that never finishes. `with_graceful_shutdown`
//! waits for in-flight requests, so a single open SSE connection would keep a
//! stopped listener alive indefinitely -- and the port would stay held while the
//! page claimed it had stopped.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use tokio::net::TcpListener;

use super::public_ip;
use super::settings::{BindScope, EndpointSettings};
use super::tls;
use super::url::{url_for, PORT, TLS_PORT};
use super::Live;

/// One running listener.
pub struct Running {
    /// One task per socket. Plain and TLS are separate sockets on separate ports,
    /// so neither can take the other down by ending.
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl Running {
    /// A handle for a start that failed, so the loop does not retry a doomed bind
    /// on every wake. It owns no socket and no task; it exists so `reconcile` can
    /// remember that this generation was already attempted.
    pub fn parked() -> Self {
        Running { tasks: Vec::new() }
    }

    pub async fn stop(self) {
        for task in &self.tasks {
            task.abort();
        }
        // Abort only *asks*. Waiting matters here because the next start binds the
        // same ports, and a listener that has not been dropped yet still holds them.
        for task in self.tasks {
            let _ = tokio::time::timeout(Duration::from_secs(2), task).await;
        }
    }
}

/// Binds and starts serving. The returned value is the URL the page draws.
///
/// `router` is built by the caller, because the same routes answer on this socket
/// and -- when the website arrives -- on a second mount of the same table. One
/// implementation of every route.
///
/// `live` is where the socket reports what it is serving, because the TLS task can
/// change it after `start` has returned: a certificate is deployed minutes later,
/// and the page has to be able to read that.
pub async fn start(
    settings: EndpointSettings,
    router: Router,
    live: Arc<std::sync::Mutex<Live>>,
    // Called whenever the address really answering changes -- a certificate landing
    // is the one that matters, because it happens minutes after the save that asked
    // for it and the page has to stop saying "waiting".
    changed: Arc<dyn Fn() + Send + Sync>,
) -> Result<(Running, String), String> {
    let mut tls_enabled = settings.auto_tls && !settings.public_host.is_empty();
    // **A certificate that cannot be requested must not take the address down.**
    // Asking the authority is a *precondition* here rather than something the
    // spawn does later, because the answer decides what the port speaks.
    if tls_enabled {
        if let Some(until) = tls::blocked_until(&crate::app_paths::data_root(), &settings.public_host)
        {
            tls::record_notice(&blocked_notice(until));
            tls_enabled = false;
        }
    }

    // Retried, because the previous listener may still be letting go: on Windows a
    // socket that has just been closed is not always rebindable in the same
    // instant, and `os error 10048` reads like a conflict with another program
    // when it is not one.
    let plain_address = format!("{}:{}", settings.bind.address(), PORT);
    let plain_listener = rebind(&plain_address)
        .await
        .map_err(|error| format!("The endpoint could not listen on {plain_address}: {error}"))?;

    // **A public door with no name advertises the address the internet sees.**
    // That value is only obtainable from a service, so it is resolved here -- in
    // the one async path that needs it -- rather than inside the synchronous URL
    // builder. Guarded by the setting so a loopback or LAN listener never makes an
    // outbound request for an address it will not use.
    if settings.bind == BindScope::Public && settings.public_host.is_empty() {
        public_ip::resolve().await;
    }

    if tls_enabled {
        // A fresh order is about to be attempted, so a refusal from a previous
        // attempt is no longer the current state of this switch.
        tls::clear_error();
    }

    // **A TLS bind failure costs HTTPS, not the address.** 443 is a port the whole
    // machine shares -- IIS, another web server or a second copy of this app can
    // already answer there -- so the plain door stays up and the reason is kept.
    let mut tls_socket = None;
    if tls_enabled {
        let tls_address = format!("{}:{}", settings.bind.address(), TLS_PORT);
        match rebind(&tls_address).await {
            Ok(socket) => tls_socket = Some(socket),
            Err(error) => tls::record_notice(&format!(
                "HTTPS needs port {TLS_PORT} and it is already in use ({error}). Close whatever \
                 else is serving HTTPS on this machine, or leave HTTPS off and use the plain \
                 address."
            )),
        }
    }

    let tls_active = tls_socket.is_some();
    let url = url_for(&settings, if tls_active { TLS_PORT } else { PORT }, tls_active);

    let mut tasks: Vec<tokio::task::JoinHandle<()>> = Vec::new();

    // **Plain is always served.** It is the API's own door, and the private base
    // URL is exactly this socket with `/v1` on the end.
    let plain_router = router.clone();
    tasks.push(tokio::spawn(async move {
        report_stopped(serve_plain(plain_listener, plain_router).await, "plain");
    }));

    if let Some(socket) = tls_socket {
        let settings_tls = settings.clone();
        let router_tls = router;
        let live_tls = Arc::clone(&live);
        let notify = Arc::clone(&changed);
        tasks.push(tokio::spawn(async move {
            let (listener, mut signals) = match tls::listen(
                socket,
                &settings_tls.public_host,
                &settings_tls.auto_tls_email,
                &crate::app_paths::data_root(),
            )
            .await
            {
                Ok(started) => started,
                Err(error) => {
                    tracing::warn!(%error, "the certificate could not be requested");
                    tls::record_notice(&error);
                    // The plain socket is still answering; report that address.
                    set_url(&live_tls, url_for(&settings_tls, PORT, false));
                    notify();
                    return;
                }
            };
            // **A deployed certificate is reported from its own task.** The order
            // finishes minutes after the press that started it, and the address the
            // page draws is the only thing that has to change when it lands.
            let mut deployed = signals.deployed.clone();
            let live_watch = Arc::clone(&live_tls);
            let notify_watch = Arc::clone(&notify);
            let settings_watch = settings_tls.clone();
            let certificate_watch = tokio::spawn(async move {
                loop {
                    if *deployed.borrow() {
                        set_url(&live_watch, url_for(&settings_watch, TLS_PORT, true));
                        notify_watch();
                        return;
                    }
                    if deployed.changed().await.is_err() {
                        return;
                    }
                }
            });
            set_url(&live_tls, url_for(&settings_tls, TLS_PORT, true));
            notify();
            tokio::select! {
                served = serve_tls(listener, router_tls) => {
                    tls::unwatch();
                    certificate_watch.abort();
                    report_stopped(served, "tls");
                }
                // **The one thing that ends the spam.** The client owns its retry
                // ladder; this drops it the moment the authority says the domain is
                // over quota. Dropping the serve future is what releases 443.
                _ = wait_for(&mut signals.rate_limited) => {
                    tls::unwatch();
                    certificate_watch.abort();
                    tls::record_notice(&rate_limit_notice());
                }
            }
            // TLS is gone; the plain socket is the door that remains.
            set_url(&live_tls, url_for(&settings_tls, PORT, false));
            notify();
        }));
    }

    Ok((Running { tasks }, url))
}

/// Records the address the listener is answering on.
fn set_url(live: &Arc<std::sync::Mutex<Live>>, url: String) {
    if let Ok(mut live) = live.lock() {
        live.url = Some(url);
    }
}

/// Serves plain HTTP on a bound listener.
async fn serve_plain(listener: TcpListener, router: Router) -> std::io::Result<()> {
    axum::serve(
        listener,
        router.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
}

/// Serves the decoded TLS connections `rustls-acme` produces.
///
/// **`tap_io` is load-bearing, not decoration.** `axum` implements `ConnectInfo`
/// for `TcpListener` and for `TapIo`, but not for a hand-written `Listener` -- the
/// trait and `SocketAddr` are both foreign, so this app cannot implement it either.
/// Wrapping the TLS listener in `TapIo` gets that impl for free.
async fn serve_tls(listener: tls::TlsListener, router: Router) -> std::io::Result<()> {
    axum::serve(
        axum::serve::ListenerExt::tap_io(listener, |_| {}),
        router.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
}

/// Waits until a `watch` signal turns true.
///
/// Both things an order reports arrive from a log callback at an arbitrary moment,
/// which is why the current value is checked first -- a signal raised before this
/// was awaited would otherwise be missed.
async fn wait_for(receiver: &mut tokio::sync::watch::Receiver<bool>) {
    loop {
        if *receiver.borrow() {
            return;
        }
        if receiver.changed().await.is_err() {
            // The watch was dropped because the listener stopped. Nothing left to
            // wait for, and returning would spin the loop, so park forever.
            std::future::pending::<()>().await;
        }
    }
}

/// Logs how a serve ended.
fn report_stopped(served: std::io::Result<()>, which: &str) {
    if let Err(error) = served {
        tracing::warn!(%error, which, "an endpoint listener stopped");
    }
}

/// Binds an address, waiting out a socket that is still being released.
async fn rebind(address: &str) -> Result<TcpListener, std::io::Error> {
    let mut last = None;
    for attempt in 0..5u32 {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_millis(120 * u64::from(attempt))).await;
        }
        match TcpListener::bind(address).await {
            Ok(listener) => return Ok(listener),
            Err(error) => last = Some(error),
        }
    }
    Err(last.unwrap_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::AddrInUse,
            "the address could not be bound",
        )
    }))
}

/// Why HTTPS is off, in terms of the time the authority will accept an order.
fn blocked_notice(until: chrono::DateTime<chrono::Utc>) -> String {
    let local = until.with_timezone(&chrono::Local);
    format!(
        "Let's Encrypt refused this domain for too many certificates and will not accept \
         another order until {} ({} UTC). The address is being served over plain HTTP until then.",
        local.format("%H:%M on %d %B"),
        until.format("%H:%M")
    )
}

/// The notice for a refusal that arrived while the listener was already running.
fn rate_limit_notice() -> String {
    "Let's Encrypt refused a certificate for this domain because too many were issued \
     recently. The address is being served over plain HTTP until that window closes; the \
     settings page shows the time."
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **A refusal that already happened is not missed.** The signal is raised from
    /// a log callback, which can land before the listener gets around to waiting on
    /// it. Checking the current value first makes the order irrelevant.
    #[tokio::test]
    async fn a_rate_limit_raised_before_the_wait_still_ends_it() {
        let (signal, mut receiver) = tokio::sync::watch::channel(false);
        signal.send(true).expect("a receiver is held");
        // No timeout wrapper: if the pre-fired value were ignored this test would
        // hang, which is the failure being guarded against.
        wait_for(&mut receiver).await;
    }

    /// And one raised while the listener is already parked wakes it.
    #[tokio::test]
    async fn a_rate_limit_raised_during_the_wait_ends_it() {
        let (signal, mut receiver) = tokio::sync::watch::channel(false);
        let raised = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            signal.send(true).expect("a receiver is held");
        });
        wait_for(&mut receiver).await;
        raised.await.expect("join");
    }

    /// A dropped listener releases its port, so a restart binds the same fixed
    /// number rather than failing with "already in use" that is really "not yet
    /// let go".
    #[tokio::test]
    async fn a_dropped_listener_releases_its_port() {
        let first = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let address = first.local_addr().expect("addr");
        drop(first);
        let second = rebind(&address.to_string())
            .await
            .expect("the port must be bindable straight after the old listener goes");
        assert_eq!(second.local_addr().expect("addr"), address);
    }
}
