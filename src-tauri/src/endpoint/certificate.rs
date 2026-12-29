//! What the certificate on disk actually says.
//!
//! # Why this is read from the cache rather than tracked in memory
//!
//! The authority's answer is a file. `rustls-acme` writes `cached_cert_<hash>`
//! beside the account key and reads it back on every launch, so the file is the
//! one source of truth about what is being served. Keeping a second copy of the
//! expiry in a struct would mean two answers to "when does this run out" -- and
//! the one in memory would be the one that lied after a renewal.
//!
//! # Why the dates are parsed here and not by a browser
//!
//! The person who needs them is looking at a page inside the app, often because
//! HTTPS is *not* working. Sending them to a browser's padlock viewer to find out
//! that a certificate expired last week is a worse answer than showing it where
//! the button that renews it lives.

use std::path::Path;

use serde_json::{json, Value};

use super::tls;

/// The issued certificate, as the page shows it.
///
/// `None` when nothing has been issued yet, or when the file cannot be read as a
/// certificate. Both mean "there is nothing to show", and the page already has a
/// separate row explaining why a certificate may be missing.
pub fn describe(data_root: &Path, host: &str) -> Option<Value> {
    let text = read_pem(data_root, host)?;
    let (_, certificate) = x509_parser::parse_x509_certificate(&text).ok()?;

    let not_before = certificate.validity().not_before;
    let not_after = certificate.validity().not_after;
    let starts = timestamp(not_before.timestamp());
    let ends = timestamp(not_after.timestamp());

    // **Counted in days because that is the unit the answer is used in.** "In 61
    // days" tells someone whether to act now; an ISO timestamp makes them do
    // arithmetic. `renewal_due` is the same fact as a boolean, because the page
    // draws a warning from it.
    let remaining = not_after.timestamp() - chrono::Utc::now().timestamp();
    let days_remaining = (remaining / 86_400).max(0);

    Some(json!({
        "host": host,
        "issuer": certificate.issuer().to_string(),
        "subject": certificate.subject().to_string(),
        "validFrom": starts,
        "validTo": ends,
        "daysRemaining": days_remaining,
        // Renewal happens on its own at two thirds of the way through the window.
        // Surfaced as a flag rather than left to be inferred from the dates, so the
        // page can say "renewing soon" without repeating the rule in TypeScript.
        "renewalDue": days_remaining < 30,
        "expired": remaining <= 0,
    }))
}

/// The leaf certificate from the cache, decoded.
///
/// The file holds the private key first and the chain after it, which is why the
/// `CERTIFICATE` block is picked out rather than the first one parsed: a key is
/// not a certificate and `parse_x509_certificate` would reject it.
fn read_pem(data_root: &Path, host: &str) -> Option<Vec<u8>> {
    let dir = tls::cache_dir(data_root, host);
    let entries = std::fs::read_dir(&dir).ok()?;
    // The hash in the filename changes on each renewal, so the name is not known
    // in advance: the newest `cached_cert_` entry is the one being served.
    let newest = entries
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("cached_cert_")
        })
        .filter_map(|entry| {
            let modified = entry.metadata().ok()?.modified().ok()?;
            Some((modified, entry.path()))
        })
        .max_by_key(|(modified, _)| *modified)?
        .1;

    let pem = std::fs::read(newest).ok()?;
    let blocks = pem::parse_many(&pem).ok()?;
    let certificate = blocks
        .into_iter()
        .find(|block| block.tag() == "CERTIFICATE")?;
    Some(certificate.contents().to_vec())
}

/// Seconds since the epoch, as the ISO string the page prints.
fn timestamp(seconds: i64) -> String {
    chrono::DateTime::from_timestamp(seconds, 0)
        .unwrap_or_else(chrono::Utc::now)
        .to_rfc3339()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **The whole path, against a real certificate.** `rustls-acme` writes the
    /// private key first and the chain after it, so `read_pem` has to pick out the
    /// certificate block a key would otherwise sit in front of. A generated
    /// certificate proves that end to end rather than pinning a fixture nobody can
    /// regenerate.
    #[test]
    fn a_certificate_is_read_behind_its_private_key() {
        let root = std::env::temp_dir().join(format!("projectz-cert-{}", std::process::id()));
        let host = "cert.test";
        let dir = tls::cache_dir(&root, host);
        std::fs::create_dir_all(&dir).expect("cache dir");

        let key = rcgen::KeyPair::generate().expect("key");
        let mut params = rcgen::CertificateParams::new(vec![host.to_string()]).expect("params");
        params.not_after = rcgen::date_time_ymd(2099, 1, 1);
        let certificate = params.self_signed(&key).expect("sign");

        // The order the ACME client writes: key, then chain.
        let file = format!("{}\n{}", key.serialize_pem(), certificate.pem());
        std::fs::write(dir.join("cached_cert_test"), file).expect("write");

        let described = describe(&root, host).expect("the certificate must be readable");
        assert_eq!(described["host"], host);
        assert_eq!(described["expired"], false);
        assert_eq!(described["renewalDue"], false);
        assert!(
            described["daysRemaining"].as_i64().expect("a number") > 365,
            "a certificate valid to 2099 is not close to renewal"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    /// Nothing on disk is not an error, it is "not issued yet" -- the page draws a
    /// separate row for that, so this has to be silent rather than a failure.
    #[test]
    fn no_certificate_is_none_rather_than_a_failure() {
        let root = std::env::temp_dir().join(format!("projectz-cert-none-{}", std::process::id()));
        assert!(describe(&root, "nothing.test").is_none());
    }

    /// **Toggling HTTPS must not order again.** `rustls-acme` serves whatever is
    /// cached and only contacts the authority when there is nothing to serve, so the
    /// guarantee lives entirely in the file staying put. `forget_certificate` is the
    /// only thing that removes it, and it is called from "Renew now" alone.
    #[test]
    fn an_issued_certificate_survives_and_can_be_forgotten() {
        let root = std::env::temp_dir().join(format!("projectz-cert-keep-{}", std::process::id()));
        let host = "keep.test";
        let dir = tls::cache_dir(&root, host);
        std::fs::create_dir_all(&dir).expect("cache dir");

        let key = rcgen::KeyPair::generate().expect("key");
        let params = rcgen::CertificateParams::new(vec![host.to_string()]).expect("params");
        let certificate = params.self_signed(&key).expect("sign");
        let file = format!("{}\n{}", key.serialize_pem(), certificate.pem());
        std::fs::write(dir.join("cached_cert_keep"), &file).expect("write");
        // An account key lives beside it and must not be touched by a renewal: it is
        // this installation's identity at the authority.
        std::fs::write(dir.join("cached_account_keep"), "account").expect("write");

        assert!(
            describe(&root, host).is_some(),
            "the certificate is readable"
        );

        tls::forget_certificate(&root, host);

        assert!(
            describe(&root, host).is_none(),
            "a renewal must leave nothing to serve, or the client will not order"
        );
        assert!(
            dir.join("cached_account_keep").exists(),
            "the account key must survive, or renewal spends a new-account allowance"
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
