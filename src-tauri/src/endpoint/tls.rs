//! A certificate for the custom name, obtained and renewed in this process.
//!
//! # Why in-process and not a proxy
//!
//! Every external TLS terminator -- Caddy, nginx, a Cloudflare tunnel -- is a
//! second program to install, keep running and explain, and the cheapest of them
//! costs tens of megabytes of RAM for a job that is a few hundred bytes of
//! handshake. `rustls-acme` folds the ACME client into the listener the app
//! already runs: the same process, the same task, and no new thing to start.
//!
//! # Why TLS-ALPN-01 and not HTTP-01
//!
//! The challenge is answered **on port 443, inside the TLS handshake itself**, so
//! no second listener is needed and port 80 never has to be opened.
//!
//! # Why the account and the certificate are cached on disk
//!
//! Let's Encrypt rate-limits new orders per domain and new accounts per IP. A
//! process that re-registered on every launch would exhaust both within a day of
//! restarts. `DirCache` keeps the account key and the issued certificate under
//! the app's data root, so a restart re-uses what is already there and renewal
//! only happens when the certificate is genuinely close to expiry.

use std::io;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::task::{Context, Poll};

use axum::serve::Listener;
use futures_util::{Stream, StreamExt};
use rustls_acme::caches::DirCache;
use rustls_acme::{AcmeConfig, UseChallenge};
use tokio_util::compat::Compat;
use tracing::{info, warn};

/// The decoded TLS connection `axum` serves on.
///
/// `tokio_incoming` already converts `rustls`'s `futures` IO into tokio's, so there
/// is no `Compat` here -- the outer stream is the TLS session itself, wrapped in
/// `tokio_util`'s adapter because `axum::serve::Listener` requires tokio IO and
/// `rustls` speaks `futures` IO internally. `futures_rustls` is named through the
/// crate's own re-export so the two cannot resolve to different `rustls` versions.
pub type TlsStream = Compat<
    rustls_acme::futures_rustls::server::TlsStream<
        tokio_util::compat::Compat<tokio::net::TcpStream>,
    >,
>;

/// Where the account key and issued certificate live, beside the app's other data.
///
/// One folder per hostname, because a cache written for `a.example` is not valid
/// for `b.example`. The folder name is built by **whitelisting**, not by stripping
/// bad characters: a dot is legal in a hostname but `..` is a path, so every dot
/// that is not between two labels becomes an underscore. Nothing a caller sends
/// can then name a folder outside `acme/`.
pub fn cache_dir(data_root: &Path, host: &str) -> PathBuf {
    let mut slug = String::new();
    for character in host.chars() {
        match character {
            // A separator inside a name is kept; a leading or trailing one is not.
            '.' => slug.push('.'),
            '-' => slug.push('-'),
            _ if character.is_ascii_alphanumeric() => slug.push(character.to_ascii_lowercase()),
            _ => slug.push('_'),
        }
    }
    // `..`, `.`, and any leading dot are not a hostname and not a folder name.
    let trimmed = slug.trim_matches('.');
    let safe = if trimmed.is_empty() {
        "unnamed".to_string()
    } else {
        trimmed.replace("..", "_")
    };
    data_root.join("acme").join(safe)
}

/// The TCP half, as a `futures` stream of connections.
///
/// `rustls-acme` polls a stream of sockets, and `tokio::net::TcpListener` is not
/// one. Rather than pull in `tokio-stream` for a single adapter, the accept loop is
/// here: one `poll_accept` per wakeup, exactly what the stream contract asks for.
pub struct TokioTcpIncoming {
    pub listener: tokio::net::TcpListener,
}

impl Stream for TokioTcpIncoming {
    type Item = Result<tokio::net::TcpStream, io::Error>;

    fn poll_next(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        // Safe because the struct holds a `TcpListener`, which is `Unpin` and has
        // no address-sensitive fields; nothing is moved out of the pinned value.
        let this = self.get_mut();
        match this.listener.poll_accept(context) {
            Poll::Ready(Ok((stream, _))) => Poll::Ready(Some(Ok(stream))),
            Poll::Ready(Err(error)) => Poll::Ready(Some(Err(error))),
            Poll::Pending => Poll::Pending,
        }
    }
}

