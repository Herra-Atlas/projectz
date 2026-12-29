//! This machine's public address, resolved once and remembered.
//!
//! # Why a lookup at all
//!
//! The operating system knows the interface addresses a machine has, not the
//! address the internet sees. Behind a home router those are different, and a
//! public URL built from the interface address (192.168.x.x) is not reachable
//! from outside. The only honest source is a service that echoes the address it
//! was called from.
//!
//! # Why the callers read a cache instead of awaiting
//!
//! The URL builders are synchronous and run while a settings page is drawn. A
//! network call there would either block the page or make the function async for
//! no gain. `resolve` is awaited once by the listener that advertises the result,
//! and every later read is a lock and a copy.

use std::net::IpAddr;
use std::str::FromStr;
use std::sync::RwLock;
use std::time::Duration;

/// The last address a lookup answered with.
///
/// `None` means "not known yet", and every caller treats that as "fall back to
/// another address" rather than as a failure.
static CACHE: RwLock<Option<IpAddr>> = RwLock::new(None);

/// Services that answer with the caller's address as plain text.
///
/// Plain text rather than JSON because there is nothing to parse and therefore
/// nothing to break; a second host is listed because one is a dependency this app
/// cannot control.
const ECHO_URLS: [&str; 2] = ["https://api.ipify.org", "https://ifconfig.me/ip"];

/// How long a lookup may take before it is abandoned.
const TIMEOUT: Duration = Duration::from_secs(2);

/// The address already known, if one has been resolved in this process.
pub fn cached() -> Option<IpAddr> {
    *CACHE.read().unwrap_or_else(|poison| poison.into_inner())
}

/// Resolves the public address if it is not already known.
///
/// Cheap after the first call. Callers that cannot wait use [`cached`] and accept
/// the fallback; this is for the async path where one short request is
/// acceptable, such as starting a listener that will advertise the result.
pub async fn resolve() -> Option<IpAddr> {
    if let Some(address) = cached() {
        return Some(address);
    }
    let client = reqwest::Client::builder().timeout(TIMEOUT).build().ok()?;
    for url in ECHO_URLS {
        let Ok(response) = client.get(url).send().await else {
            continue;
        };
        if !response.status().is_success() {
            continue;
        }
        let Ok(text) = response.text().await else {
            continue;
        };
        if let Some(address) = parse_echo(&text) {
            *CACHE.write().unwrap_or_else(|poison| poison.into_inner()) = Some(address);
            return Some(address);
        }
    }
    None
}

/// Reads an address out of a plain-text echo.
///
/// Split out so the one part that can be wrong without a network is testable: a
/// response with a trailing newline is the normal shape, an HTML error page is
/// not an address, and a v6 address contains colons that a naive split would
/// misread.
fn parse_echo(text: &str) -> Option<IpAddr> {
    IpAddr::from_str(text.trim()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The echo's normal shape is the address plus a newline; anything else is
    /// refused rather than stored as a partly-parsed address.
    #[test]
    fn an_echo_is_read_only_when_it_is_exactly_an_address() {
        assert_eq!(
            parse_echo("203.0.113.7\n"),
            Some("203.0.113.7".parse().expect("v4"))
        );
        assert_eq!(
            parse_echo("  2001:db8::1  "),
            Some("2001:db8::1".parse().expect("v6"))
        );
        assert_eq!(parse_echo("<html>blocked</html>"), None);
        assert_eq!(parse_echo(""), None);
    }
}
