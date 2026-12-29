//! Per-scope network routing through a local Tor SOCKS proxy.
//!
//! # Why a policy, not a global proxy
//!
//! A VPN-style toggle that redirected the whole process would have to touch
//! every HTTP client the app builds and would still miss the WebView -- and
//! "everyone uses Tor" is the wrong default for an app whose local model and
//! provider traffic is often just as private as the search. Each outbound
//! surface declares a [`Scope`], and the stored policy decides whether that
//! scope uses the local Tor SOCKS port.
//!
//! # No silent fallback
//!
//! When a scope is set to use Tor, the proxy URL is applied even if the Tor
//! process has not finished starting: requests then fail against the local
//! SOCKS port instead of quietly going out directly. A privacy switch that
//! degrades to "direct" when something is wrong is worse than an error.

pub mod client;
pub mod commands;
pub mod install;
pub mod settings;
pub mod tor;
pub mod traffic;

pub use settings::Scope;
