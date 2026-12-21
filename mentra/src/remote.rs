//! Shared value and validation rules for remote tools. Neither protocol
//! owns the other client's configuration or transport.

pub mod secret;
#[cfg(test)]
pub(crate) mod testing;

use url::Url;

pub(crate) fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(host)) => host.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(address)) => address.is_loopback(),
        Some(url::Host::Ipv6(address)) => address.is_loopback(),
        None => false,
    }
}

pub(crate) enum NameError {
    Empty,
    ContainsDoubleUnderscore,
    EndsWithUnderscore,
}

/// A remote name must survive the double-underscore tool namespace encoding.
pub(crate) fn validate_name(name: &str) -> Result<(), NameError> {
    if name.is_empty() {
        return Err(NameError::Empty);
    }
    if name.contains("__") {
        return Err(NameError::ContainsDoubleUnderscore);
    }
    if name.ends_with('_') {
        return Err(NameError::EndsWithUnderscore);
    }
    Ok(())
}