/// Drops the cached certificate so the next start orders a new one.
///
/// **Deleting is how renewal is asked for.** `rustls-acme` serves whatever is in
/// the cache and only places an order when there is nothing to serve, so there is
/// no "renew" flag to set: removing the file is the request. The account key is
/// deliberately left alone -- it identifies this installation to the authority,
/// and losing it would spend a new-account allowance for no reason.
///
/// The private key lives in the same file as the chain, so both go together.
pub fn forget_certificate(data_root: &Path, host: &str) {
    let dir = cache_dir(data_root, host);
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    for entry in entries.flatten() {
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with("cached_cert_")
        {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    // The rate-limit stamp goes too: a person asking to renew is asking to try
    // again, and leaving a cooldown in place would refuse the request they just
    // made without saying so.
    let _ = std::fs::remove_file(block_path(data_root, host));
}

/// Whether a certificate has actually been issued for this host.
///
/// **Asked of the cache, not of memory.** `rustls-acme` keeps the issued chain as
/// `cached_cert_<hash>` in the same folder as the account, so its presence is the
/// one fact that separates "the order is still running" from "there is something
/// to serve".
pub fn certificate_present(data_root: &Path, host: &str) -> bool {
    let dir = cache_dir(data_root, host);
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return false;
    };
    entries.flatten().any(|entry| {
        entry
            .file_name()
            .to_string_lossy()
            .starts_with("cached_cert_")
    })
}

/// The last refusal from the certificate authority, for the settings page.
///
/// **An ACME failure is otherwise invisible.** A listener with no certificate
/// answers every handshake with nothing, and a browser calls that
/// `ERR_SSL_PROTOCOL_ERROR` -- a sentence that names neither the app nor the
/// reason. The reason is real and specific (a rate limit, a name that does not
/// resolve, a closed port), so it is kept here and shown where the switch that
/// caused it lives.
static LAST_ERROR: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// The most recent refusal, if the last attempt did not succeed.
pub fn last_error() -> Option<String> {
    LAST_ERROR
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone()
}

fn record_error(message: String) {
    *LAST_ERROR
        .lock()
        .unwrap_or_else(|poison| poison.into_inner()) = Some(message);
}

/// Records why HTTPS is not available, when the reason was decided before an
/// order was sent.
pub fn record_notice(message: &str) {
    record_error(message.to_string());
}

/// Forgets the last refusal, called when a fresh order is about to be sent.
pub fn clear_error() {
    *LAST_ERROR
        .lock()
        .unwrap_or_else(|poison| poison.into_inner()) = None;
}

/// Where a rate limit is remembered, so a restart does not spend more quota.
///
/// **This is the file that stops an app restart from re-ordering.** The ACME
/// client retries a failed order on its own, and every launch built a fresh one,
/// so a refused order was repeated for as long as the app was being opened.
fn block_path(data_root: &Path, host: &str) -> PathBuf {
    cache_dir(data_root, host).join("rate-limit")
}

/// When the authority said it would accept an order again, if that is still ahead.
///
/// Read from disk rather than held in memory because the case this exists for is a
/// restart, and a process that has just started has no memory.
pub fn blocked_until(data_root: &Path, host: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    let stamp = std::fs::read_to_string(block_path(data_root, host)).ok()?;
    let stamp = stamp.trim();
    let naive = chrono::NaiveDateTime::parse_from_str(stamp, "%Y-%m-%d %H:%M:%S")
        .or_else(|_| chrono::NaiveDateTime::parse_from_str(stamp, "%Y-%m-%dT%H:%M:%SZ"))
        .ok()?;
    let until = naive.and_utc();
    (until > chrono::Utc::now()).then_some(until)
}

/// Records a rate limit so the next launch does not repeat the order.
fn remember_block(data_root: &Path, host: &str, until: &str) {
    let path = block_path(data_root, host);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, until);
}

