//! Canonical origin parsing shared by manifest validation, capability
//! matching, the Lua runtime and the backend HTTP gate.
//!
//! All callers must use these functions instead of ad-hoc string splitting so
//! that WHATWG URL parsing rules (backslashes, userinfo, default ports, case,
//! IDN) cannot make the gate disagree with the HTTP client.

use url::Url;

/// Prefix for network capability strings (`network:https://host[:port]`).
pub const NETWORK_PREFIX: &str = "network:";

fn has_forbidden_characters(raw: &str) -> bool {
    raw.chars()
        .any(|character| character.is_control() || character == '\\' || character.is_whitespace())
}

fn parse_clean(raw: &str) -> Option<Url> {
    if raw.is_empty() || has_forbidden_characters(raw) {
        return None;
    }
    // Require an explicit `http(s)://host` authority. The WHATWG parser
    // otherwise treats `https:///host` as having host `host`.
    let (scheme, rest) = raw.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    if authority_end == 0 {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    if !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    url.host_str()?;
    Some(url)
}

/// Canonical `scheme://host[:port]` origin for an absolute `http(s)` URL.
///
/// Rejects credentials (`user:pass@`), backslashes, whitespace/control
/// characters, non-http(s) schemes and URLs without a host. Host case and IDN
/// form are normalized and default ports are omitted by the WHATWG parser.
pub fn canonical_origin(raw: &str) -> Option<String> {
    let url = parse_clean(raw)?;
    Some(url.origin().ascii_serialization())
}

/// Canonical origin for an https origin string (no path, query or fragment).
/// Used for manifest `network:<origin>` capabilities.
pub fn canonical_network_origin(raw: &str) -> Option<String> {
    let url = parse_clean(raw)?;
    if url.scheme() != "https" {
        return None;
    }
    if !matches!(url.path(), "" | "/") || url.query().is_some() || url.fragment().is_some() {
        return None;
    }
    Some(url.origin().ascii_serialization())
}

/// Canonical `network:<origin>` capability, or `None` when malformed.
pub fn canonical_network_capability(capability: &str) -> Option<String> {
    let origin = capability.strip_prefix(NETWORK_PREFIX)?;
    canonical_network_origin(origin).map(|origin| format!("{NETWORK_PREFIX}{origin}"))
}

/// Normalize a `network:` capability when possible; leave other capabilities
/// (and malformed network strings) untouched so later checks reject them.
pub fn canonical_capability(capability: &str) -> String {
    if capability.starts_with(NETWORK_PREFIX) {
        canonical_network_capability(capability).unwrap_or_else(|| capability.to_string())
    } else {
        capability.to_string()
    }
}

/// True when `capability` is in the `network` namespace.
pub fn is_network_capability(capability: &str) -> bool {
    capability == "network" || capability.starts_with(NETWORK_PREFIX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_origin_normalizes_scheme_host_port_and_idn() {
        assert_eq!(
            canonical_origin("HTTPS://API.Example.COM:443/v1?x=1#f").as_deref(),
            Some("https://api.example.com")
        );
        assert_eq!(
            canonical_origin("https://api.example.com:8443/v1").as_deref(),
            Some("https://api.example.com:8443")
        );
        assert_eq!(
            canonical_origin("http://127.0.0.1:4100/path").as_deref(),
            Some("http://127.0.0.1:4100")
        );
        assert_eq!(
            canonical_origin("http://LOCALHOST:80/").as_deref(),
            Some("http://localhost")
        );
        assert_eq!(
            canonical_origin("https://bücher.example/path").as_deref(),
            Some("https://xn--bcher-kva.example")
        );
    }

    #[test]
    fn canonical_origin_rejects_backslash_userinfo_control_and_bad_schemes() {
        for raw in [
            "https://evil.com\\@api.example.com/",
            "https://api.example.com\\evil.com/",
            "https://user:pass@api.example.com/",
            "https://user@api.example.com/",
            "https://api.example.com:443@evil.com/",
            "https://api.example.com\n/",
            " https://api.example.com/",
            "ftp://api.example.com/",
            "javascript:alert(1)",
            "data:text/plain,hi",
            "https:///missing-host",
            "",
        ] {
            assert_eq!(canonical_origin(raw), None, "should reject {raw:?}");
        }
    }

    #[test]
    fn network_origins_require_https_and_no_path_query_or_fragment() {
        assert_eq!(
            canonical_network_origin("https://api.example.com").as_deref(),
            Some("https://api.example.com")
        );
        assert_eq!(
            canonical_network_origin("HTTPS://API.EXAMPLE.COM:443/").as_deref(),
            Some("https://api.example.com")
        );
        assert_eq!(
            canonical_network_origin("https://api.example.com:8443").as_deref(),
            Some("https://api.example.com:8443")
        );
        for raw in [
            "http://api.example.com",
            "https://api.example.com/v1",
            "https://api.example.com?x=1",
            "https://api.example.com#frag",
            "https://user@api.example.com",
            "https://api.example.com/../x",
            "https://evil.com\\@api.example.com",
        ] {
            assert_eq!(canonical_network_origin(raw), None, "should reject {raw:?}");
        }
    }

    #[test]
    fn network_capabilities_roundtrip_through_canonical_form() {
        assert_eq!(
            canonical_network_capability("network:HTTPS://API.Example.COM:443/").as_deref(),
            Some("network:https://api.example.com")
        );
        assert_eq!(
            canonical_network_capability("network:https://api.example.com:8443").as_deref(),
            Some("network:https://api.example.com:8443")
        );
        assert_eq!(canonical_network_capability("network"), None);
        assert_eq!(
            canonical_network_capability("network:https://evil.com\\@api.example.com"),
            None
        );
        assert_eq!(canonical_capability("storage"), "storage");
        assert_eq!(
            canonical_capability("network:HTTPS://API.Example.COM/"),
            "network:https://api.example.com"
        );
        assert!(is_network_capability("network"));
        assert!(is_network_capability("network:https://api.example.com"));
        assert!(!is_network_capability("networker"));
    }
}
