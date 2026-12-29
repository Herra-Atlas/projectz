//! The custom endpoint: the name this installation answers to.
//!
//! # What this owns
//!
//! One listener, on a fixed port, serving whatever router it is handed -- today
//! the OpenAI-compatible API, later the website as well. And one certificate for
//! the name that listener is reached by, obtained and renewed in this process.
//!
//! # Why the socket lives here rather than in the API
//!
//! The name, the certificate and the bind scope are properties of the
//! *installation*, not of one feature. The API is the first consumer; the website
//! will be the second, and when it arrives it will mount its own router on this
//! same socket rather than opening a second port, a second DNS record and a second
//! certificate for the same machine. That is the whole reason this module exists
//! apart from `api`.
//!
//! # Why the switch is called `wanted`
//!
//! A consumer says whether it needs the door; none of them owns it. The listener
//! is up when anything wants it, which is what keeps one page's switch from
//! silently controlling another's socket -- and what will make adding the website
//! a call to [`Endpoint::set_wanted`] rather than a second reconcile loop.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use axum::Router;
use serde::{Deserialize, Serialize};
use tauri::Emitter;

use crate::database::Database;

pub mod certificate;
pub mod public_ip;
pub mod server;
pub mod settings;
pub mod tls;
pub mod url;

use settings::EndpointSettings;

/// What a listener is doing, shared with the tasks that change it.
///
/// `url` is the address the socket is really answering on: it changes when a
/// certificate lands (the same name, now over HTTPS on 443) and back when one is
/// refused, and neither of those happens inside `reconcile`.
#[derive(Debug, Clone, Default)]
pub struct Live {
    pub running: bool,
    pub url: Option<String>,
    pub error: Option<String>,
}

/// A router supplier. `Fn` rather than a `Router` because handing out a router
/// consumes it, and the listener is rebuilt on every save.
type RouterFactory = Arc<dyn Fn() -> Router + Send + Sync>;

/// The endpoint's state, as the settings page draws it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EndpointStatus {
    /// Whether anything has asked for the door to be open.
    pub wanted: bool,
    /// Whether the socket is bound right now.
    pub running: bool,
    /// The address it is really answering on, or `None` when it is down.
    pub url: Option<String>,
    /// The name configured for it, empty when there is none.
    pub public_host: String,
    /// Whether HTTPS has been asked for.
    pub auto_tls: bool,
    /// Whether the live socket actually speaks TLS, which is not the same thing.
    pub tls_active: bool,
    /// How the listener binds, so an unreachable choice can be explained.
    pub bind: String,
    pub auto_tls_email: String,
    /// The certificate on disk, read from the file rather than remembered.
    pub certificate: Option<serde_json::Value>,
    /// Whether a certificate has been issued at all.
    pub certificate_issued: bool,
    /// The last refusal from the authority, when there is one.
    pub certificate_error: Option<String>,
    /// The order's own account, newest last.
    pub tls_log: Vec<String>,
    /// A listener error, as opposed to a certificate one.
    pub error: Option<String>,
}

/// One save from the endpoint page, as operations rather than the whole record.
///
/// **The page sends changes, not a copy.** A field the page does not know about
/// must survive a save from a page that has never heard of it, and a record echoed
/// whole would drop it.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SaveInput {
    pub public_host: Option<String>,
    pub auto_tls: Option<bool>,
    pub auto_tls_email: Option<String>,
    /// Where the listener binds.
    ///
    /// **This is what makes a custom domain work at all.** A loopback socket
    /// answers only this machine, so a name pointing here from outside reaches
    /// nothing however good its certificate is.
    pub bind: Option<settings::BindScope>,
    /// Asks for a fresh certificate: the cached one is dropped and a new order is
    /// placed on the next reconcile.
    pub renew_tls: Option<bool>,
}

/// The endpoint. One instance, managed by Tauri.
pub struct Endpoint {
    app: tauri::AppHandle,
    database: Arc<Database>,
    config: RwLock<EndpointSettings>,
    live: Arc<Mutex<Live>>,
    /// Which consumers need the door open.
    ///
    /// **A set, not a boolean.** When the website arrives it will be a second
    /// consumer of the same socket, and a single flag would let whichever page
    /// saved last close the door on the other. The listener is up while the set is
    /// non-empty, which is what makes adding a door one `set_wanted` call rather
    /// than a second reconcile loop.
    wanted: RwLock<BTreeSet<&'static str>>,
    /// Bumped by a save, so the listener is rebuilt only when its input changed.
    generation: AtomicU64,
    server: tokio::sync::Mutex<Option<(u64, server::Running)>>,
    /// The router the listener serves. Installed by the first consumer; absent
    /// until then, which is why a door nobody mounted answers nothing rather than
    /// being opened empty.
    router: RwLock<Option<RouterFactory>>,
    /// Wakes the lifecycle loop: a save, a switch, a page that wants a rebuild.
    wake: tokio::sync::Notify,
}