/// What the error layer is watching: the cache folder a refusal belongs to, and a
/// way to tell the listener it must stop asking.
///
/// A `tracing` layer is installed once, at startup, and has no arguments to carry
/// per-listener state, so the current listener leaves this behind for it.
struct Watch {
    root: PathBuf,
    host: String,
    /// Fires when the authority refuses this domain for exceeding its issuance
    /// quota.
    ///
    /// **This is what stops the spam, and it has to be a channel rather than a
    /// flag.** `rustls-acme` retries a failed order on its own with an exponential
    /// backoff, and it has no idea that a 429 is a week-long ceiling rather than a
    /// hiccup. A `watch` rather than a `Notify` because the refusal arrives from a
    /// log callback at an arbitrary moment.
    rate_limited: tokio::sync::watch::Sender<bool>,
    /// Fires when a certificate was installed, so the page can stop waiting.
    ///
    /// **Without this the loader never ends.** An order completes in the background
    /// long after the press that started it returned, and nothing else in the app
    /// knows it happened.
    deployed: tokio::sync::watch::Sender<bool>,
    /// Every order's progress line, newest last, for the page's log.
    log: std::sync::Mutex<Vec<String>>,
}

/// The root and host the error layer is currently watching.
static WATCHED: std::sync::Mutex<Option<Watch>> = std::sync::Mutex::new(None);

/// How many progress lines the page can read back.
const LOG_LINES: usize = 40;

/// What a listener needs from the layer, kept as one value.
pub struct Signals {
    pub rate_limited: tokio::sync::watch::Receiver<bool>,
    pub deployed: tokio::sync::watch::Receiver<bool>,
}

fn watch(data_root: &Path, host: &str) -> Signals {
    let (rate_limited, rate_receiver) = tokio::sync::watch::channel(false);
    let (deployed, deployed_receiver) = tokio::sync::watch::channel(false);
    *WATCHED.lock().unwrap_or_else(|poison| poison.into_inner()) = Some(Watch {
        root: data_root.to_path_buf(),
        host: host.to_string(),
        rate_limited,
        deployed,
        log: std::sync::Mutex::new(Vec::new()),
    });
    Signals {
        rate_limited: rate_receiver,
        deployed: deployed_receiver,
    }
}

/// The order's progress lines, oldest first, for the page.
///
/// Empty when no listener has run since launch, which the page reads as "nothing
/// has been attempted yet".
pub fn log_lines() -> Vec<String> {
    WATCHED
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .as_ref()
        .map(|watch| {
            watch
                .log
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .clone()
        })
        .unwrap_or_default()
}

/// Appends one progress line, dropping the oldest once the window is full.
fn push_log(watch: &Watch, line: String) {
    let mut log = watch
        .log
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    if log.len() >= LOG_LINES {
        log.remove(0);
    }
    log.push(line);
}

/// Stops filing refusals, called when the listener is torn down.
///
/// Without this a stopped listener's name would still be attached to the global
/// layer, so a refusal from a listener started later would be written under a host
/// that is no longer being served.
pub fn unwatch() {
    *WATCHED.lock().unwrap_or_else(|poison| poison.into_inner()) = None;
}

/// The retry time inside a rate-limit body, as the CA spelled it.
///
/// The body carries `retry after 2026-11-13 02:09:35 UTC`, and only the stamp is
/// used: it is what the next attempt is gated on.
fn retry_stamp(raw: &str) -> Option<String> {
    let tail = raw.split("retry after ").nth(1)?;
    let stamp = tail.chars().take(19).collect::<String>();
    (stamp.len() == 19).then_some(stamp)
}

/// Turns the crate's debug dump into one sentence a person can act on.
///
/// The raw event is a nested `Debug` of a `reqwest` response body. The useful part
/// is the CA's own `detail` and the time it says to come back, so those are lifted
/// out and everything else is dropped.
fn summarize(raw: &str) -> String {
    if raw.contains("rateLimited") || raw.contains("too many certificates") {
        return match retry_stamp(raw) {
            Some(stamp) => format!(
                "Let's Encrypt is rate-limiting this domain: too many certificates were \
                 issued for it recently. The next attempt it will accept is {stamp} UTC. \
                 It is not retried until then -- retrying only gets refused."
            ),
            None => "Let's Encrypt is rate-limiting this domain: too many certificates were \
                     issued for it recently. Nothing on this machine can shorten that."
                .to_string(),
        };
    }
    if raw.contains("unauthorized") || raw.contains("DNS problem") {
        return "Let's Encrypt could not reach this name: it did not resolve to this \
                machine, or port 443 is not forwarded to it."
            .to_string();
    }
    // Unknown shape: keep a bounded prefix rather than hiding it, because an
    // unclassified refusal still names its cause better than nothing does.
    let trimmed = raw.trim();
    let mut short = trimmed.chars().take(300).collect::<String>();
    if trimmed.chars().count() > 300 {
        short.push('…');
    }
    short
}

