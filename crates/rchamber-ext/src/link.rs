use std::fmt;
use std::path::PathBuf;

use url::{Host, Url};

pub const INSTALL_SCHEME: &str = "rchamber://extensions/install";
pub const SESSION_SCHEME: &str = "rchamber://session";
pub const CONNECT_SCHEME: &str = "rchamber://connect";
pub const MAX_CONNECT_LINK_BYTES: usize = 4096;
pub const MAX_CONNECT_URL_BYTES: usize = 2048;
pub const MAX_CONNECT_LABEL_CHARS: usize = 80;
pub const MAX_CONNECT_TOKEN_BYTES: usize = 4096;

/// A `rchamber://connect` link. Confirmation is always required and the link
/// is never auto-connected. `token` is a secret: it is redacted from `Debug`
/// and must never be displayed or logged.
#[derive(Clone, PartialEq, Eq)]
pub struct ConnectLink {
    pub url: String,
    pub label: Option<String>,
    pub token: Option<String>,
}

impl fmt::Debug for ConnectLink {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ConnectLink")
            .field("url", &self.url)
            .field("label", &self.label)
            .field("token", &self.token.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

impl ConnectLink {
    pub fn has_token(&self) -> bool {
        self.token.is_some()
    }

    /// Scheme, host, and port of the server URL, with no path or credentials.
    pub fn origin(&self) -> String {
        Url::parse(&self.url)
            .map(|url| url.origin().ascii_serialization())
            .unwrap_or_default()
    }

    pub fn display_name(&self) -> String {
        if let Some(label) = &self.label {
            return label.clone();
        }
        Url::parse(&self.url)
            .ok()
            .and_then(|url| url.host_str().map(str::to_string))
            .unwrap_or_else(|| "Remote server".into())
    }
}

/// Safe `rchamber://connect` link format:
///
/// `rchamber://connect?url=<encoded http(s) URL>[&label=<text>][&token=<secret>]`
///
/// - `url` is required and must be `https`, or `http` only for loopback and
///   private-network hosts. Target URLs with userinfo, query strings or
///   fragments are refused so credentials cannot ride inside the URL.
/// - `label` is optional display text (at most 80 characters, no control
///   characters).
/// - `token` is optional authentication for the server. It is treated as a
///   secret and stored in the OS keychain (or the existing fallback) when the
///   user confirms saving the connection.
/// - Any other parameter (`header`, `authorization`, `password`, and so on) is
///   refused.
pub fn parse_connect_link(href: &str) -> Result<ConnectLink, String> {
    if href.is_empty() || href.len() > MAX_CONNECT_LINK_BYTES {
        return Err("The connect link is empty or too long.".into());
    }
    if href.chars().any(char::is_control) {
        return Err("The connect link contains control characters.".into());
    }
    let url = Url::parse(href).map_err(|_| "The connect link is not a valid URL.".to_string())?;
    if url.scheme() != "rchamber" || url.host_str() != Some("connect") {
        return Err("The link is not a rchamber://connect link.".into());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("The connect link must not embed credentials.".into());
    }
    if !matches!(url.path(), "" | "/") {
        return Err("The connect link has an unexpected path.".into());
    }
    let mut target: Option<String> = None;
    let mut label: Option<String> = None;
    let mut token: Option<String> = None;
    for (key, value) in url.query_pairs() {
        let slot = match key.as_ref() {
            "url" => {
                if target.is_some() {
                    return Err("The connect link repeats the url parameter.".into());
                }
                &mut target
            }
            "label" => {
                if label.is_some() {
                    return Err("The connect link repeats the label parameter.".into());
                }
                &mut label
            }
            "token" => {
                if token.is_some() {
                    return Err("The connect link repeats the token parameter.".into());
                }
                &mut token
            }
            _ => {
                return Err(
                    "The connect link contains an unsupported parameter; only url, label and token are accepted."
                        .into(),
                );
            }
        };
        *slot = Some(value.into_owned());
    }
    let Some(target) = target else {
        return Err("The connect link is missing the server url.".into());
    };
    if target.len() > MAX_CONNECT_URL_BYTES {
        return Err("The server URL in the connect link is too long.".into());
    }
    if target
        .chars()
        .any(|character| character.is_control() || character.is_whitespace())
    {
        return Err(
            "The server URL in the connect link contains whitespace or control characters.".into(),
        );
    }
    let server = Url::parse(&target).map_err(|_| "The server URL is not valid.".to_string())?;
    if !matches!(server.scheme(), "http" | "https") {
        return Err("The server URL must use http or https.".into());
    }
    if !server.username().is_empty() || server.password().is_some() {
        return Err("The server URL must not contain a username or password.".into());
    }
    if server.query().is_some() || server.fragment().is_some() {
        return Err("The server URL must not contain a query string or fragment.".into());
    }
    let Some(host) = server.host() else {
        return Err("The server URL is missing a host.".into());
    };
    if server.scheme() == "http" && !is_local_or_private(&host) {
        return Err(
            "Plain HTTP connect links are only accepted for loopback or private-network hosts; use https for public servers."
                .into(),
        );
    }
    let label = match label {
        Some(value) => {
            let trimmed = value.trim();
            if trimmed.chars().any(char::is_control) {
                return Err("The label in the connect link contains control characters.".into());
            }
            if trimmed.chars().count() > MAX_CONNECT_LABEL_CHARS {
                return Err(format!(
                    "The label in the connect link is longer than {MAX_CONNECT_LABEL_CHARS} characters."
                ));
            }
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        None => None,
    };
    let token = match token {
        Some(value) => {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                return Err("The token parameter in the connect link is empty.".into());
            }
            if trimmed.len() > MAX_CONNECT_TOKEN_BYTES {
                return Err("The token in the connect link is too long.".into());
            }
            if trimmed.chars().any(|character| character.is_control()) {
                return Err("The token in the connect link contains control characters.".into());
            }
            Some(trimmed.to_string())
        }
        None => None,
    };
    Ok(ConnectLink {
        url: server.to_string(),
        label,
        token,
    })
}

fn is_local_or_private(host: &Host<&str>) -> bool {
    match host {
        Host::Domain(domain) => {
            let lower = domain.to_ascii_lowercase();
            lower == "localhost" || lower.ends_with(".localhost")
        }
        Host::Ipv4(address) => {
            address.is_loopback() || address.is_private() || address.is_link_local()
        }
        Host::Ipv6(address) => {
            if let Some(mapped) = address.to_ipv4_mapped() {
                return mapped.is_loopback() || mapped.is_private() || mapped.is_link_local();
            }
            address.is_loopback() || address.is_unique_local() || address.is_unicast_link_local()
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallLink {
    Path(PathBuf),
    Url(String),
}

impl InstallLink {
    pub fn source(&self) -> String {
        match self {
            InstallLink::Path(path) => path.to_string_lossy().to_string(),
            InstallLink::Url(url) => url.clone(),
        }
    }
}

pub fn parse_install_link(href: &str) -> Option<InstallLink> {
    let url = Url::parse(href).ok()?;
    if url.scheme() != "rchamber" || url.host_str() != Some("extensions") {
        return None;
    }
    if url.path() != "/install" {
        return None;
    }
    let mut path = None;
    let mut remote = None;
    for (key, value) in url.query_pairs() {
        match key.as_ref() {
            "path" => path = Some(value.to_string()),
            "url" => remote = Some(value.to_string()),
            _ => {}
        }
    }
    if let Some(path) = path {
        if !path.starts_with('/') && !is_windows_absolute(&path) {
            return None;
        }
        return Some(InstallLink::Path(PathBuf::from(path)));
    }
    let remote = remote?;
    let parsed = Url::parse(&remote).ok()?;
    if parsed.scheme() != "https" {
        return None;
    }
    Some(InstallLink::Url(remote))
}

pub fn parse_session_link(href: &str) -> Option<String> {
    let url = Url::parse(href).ok()?;
    if url.scheme() != "rchamber" || url.host_str() != Some("session") {
        return None;
    }
    let id = url.path().trim_start_matches('/').to_string();
    if id.is_empty() || id.contains('/') || !id.starts_with("ses") {
        return None;
    }
    Some(id)
}

fn is_windows_absolute(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() > 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_folder_installs() {
        let link = parse_install_link(
            "rchamber://extensions/install?path=/Users/me/rustchamber-extensions/deploys",
        )
        .unwrap();
        assert_eq!(
            link,
            InstallLink::Path(PathBuf::from("/Users/me/rustchamber-extensions/deploys"))
        );
    }

    #[test]
    fn decodes_spaces() {
        let link =
            parse_install_link("rchamber://extensions/install?path=/Users/me/my%20ext").unwrap();
        assert_eq!(link.source(), "/Users/me/my ext");
    }

    #[test]
    fn refuses_relative_paths_and_http_urls() {
        assert!(parse_install_link("rchamber://extensions/install?path=relative").is_none());
        assert!(
            parse_install_link("rchamber://extensions/install?url=http://example.com/a.zip")
                .is_none()
        );
    }

    #[test]
    fn accepts_https_urls() {
        assert!(matches!(
            parse_install_link("rchamber://extensions/install?url=https%3A%2F%2Fexample.com%2Fa"),
            Some(InstallLink::Url(_))
        ));
    }

    #[test]
    fn parses_session_links() {
        assert_eq!(
            parse_session_link("rchamber://session/ses_abc123").as_deref(),
            Some("ses_abc123")
        );
        assert!(parse_session_link("rchamber://session/../../etc").is_none());
    }

    #[test]
    fn parses_connect_links_with_https_label_and_token() {
        let link = parse_connect_link(
            "rchamber://connect?url=https%3A%2F%2Fteam.example.com%3A4096&label=Team%20server&token=s3cr3t",
        )
        .unwrap();
        assert_eq!(link.url, "https://team.example.com:4096/");
        assert_eq!(link.label.as_deref(), Some("Team server"));
        assert_eq!(link.token.as_deref(), Some("s3cr3t"));
        assert!(link.has_token());
        assert_eq!(link.origin(), "https://team.example.com:4096");
        assert_eq!(link.display_name(), "Team server");
        let debug = format!("{link:?}");
        assert!(debug.contains("<redacted>"));
        assert!(!debug.contains("s3cr3t"));
    }

    #[test]
    fn connect_link_defaults_name_to_host_and_allows_http_on_private_hosts() {
        for link in [
            "rchamber://connect?url=http%3A%2F%2F127.0.0.1%3A4096",
            "rchamber://connect?url=http%3A%2F%2Flocalhost%3A4096",
            "rchamber://connect?url=http%3A%2F%2F10.1.2.3%3A4096",
            "rchamber://connect?url=http%3A%2F%2F192.168.1.20%3A4096",
            "rchamber://connect?url=http%3A%2F%2F%5B%3A%3A1%5D%3A4096",
            "rchamber://connect?url=https%3A%2F%2Fexample.com",
        ] {
            let parsed = parse_connect_link(link).unwrap_or_else(|error| panic!("{link}: {error}"));
            assert!(!parsed.has_token());
            assert!(parsed.label.is_none());
            assert!(!parsed.display_name().is_empty());
        }
        assert_eq!(
            parse_connect_link("rchamber://connect?url=http%3A%2F%2F127.0.0.1%3A4096")
                .unwrap()
                .display_name(),
            "127.0.0.1"
        );
    }

    #[test]
    fn connect_link_refuses_public_http_credentials_and_headers() {
        let bad = [
            "rchamber://connect?url=http%3A%2F%2Fexample.com",
            "rchamber://connect?url=http%3A%2F%2F8.8.8.8",
            "rchamber://connect?url=https%3A%2F%2Fuser%3Apass%40example.com",
            "rchamber://connect?url=https%3A%2F%2Fexample.com&header=Authorization",
            "rchamber://connect?url=https%3A%2F%2Fexample.com&authorization=Bearer%20x",
            "rchamber://connect?url=https%3A%2F%2Fexample.com&password=x",
            "rchamber://connect?url=https%3A%2F%2Fexample.com%3Ftoken%3Dx",
            "rchamber://connect?url=https%3A%2F%2Fexample.com%23frag",
            "rchamber://connect?label=NoUrl",
            "rchamber://connect?url=",
            "rchamber://connect?url=ftp%3A%2F%2Fexample.com",
            "rchamber://connect?url=file%3A%2F%2F%2Fetc%2Fpasswd",
            "rchamber://connect?url=https%3A%2F%2Fexample.com&token=",
            "rchamber://connect?url=https%3A%2F%2Fexample.com%20%0A&label=ok",
            "rchamber://connect?url=https%3A%2F%2Fexample.com&url=https%3A%2F%2Fother.example",
            "rchamber://connect?url=https%3A%2F%2Fexample.com&label=a&label=b",
            "rchamber://connect?url=https%3A%2F%2Fexample.com&token=a&token=b",
            "rchamber://connect/extra?url=https%3A%2F%2Fexample.com",
            "rchamber://user%3Apass%40connect?url=https%3A%2F%2Fexample.com",
            "https://example.com/connect?url=https%3A%2F%2Fexample.com",
            "rchamber://session/ses_abc",
            "",
            "not a link",
        ];
        for link in bad {
            assert!(parse_connect_link(link).is_err(), "should refuse {link}");
        }
        let control = format!(
            "rchamber://connect?url=https%3A%2F%2Fexample.com&label={}",
            "a".repeat(MAX_CONNECT_LABEL_CHARS + 1)
        );
        assert!(parse_connect_link(&control).is_err());
        let huge = format!(
            "rchamber://connect?url=https%3A%2F%2Fexample.com&token={}",
            "a".repeat(MAX_CONNECT_LINK_BYTES)
        );
        assert!(parse_connect_link(&huge).is_err());
        let control_char =
            "rchamber://connect?url=https%3A%2F%2Fexample.com&label=bad\u{0007}label";
        assert!(parse_connect_link(control_char).is_err());
    }

    #[test]
    fn connect_link_rejects_control_and_malformed_variants_without_panicking() {
        let corpus = [
            "rchamber://connect",
            "rchamber://connect?",
            "rchamber://connect??url=x",
            "rchamber://connect?url=%",
            "rchamber://connect?url=https%3A%2F%2F",
            "rchamber://connect?url=https%3A%2F%2F%5Bbad",
            "rchamber://connect?url=https%3A%2F%2Fexample.com:99999",
            "RCHAMBER://CONNECT?url=https%3A%2F%2Fexample.com",
            "rchamber://connect?URL=https%3A%2F%2Fexample.com",
            "rchamber://connect?url=https%3A%2F%2Fexample.com/path/ok",
            "rchamber://connect?url=https%3a%2f%2fexample.com%2f&label=%20%20",
        ];
        for link in corpus {
            let _ = parse_connect_link(link);
        }
        let lowercase =
            parse_connect_link("rchamber://connect?url=https%3a%2f%2fexample.com%2f&label=%20%20")
                .unwrap();
        assert_eq!(lowercase.url, "https://example.com/");
        assert!(lowercase.label.is_none());
        assert!(
            parse_connect_link("rchamber://connect?url=https%3A%2F%2Fexample.com:99999").is_err()
        );
    }
}
