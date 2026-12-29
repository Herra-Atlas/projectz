//! Turning the stored policy into concrete proxy settings.
//!
//! Three consumers need three shapes of the same decision:
//!
//! - a `reqwest::ClientBuilder` for clients this app builds itself (providers,
//!   remote MCP transports),
//! - a list of environment variables for a spawned MCP child process, which
//!   speaks HTTP through its own runtime and only knows proxies from its env,
//! - a brief process-environment override for `kestrelsearch`, whose public
//!   transport options carry no proxy field and therefore read the standard
//!   proxy variables when its clients are built.

use std::ffi::OsString;
use std::sync::Mutex;

use reqwest::ClientBuilder;

use super::settings::{self, Scope};
use super::tor;

/// The port the scheduler tries first and the address a client points at when
/// the process is not up. An enabled scope whose Tor process has died then
/// fails against this port instead of silently going direct.
pub const DEFAULT_SOCKS_PORT: u16 = 9050;

/// The SOCKS URL for `scope`, when the policy routes it through Tor.
pub fn proxy_url(scope: Scope) -> Option<String> {
    if !settings::uses(scope) {
        return None;
    }
    let port = tor::socks_port().unwrap_or(DEFAULT_SOCKS_PORT);
    Some(format!("socks5h://127.0.0.1:{port}"))
}

/// Applies the policy's proxy to a builder.
///
/// `socks5h` matters: the `h` resolves the destination hostname inside Tor
/// rather than locally, so the app does not leak a DNS query outside the
/// tunnel. With a proxy set, reqwest stops consulting the system/environment
/// proxy, which keeps each scope deterministic.
pub fn apply(builder: ClientBuilder, scope: Scope) -> ClientBuilder {
    let Some(url) = proxy_url(scope) else {
        return builder;
    };
    let proxy = reqwest::Proxy::all(&url)
        .expect("a socks5h URL with a numeric loopback port is always a valid proxy");
    builder.proxy(proxy)
}

/// A default-pool client for `scope` (used by remote MCP transports).
pub fn build(scope: Scope) -> Result<reqwest::Client, String> {
    apply(reqwest::Client::builder(), scope)
        .build()
        .map_err(|error| format!("Could not prepare the HTTP client: {error}"))
}

/// Proxy environment variables for a spawned child process in `scope`.
///
/// Both cases are set because tools disagree about which they read; `NO_PROXY`
/// is cleared so an inherited bypass list cannot pull a request back out.
/// `NODE_USE_ENV_PROXY=1` is the switch newer Node versions require before
/// their built-in `fetch` (undici) honours proxy environment variables at all.
/// This is best-effort by nature: a server whose HTTP library ignores the
/// standard variables will still connect directly.
pub fn child_env(scope: Scope) -> Vec<(&'static str, String)> {
    let Some(url) = proxy_url(scope) else {
        return Vec::new();
    };
    let mut env = Vec::new();
    for key in [
        "ALL_PROXY",
        "all_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
    ] {
        env.push((key, url.clone()));
    }
    env.push(("NO_PROXY", String::new()));
    env.push(("no_proxy", String::new()));
    env.push(("NODE_USE_ENV_PROXY", String::from("1")));
    env
}

/// Variables the env-window helper owns and restores.
const PROXY_VARS: [&str; 6] = [
    "ALL_PROXY",
    "all_proxy",
    "HTTPS_PROXY",
    "https_proxy",
    "HTTP_PROXY",
    "http_proxy",
];
const BYPASS_VARS: [&str; 2] = ["NO_PROXY", "no_proxy"];

/// Runs `build` with the process proxy environment pointed at `scope`'s route.
///
/// # Why the process environment at all
///
/// `kestrelsearch` builds its own `reqwest`/`primp` clients and offers no proxy
/// option in its public transport settings. Both underlying libraries read the
/// standard proxy variables at client-build time, so this sets them for the
/// call that constructs the client and restores the previous values right
/// after. A mutex serialises the window so two scopes' builds cannot see each
/// other's env. When the scope is not Tor-routed, the environment is left
/// untouched -- existing system/env proxy behaviour is preserved.
pub fn with_proxy_env<T>(scope: Scope, build: impl FnOnce() -> T) -> T {
    let Some(url) = proxy_url(scope) else {
        return build();
    };
    static ENV_LOCK: Mutex<()> = Mutex::new(());
    let _lock = ENV_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());

    let restore = EnvRestore::capture();
    for key in PROXY_VARS {
        std::env::set_var(key, &url);
    }
    for key in BYPASS_VARS {
        std::env::set_var(key, "");
    }
    let result = build();
    drop(restore);
    result
}

/// Puts the proxy variables back even if `build` unwinds.
struct EnvRestore {
    saved: Vec<(&'static str, Option<OsString>)>,
}

impl EnvRestore {
    fn capture() -> Self {
        let mut saved = Vec::with_capacity(PROXY_VARS.len() + BYPASS_VARS.len());
        for key in PROXY_VARS.into_iter().chain(BYPASS_VARS) {
            saved.push((key, std::env::var_os(key)));
        }
        Self { saved }
    }
}

impl Drop for EnvRestore {
    fn drop(&mut self) {
        for (key, value) in self.saved.drain(..) {
            match value {
                Some(value) => std::env::set_var(key, value),
                None => std::env::remove_var(key),
            }
        }
    }
}
