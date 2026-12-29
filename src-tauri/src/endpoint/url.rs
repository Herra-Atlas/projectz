//! The addresses the endpoint is reached by.
//!
//! # Why this is derived from the bind, not typed in
//!
//! Which door a person can actually open is decided by where the listener binds:
//! loopback is this computer, LAN is the machine's own address, and public is the
//! name a router forwards to. Deriving the address means the page cannot advertise
//! a door that is not open.
//!
//! # Why `443` is never spelled
//!
//! A browser omits the default port, and a forwarded one would be wrong anyway, so
//! a socket on 443 advertises just the name. Every other case keeps the port,
//! because that number is the only thing that says where to knock.

use std::net::IpAddr;

use super::public_ip;
use super::settings::{BindScope, EndpointSettings};

/// The port the plain listener uses.
///
/// The same number the website would use, because it is the same door: a client
/// configured against `http://192.168.1.117:43129/v1` keeps working whether the
/// public name is served with or without a certificate.
pub const PORT: u16 = 43_129;

/// The port the TLS listener uses.
///
/// **443 and nothing else.** TLS-ALPN-01 answers its challenge inside the
/// handshake, and the authority always dials 443, so a listener on any other port
/// can never be validated.
pub const TLS_PORT: u16 = 443;

/// The address another device on this network would reach.
///
/// A UDP socket `connect`s to a public address without sending anything: the
/// routing table answers which local address would be used, and that is the one a
/// phone should type. It needs no network access to answer.
pub fn lan_address() -> Option<IpAddr> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("203.0.113.1:80").ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(address) if !address.is_loopback() => Some(IpAddr::V4(address)),
        other => Some(other),
    }
}

/// The address the page shows, and the one its row copies.
///
/// `tls` is passed rather than inferred from `auto_tls`: a switch that is on and a
/// socket that really speaks TLS are not the same thing. A refused certificate
/// drops the flag while the setting stays checked, and the address has to describe
/// the socket.
pub fn url_for(settings: &EndpointSettings, port: u16, tls: bool) -> String {
    url_for_with(settings, port, tls, public_ip::cached(), lan_address())
}

/// The same rule with both addresses handed in.
///
/// Split out so the choice between "the address the internet sees" and "the
/// address this network sees" can be pinned by a test without reading a process
/// global or touching the routing table.
pub fn url_for_with(
    settings: &EndpointSettings,
    port: u16,
    tls: bool,
    public_address: Option<IpAddr>,
    lan: Option<IpAddr>,
) -> String {
    let scheme = if tls { "https" } else { "http" };
    let bare = port == TLS_PORT;
    // **A public door is named or addressed, never both.** A configured name is
    // the identity even when TLS is off: the site is then plain HTTP on this port,
    // and saying so is more useful than hiding the name. Without a name, the
    // address the internet sees is the public IP; the interface address is only a
    // fallback for when no lookup has answered yet.
    if settings.bind == BindScope::Public {
        let host = if !settings.public_host.is_empty() {
            Some(settings.public_host.clone())
        } else {
            public_address.or(lan).map(|address| address.to_string())
        };
        if let Some(host) = host {
            return if bare {
                format!("{scheme}://{host}")
            } else {
                format!("{scheme}://{host}:{port}")
            };
        }
    }
    let host = match settings.bind {
        BindScope::Loopback => "127.0.0.1".to_string(),
        // A LAN listener is reached by the machine's own address; a public one
        // that has not resolved an address falls here rather than inventing one.
        BindScope::Lan | BindScope::Public => lan
            .map(|address| address.to_string())
            .unwrap_or_else(|| "127.0.0.1".to_string()),
    };
    format!("{scheme}://{host}:{port}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(bind: BindScope, host: &str) -> EndpointSettings {
        EndpointSettings {
            bind,
            public_host: host.to_string(),
            ..EndpointSettings::default()
        }
    }

    /// A loopback listener is spelled with an address a browser will accept, and
    /// the scheme follows whether the socket really speaks TLS.
    #[test]
    fn the_url_matches_the_way_the_listener_is_reached() {
        let loopback = EndpointSettings::default();
        assert_eq!(url_for(&loopback, PORT, false), "http://127.0.0.1:43129");
        assert_eq!(url_for(&loopback, PORT, true), "https://127.0.0.1:43129");
    }

    /// A public name drops the port on 443 and keeps it on the plain socket.
    #[test]
    fn a_public_name_drops_the_port_and_a_lan_bind_keeps_it() {
        let named = settings(BindScope::Public, "pixo.example.org");
        assert_eq!(url_for(&named, TLS_PORT, true), "https://pixo.example.org");
        assert_eq!(
            url_for(&named, PORT, false),
            "http://pixo.example.org:43129"
        );

        let lan = settings(BindScope::Lan, "pixo.example.org");
        let url = url_for(&lan, PORT, false);
        assert!(url.starts_with("http://"), "a LAN bind is plain HTTP: {url}");
        assert!(
            !url.contains("pixo.example.org"),
            "a LAN bind shows an address, not a name: {url}"
        );
    }

    /// **A public listener with no name advertises the address the internet sees.**
    /// A router's interface address is not reachable from outside, so the internet
    /// address wins; the LAN address is only the fallback.
    #[test]
    fn a_public_bind_without_a_name_advertises_the_address_the_internet_sees() {
        let bare = settings(BindScope::Public, "");
        let lan: IpAddr = "192.168.1.117".parse().expect("lan");
        let public: IpAddr = "203.0.113.9".parse().expect("public");
        assert_eq!(
            url_for_with(&bare, PORT, false, Some(public), Some(lan)),
            "http://203.0.113.9:43129"
        );
        assert_eq!(
            url_for_with(&bare, PORT, false, None, Some(lan)),
            "http://192.168.1.117:43129",
            "the interface address is the fallback, not the first choice"
        );
    }
}