/// Picks an ACME failure out of the log stream.
///
/// `rustls-acme` reports through `log`, and it consumes its own events inside the
/// incoming stream, so the listener cannot see them. This layer is the seam that
/// puts them somewhere the page can read.
pub struct ErrorLayer;

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for ErrorLayer {
    fn on_event(
        &self,
        event: &tracing::Event<'_>,
        _context: tracing_subscriber::layer::Context<'_, S>,
    ) {
        // Nothing is filtered on the event's own target here, and that is the fix
        // for a bug that made every refusal invisible.
        //
        // **`tracing-log` gives every `log` record the same target, `"log"`.** It
        // builds one static callsite per level, and the crate's real target
        // travels in a `log.target` *field* instead. Checking
        // `metadata().target()` therefore rejected every record `rustls-acme` ever
        // produced. Both are read from the fields below, and the filter is applied
        // after the visit rather than before it.
        let mut message = Message::default();
        event.record(&mut message);
        let Some(text) = message.text else {
            return;
        };
        // A record that names no `log.target` came from `tracing` directly. Those
        // are ours and are not ACME output, so they are left alone.
        let Some(target) = message.target else {
            return;
        };
        if !target.starts_with("rustls_acme") {
            return;
        }
        let level = *event.metadata().level();

        let record = WATCHED
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .as_ref()
            .map(|watch| {
                (
                    watch.root.clone(),
                    watch.host.clone(),
                    watch.rate_limited.clone(),
                    watch.deployed.clone(),
                )
            });
        let Some((root, host, rate_limited, deployed)) = record else {
            return;
        };

        // Every line is kept for the page, not only the failures: an order that is
        // going well is silent otherwise, and someone who pressed the switch needs
        // to see that something is happening.
        if level == tracing::Level::INFO || level == tracing::Level::WARN {
            if let Some(watch) = WATCHED
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .as_ref()
            {
                push_log(watch, progress_line(&text));
            }
        }

        // **A deployed certificate ends the wait.** `DeployedNewCert` is the
        // crate's own word for it, and `DeployedCachedCert` means one was found and
        // is now being served -- equally the end of "waiting for one".
        if text.contains("DeployedNewCert") || text.contains("DeployedCachedCert") {
            clear_error();
            let _ = deployed.send(true);
        }

        if level != tracing::Level::ERROR {
            return;
        }

        // **A rate limit is written down before anything else happens.** The client
        // would otherwise retry within seconds, and again on the next launch,
        // spending nothing and achieving nothing.
        //
        // **One condition decides both.** A `retry after` stamp *is* the authority
        // saying "not before this time", so the same test that makes the refusal
        // worth remembering makes it worth stopping for.
        if let Some(stamp) = retry_stamp(&text) {
            // Persisted first, so a crash between the two still leaves the next
            // launch quiet.
            remember_block(&root, &host, &stamp);
            // Then the running client is told to stop. `rustls-acme` owns its retry
            // loop and would otherwise spread the same order over its backoff
            // ladder, which is the difference between one 429 and seven.
            let _ = rate_limited.send(true);
        }
        record_error(summarize(&text));
    }
}

/// One progress line, trimmed to what the page should show.
fn progress_line(raw: &str) -> String {
    if raw.contains("rateLimited") || raw.contains("BadAuth") || raw.contains("Non2xxStatus") {
        return summarize(raw);
    }
    raw.trim().to_string()
}

struct Message {
    /// The text `rustls-acme` logged, e.g. `event: Order(Acme(..429..))`.
    text: Option<String>,
    /// The record's `log.target`, which is where the crate names itself.
    target: Option<String>,
}

impl Default for Message {
    fn default() -> Self {
        Self {
            text: None,
            target: None,
        }
    }
}

impl tracing::field::Visit for Message {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        match field.name() {
            "message" => self.text = Some(format!("{value:?}")),
            // A `log` record passes its target as this field. It arrives as a
            // string *value*, so `record_str` below is the path that actually
            // fires; this arm covers a `Debug`-recorded target.
            "log.target" => self.target = Some(format!("{value:?}").trim_matches('"').to_string()),
            _ => {}
        }
    }

    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        match field.name() {
            "message" => self.text = Some(value.to_string()),
            "log.target" => self.target = Some(value.to_string()),
            _ => {}
        }
    }
}

