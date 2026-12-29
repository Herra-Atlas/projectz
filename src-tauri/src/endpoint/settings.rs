//! The custom endpoint, as one stored record.
//!
//! # What a custom endpoint is
//!
//! A name this installation answers to: `pixo.example.org` instead of an IP and a
//! port. It has a certificate and a contact address, and it is what both the API
//! and -- later -- the website are reached by. The name is set once here rather
//! than in each feature, because an installation has one address; two pages each
//! keeping their own copy is what makes them disagree about whether the site is
//! public.
//!
//! # Why a record and not a table
//!
//! A field added tomorrow must not cost a schema version. Everything here is read
//! when a page draws and written whole when a page saves, which is exactly the
//! shape a settings key already has.

use serde::{Deserialize, Serialize};

use crate::database::Database;

/// This feature's own settings key.
pub const KEY: &str = "app.endpoint";

/// Where the listener binds.
///
/// The same three names the website uses, and for the same reason: a listener has
/// no way to tell a home router from a carrier, so what `Public` really adds is a
/// promise the page can enforce -- a name reachable from the internet is a name
/// anybody can reach.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum BindScope {
    /// This computer only. The safe default.
    #[default]
    Loopback,
    /// Every interface. Needed for a phone on the same network.
    Lan,
    /// Every interface, on purpose, for a name that resolves from outside.
    Public,
}

impl BindScope {
    pub fn address(self) -> &'static str {
        match self {
            Self::Loopback => "127.0.0.1",
            Self::Lan | Self::Public => "0.0.0.0",
        }
    }
}

impl std::fmt::Display for BindScope {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Loopback => "loopback",
            Self::Lan => "lan",
            Self::Public => "public",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EndpointSettings {
    /// The name this installation answers to. Empty means no custom address.
    ///
    /// Stored as a bare hostname: a pasted URL is reduced to its host on save, so
    /// nothing downstream has to strip a scheme before comparing it to a `Host`
    /// header or asking for a certificate.
    pub public_host: String,
    /// Whether the public name is served over HTTPS.
    ///
    /// On only when someone asked for a certificate. The ACME challenge is
    /// answered on 443 inside the TLS handshake, which is why this is a switch
    /// rather than something inferred from the hostname.
    pub auto_tls: bool,
    /// The contact address Let's Encrypt records for the account.
    ///
    /// Optional, but the only address the authority can use to warn about a
    /// certificate that is about to lapse or a name that stopped resolving.
    pub auto_tls_email: String,
    /// Where the public listener binds.
    pub bind: BindScope,
}

impl Default for EndpointSettings {
    fn default() -> Self {
        Self {
            public_host: String::new(),
            auto_tls: false,
            auto_tls_email: String::new(),
            bind: BindScope::Loopback,
        }
    }
}

impl EndpointSettings {
    pub fn load(database: &Database) -> Self {
        database
            .setting::<Self>(KEY)
            .unwrap_or_default()
            .normalized()
    }

    pub fn save(&self, database: &Database) -> Result<(), String> {
        let value = serde_json::to_value(self)
            .map_err(|error| format!("Could not store the endpoint settings: {error}"))?;
        database.set_setting(KEY, &value)
    }

    /// Trims the name to the one shape the rest of the app compares against.
    ///
    /// Called on load as well as on save: a record written by an older build, or
    /// hand-edited, must still let the app start.
    pub fn normalized(self) -> Self {
        let mut settings = self;
        settings.public_host = reduce_to_host(&settings.public_host);
        settings.auto_tls_email = settings.auto_tls_email.trim().to_string();
        // A certificate is for a name, so a switch with nothing to issue for is
        // off rather than a listener that would answer every handshake with
        // nothing.
        if settings.public_host.is_empty() {
            settings.auto_tls = false;
        }
        settings
    }

    /// Refuses what cannot be served, by name.
    ///
    /// Called on save only: a stored record that cannot be parsed must still let
    /// the app start.
    pub fn validate(&self) -> Result<(), String> {
        if self.auto_tls && self.public_host.is_empty() {
            return Err(
                "A certificate needs a name to be issued for. Set the custom domain first."
                    .to_string(),
            );
        }
        if self.auto_tls && self.public_host.parse::<std::net::IpAddr>().is_ok() {
            return Err(
                "Let's Encrypt does not issue certificates for an IP address. Use a hostname."
                    .to_string(),
            );
        }
        Ok(())
    }
}

/// A pasted URL, or a host with a trailing path, reduced to its host.
///
/// A person pastes `https://pixo.example.org/anything` as often as they type the
/// name; the scheme, the port and any path are not part of what a `Host` header
/// carries or what a certificate is issued for, so they are removed here rather
/// than in each comparison.
pub fn reduce_to_host(text: &str) -> String {
    text.trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .split('/')
        .next()
        .unwrap_or_default()
        // A name is not a name:port. The certificate is issued for the bare name.
        .split(':')
        .next()
        .unwrap_or_default()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pasted URL becomes the bare name every comparison downstream expects.
    #[test]
    fn a_pasted_url_is_reduced_to_its_host() {
        assert_eq!(reduce_to_host("  https://pixo.example.org/chat  "), "pixo.example.org");
        assert_eq!(reduce_to_host("pixo.example.org:8443"), "pixo.example.org");
        assert_eq!(reduce_to_host("http://pixo.example.org"), "pixo.example.org");
    }

    /// **A certificate without a name is not a setting.** Issuing one is refused,
    /// and a stored record that had the pair is read back with the switch off, so
    /// a listener cannot sit on 443 answering handshakes with nothing.
    #[test]
    fn a_certificate_switch_needs_a_name() {
        let refused = EndpointSettings {
            auto_tls: true,
            ..EndpointSettings::default()
        };
        assert!(refused.validate().is_err());
        assert!(!refused.normalized().auto_tls, "no name, no certificate");
    }

    /// An IP is refused by name, because the authority will refuse it anyway and
    /// the page should say why before an order is attempted.
    #[test]
    fn an_ip_address_cannot_have_a_certificate() {
        let settings = EndpointSettings {
            public_host: "203.0.113.9".into(),
            auto_tls: true,
            ..EndpointSettings::default()
        };
        let error = settings.validate().expect_err("refused");
        assert!(error.contains("IP"), "{error}");
    }

    /// A partial record written before a field existed still loads.
    #[test]
    fn a_partial_record_loads() {
        let settings: EndpointSettings =
            serde_json::from_value(serde_json::json!({ "publicHost": "a.example" }))
                .expect("partial");
        assert_eq!(settings.bind, BindScope::Loopback);
        assert!(!settings.auto_tls);
        assert_eq!(settings.public_host, "a.example");
    }
}