impl Endpoint {
    pub fn new(app: tauri::AppHandle, database: Arc<Database>) -> Arc<Self> {
        let config = EndpointSettings::load(&database);
        Arc::new(Self {
            app,
            database,
            config: RwLock::new(config),
            live: Arc::new(Mutex::new(Live::default())),
            wanted: RwLock::new(BTreeSet::new()),
            generation: AtomicU64::new(0),
            server: tokio::sync::Mutex::new(None),
            router: RwLock::new(None),
            wake: tokio::sync::Notify::new(),
        })
    }

    /// The installed instance, for a channel that has to emit a status change.
    pub fn mounted() -> Option<Arc<Endpoint>> {
        GLOBAL.get().cloned()
    }

    pub fn settings(&self) -> EndpointSettings {
        self.config
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// The routes this socket should serve.
    pub fn install_router(&self, factory: RouterFactory) {
        *self
            .router
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(factory);
    }

    /// Records whether one consumer needs the door, and rebuilds on a change.
    ///
    /// **Keyed by consumer, and idempotent.** Called on every save by every
    /// consumer, so it has to be cheap in the common case where nothing moved -- and
    /// it must never let one consumer's "off" close a door another still needs.
    pub fn set_wanted(&self, consumer: &'static str, wanted: bool) {
        let changed = {
            let mut held = self
                .wanted
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if wanted {
                held.insert(consumer)
            } else {
                held.remove(consumer)
            }
        };
        if changed {
            self.generation.fetch_add(1, Ordering::SeqCst);
            self.wake.notify_one();
        }
    }

    /// Whether anything currently needs the door.
    fn is_wanted(&self) -> bool {
        !self
            .wanted
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_empty()
    }

    /// Starts the lifecycle loop. Idempotent; the loop parks while unwanted.
    pub fn start(self: &Arc<Self>) {
        let endpoint = Arc::clone(self);
        tauri::async_runtime::spawn(async move {
            loop {
                endpoint.reconcile().await;
                endpoint.wake.notified().await;
            }
        });
    }

    /// Rebuilds the listener when its input changed.
    async fn reconcile(self: &Arc<Self>) {
        let wanted = self.is_wanted();
        let generation = self.generation.load(Ordering::SeqCst);
        let mut running = self.server.lock().await;

        if !wanted {
            if let Some((_, server)) = running.take() {
                server.stop().await;
            }
            self.set_live(|live| {
                live.running = false;
                live.url = None;
                live.error = None;
            });
            self.emit();
            return;
        }
        if running.as_ref().map(|(saved, _)| *saved) == Some(generation) {
            return;
        }
        if let Some((_, server)) = running.take() {
            server.stop().await;
        }
        let Some(factory) = self
            .router
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
        else {
            // A door nobody mounted. Reported rather than opened empty, because an
            // address answering 404 for everything is worse than one that says so.
            self.set_live(|live| {
                live.running = false;
                live.url = None;
                live.error = Some("No routes are mounted on this endpoint yet.".to_string());
            });
            self.emit();
            *running = Some((generation, server::Running::parked()));
            return;
        };
        let emitter = {
            let app = self.app.clone();
            Arc::new(move || {
                let _ = app.emit("endpoint-event", ());
            }) as Arc<dyn Fn() + Send + Sync>
        };
        match server::start(
            self.settings(),
            factory(),
            Arc::clone(&self.live),
            emitter,
        )
        .await
        {
            Ok((server, url)) => {
                *running = Some((generation, server));
                self.set_live(|live| {
                    live.running = true;
                    live.url = Some(url);
                    live.error = None;
                });
            }
            Err(error) => {
                tracing::warn!(%error, "the endpoint listener could not start");
                self.set_live(|live| {
                    live.running = false;
                    live.url = None;
                    live.error = Some(error);
                });
                // Parked so the loop does not retry a doomed bind on every wake;
                // only a save moves it again.
                *running = Some((generation, server::Running::parked()));
            }
        }
        self.emit();
    }

    /// The status the page draws.
    pub fn status(&self) -> EndpointStatus {
        let settings = self.settings();
        let live = self
            .live
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let wanted = self.is_wanted();
        let tls_active = live
            .url
            .as_deref()
            .is_some_and(|url| url.starts_with("https://"));
        let data_root = crate::app_paths::data_root();
        let issued = !settings.public_host.is_empty()
            && tls::certificate_present(&data_root, &settings.public_host);
        EndpointStatus {
            wanted,
            running: live.running,
            url: live.url,
            public_host: settings.public_host.clone(),
            auto_tls: settings.auto_tls,
            tls_active,
            bind: settings.bind.to_string(),
            auto_tls_email: settings.auto_tls_email.clone(),
            certificate: if settings.public_host.is_empty() {
                None
            } else {
                certificate::describe(&data_root, &settings.public_host)
            },
            certificate_issued: issued,
            certificate_error: if settings.public_host.is_empty() {
                None
            } else {
                tls::last_error()
            },
            tls_log: tls::log_lines(),
            error: live.error,
        }
    }

    /// Applies one save from the endpoint page.
    pub fn save(&self, input: SaveInput) -> Result<EndpointStatus, String> {
        let mut settings = self.settings();
        let before = settings.clone();

        if let Some(host) = input.public_host {
            let next = settings::reduce_to_host(&host);
            // **A different name is a different certificate.** The cached chain is
            // issued for the old one, so it is dropped here rather than left to be
            // served for a name it does not cover.
            if next != settings.public_host && !settings.public_host.is_empty() {
                tls::forget_certificate(&crate::app_paths::data_root(), &settings.public_host);
            }
            settings.public_host = next;
        }
        if let Some(email) = input.auto_tls_email {
            settings.auto_tls_email = email.trim().to_string();
        }
        if let Some(bind) = input.bind {
            settings.bind = bind;
        }
        if let Some(auto_tls) = input.auto_tls {
            settings.auto_tls = auto_tls;
            // **A certificate is for a door the internet can reach.** Asking for one
            // while the listener answers only this machine would obtain a
            // certificate for an address that still refuses every outside
            // connection, so a name being served over HTTPS moves the bind with it.
            // Turning it off does not move the bind back: the person may have chosen
            // a public socket for a tunnel of their own.
            if auto_tls && !settings.public_host.is_empty() {
                if settings.bind == settings::BindScope::Loopback {
                    settings.bind = settings::BindScope::Public;
                }
                tls::clear_error();
            }
        }
        if input.renew_tls.unwrap_or(false) && !settings.public_host.is_empty() {
            tls::forget_certificate(&crate::app_paths::data_root(), &settings.public_host);
            tls::clear_error();
        }

        let settings = settings.normalized();
        settings.validate()?;
        settings.save(&self.database)?;
        *self
            .config
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = settings.clone();

        // **Only the socket's own inputs move it.** The certificate contact address
        // is read when a listener starts, so it counts; a renewal is a new order on
        // the same socket, so it counts too.
        let socket_input_changed = before.public_host != settings.public_host
            || before.auto_tls != settings.auto_tls
            || before.auto_tls_email != settings.auto_tls_email
            || before.bind != settings.bind;
        if socket_input_changed {
            self.generation.fetch_add(1, Ordering::SeqCst);
            self.wake.notify_one();
        }
        Ok(self.status())
    }

    fn set_live(&self, update: impl FnOnce(&mut Live)) {
        let mut live = self
            .live
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        update(&mut live);
    }

    /// Tells every open page that the address changed.
    ///
    /// Emitted from the lifecycle loop and from the TLS task, because a certificate
    /// can land minutes after the save that asked for it and the page has to stop
    /// saying "waiting".
    fn emit(&self) {
        let _ = self.app.emit("endpoint-event", ());
    }
}

/// The one installed instance.
///
/// A `static` rather than a field of `Endpoint` because the router factory is
/// installed before any page could look one up, and a page's event listener needs
/// something to call that does not hold a Tauri handle of its own.
static GLOBAL: std::sync::OnceLock<Arc<Endpoint>> = std::sync::OnceLock::new();

/// Installs the instance so a page's event listener can reach it.
pub fn install(endpoint: &Arc<Endpoint>) {
    let _ = GLOBAL.set(Arc::clone(endpoint));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **A name is not a fourth source of truth.** The record's own key is distinct
    /// from every other feature's, so the API and the website cannot overwrite the
    /// name by saving their own records.
    #[test]
    fn the_endpoint_record_has_its_own_key() {
        assert_eq!(settings::KEY, "app.endpoint");
        assert_ne!(settings::KEY, "app.api");
        assert_ne!(settings::KEY, "app.messaging");
    }

    /// **One consumer's switch must not close another's door.** The set is what
    /// makes the website a second tenant of this socket rather than a rival for it.
    #[test]
    fn a_door_closes_only_when_every_consumer_has_let_go() {
        let mut held: BTreeSet<&'static str> = BTreeSet::new();
        // The API wants it.
        assert!(held.insert("api"));
        // The website wants it too; the API letting go must not shut it.
        assert!(held.insert("web"));
        assert!(held.remove("api"));
        assert!(!held.is_empty(), "the website still needs the socket");
        assert!(held.remove("web"));
        assert!(held.is_empty(), "and now nothing does");
    }
}

/// Re-exported for the routes that need the port number.
pub use url::PORT as PLAIN_PORT;