/// The TLS listener a caller hands to `axum::serve`.
///
/// `axum::serve` wants a [`Listener`], and `rustls-acme` produces a stream of
/// decoded TLS connections. This adapter is the few lines between them.
pub struct TlsListener {
    incoming: Pin<Box<dyn Stream<Item = Result<TlsStream, io::Error>> + Send>>,
    local: SocketAddr,
}

impl Listener for TlsListener {
    type Io = TlsStream;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            match self.incoming.next().await {
                Some(Ok(stream)) => return (stream, self.local),
                Some(Err(error)) => {
                    // One connection failing is not the listener failing: a probe
                    // with the wrong SNI, a port scanner, a client that hung up
                    // mid-handshake. Logged and skipped, because a single bad peer
                    // must not close the door.
                    warn!(%error, "a TLS connection was refused");
                }
                // The stream only ends when the TCP listener does, which here means
                // the listener is being stopped. Parking is correct: the caller
                // aborts this task, and a panic would take the process.
                None => std::future::pending().await,
            }
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        Ok(self.local)
    }
}

/// Starts the ACME client and wraps the bound socket in TLS.
///
/// Returns the listener to serve on, plus a signal that fires if the authority
/// refuses this domain for exceeding its quota. **The caller has to watch that
/// signal**, because this function cannot stop the order by itself: the client's
/// retry loop belongs to `rustls-acme`, and the only way to end it is to drop the
/// incoming stream -- which means tearing down the listener.
///
/// The certificate is **not** issued before this returns: an order takes seconds
/// to minutes, and blocking startup on a CA would leave the app unable to open a
/// window while the network was slow.
pub async fn listen(
    listener: tokio::net::TcpListener,
    host: &str,
    email: &str,
    data_root: &Path,
) -> Result<(TlsListener, Signals), String> {
    if let Some(until) = blocked_until(data_root, host) {
        let local = until.with_timezone(&chrono::Local);
        return Err(format!(
            "Let's Encrypt refused this domain for too many certificates and will not \
             accept another order until {} ({} UTC). Retrying before then cannot work, \
             so no attempt was made.",
            local.format("%H:%M on %d %B"),
            until.format("%H:%M")
        ));
    }
    let local = listener
        .local_addr()
        .map_err(|error| format!("The TLS listener has no address: {error}"))?;
    let cache = cache_dir(data_root, host);
    std::fs::create_dir_all(&cache)
        .map_err(|error| format!("The certificate cache could not be created: {error}"))?;

    let mut config = AcmeConfig::new([host])
        .cache(DirCache::new(cache.clone()))
        // Production, not staging: the certificate has to be one a browser trusts
        // without a warning page. Rate limits are real, which is exactly why the
        // cache above exists.
        .directory_lets_encrypt(true)
        // Named rather than relied on as a default: this is the property that keeps
        // port 80 closed, and a future default changing must not quietly start a
        // second listener.
        .challenge_type(UseChallenge::TlsAlpn01);
    if !email.trim().is_empty() {
        config = config.contact_push(format!("mailto:{}", email.trim()));
    }

    info!(host, cache = %cache.display(), "requesting a certificate");

    // So a refusal can be filed under this name: the layer is global and the
    // listener is not, and the stamp has to reach `remember_block` before the
    // client retries.
    let signals = watch(data_root, host);

    let state = config.state();
    // Empty ALPN: this listener serves HTTPS, not a protocol a client negotiates by
    // name. The challenge's own ALPN is answered by the library's separate config.
    let incoming = state.tokio_incoming(TokioTcpIncoming { listener }, Vec::new());
    Ok((
        TlsListener {
            incoming: Box::pin(incoming),
            local,
        },
        signals,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **The one that stops a restart from spending more quota.** A rate limit is
    /// remembered on disk so the next launch does not send an order the authority
    /// has already said it will refuse.
    #[test]
    fn a_rate_limit_is_remembered_and_expires() {
        let root = std::env::temp_dir().join(format!("projectz-tls-{}", std::process::id()));
        let host = "example.test";

        assert_eq!(blocked_until(&root, host), None, "nothing recorded yet");

        // The stamp the CA puts in its refusal, a minute ahead.
        let soon = chrono::Utc::now() + chrono::Duration::minutes(1);
        remember_block(&root, host, &soon.format("%Y-%m-%d %H:%M:%S").to_string());
        assert!(
            blocked_until(&root, host).is_some(),
            "a stated retry time must block an order"
        );

        // A stamp that has passed is not a block: the window closed, so an attempt
        // is allowed again without anyone deleting a file.
        let past = chrono::Utc::now() - chrono::Duration::minutes(1);
        remember_block(&root, host, &past.format("%Y-%m-%d %H:%M:%S").to_string());
        assert_eq!(
            blocked_until(&root, host),
            None,
            "an expired stamp blocks nothing"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    /// **The end-to-end path the spam depends on.** A refusal arrives as a `log`
    /// record from `rustls-acme`; the layer has to lift the stamp out of it, write
    /// it down, and raise the signal that tears the client down.
    #[test]
    fn a_refusal_is_written_down_and_signalled() {
        use tracing_subscriber::layer::SubscriberExt as _;

        let root = std::env::temp_dir().join(format!("projectz-tls-signal-{}", std::process::id()));
        let host = "signal.test";
        let signal = watch(&root, host);
        // The shape of the crate's own message, including the stamp.
        let payload = format!(
            "event: Order(Acme(HttpRequest(Non2xxStatus {{ status_code: 429, body: \"retry \
             after {} UTC\" }})))",
            (chrono::Utc::now() + chrono::Duration::hours(1)).format("%Y-%m-%d %H:%M:%S")
        );
        let subscriber = tracing_subscriber::fmt()
            .with_writer(std::io::sink)
            .finish()
            .with(ErrorLayer);
        // **Raised through `log`, which is the only path that matters here.**
        // `rustls-acme` speaks the `log` facade, so the event's fields are built by
        // `tracing-log`, not by the `tracing` macros.
        tracing::subscriber::with_default(subscriber, || {
            let _ = tracing_log::LogTracer::init();
            log::error!(target: "rustls_acme::incoming", "{}", payload);
        });

        assert!(
            blocked_until(&root, host).is_some(),
            "the retry time must be persisted so the next launch does not re-order"
        );
        assert!(
            *signal.rate_limited.borrow(),
            "the running client must be told to stop, not just the next launch"
        );
        unwatch();
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The retry time is lifted out of the CA's own body, because that is the only
    /// part of a 429 that says when asking again is allowed.
    #[test]
    fn the_retry_stamp_is_read_from_the_refusal() {
        let body = "{\\\"detail\\\": \\\"too many certificates (50) already issued for \
                    \\\\\\\"xubi.org\\\\\\\" in the last 168h0m0s, retry after 2026-11-13 \
                    02:09:35 UTC: see https://letsencrypt.org/docs/rate-limits/\\\"}";
        assert_eq!(retry_stamp(body).as_deref(), Some("2026-11-13 02:09:35"));
        assert_eq!(retry_stamp("something else entirely"), None);
    }

    /// The cache is one folder per hostname, and a name cannot escape `acme/`.
    #[test]
    fn the_cache_is_one_folder_per_hostname() {
        let root = Path::new("data");
        assert_eq!(
            cache_dir(root, "pixo.xubi.org"),
            cache_dir(root, "pixo.xubi.org")
        );
        assert_ne!(
            cache_dir(root, "pixo.xubi.org"),
            cache_dir(root, "other.xubi.org")
        );
        // Path separators and anything Windows rejects cannot reach the disk.
        let hostile = cache_dir(root, "../../etc/passwd");
        assert!(hostile.starts_with(root.join("acme")));
        assert!(!hostile.to_string_lossy().contains(".."));
    }

    /// A TCP listener satisfies the stream `rustls-acme` polls, so the adapter is a
    /// real one rather than a shape that only type-checks.
    #[tokio::test]
    async fn the_tcp_adapter_yields_a_connection() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let address = listener.local_addr().expect("addr");
        let mut incoming = TokioTcpIncoming { listener };
        let connect = tokio::spawn(async move { tokio::net::TcpStream::connect(address).await });
        let accepted = incoming.next().await.expect("one connection").expect("ok");
        assert!(connect.await.expect("join").is_ok());
        assert_eq!(accepted.peer_addr().expect("peer").ip(), address.ip());
    }
}
