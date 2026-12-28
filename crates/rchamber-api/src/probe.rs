use std::time::{Duration, Instant};

use serde_json::Value;

use crate::client::ClientConfig;

/// Major OpenCode version this app targets.
pub const TARGET_MAJOR: u64 = 2;
/// Minor OpenCode version this app targets. A server on the same major but a
/// different minor is usable, with an update recommendation.
pub const TARGET_MINOR: u64 = 0;

/// Result of checking a server address (or a launched SSH server).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProbeStatus {
    /// The server answered as an OpenCode 2.x server.
    Ok { latency_ms: u64 },
    /// The server answered with 401/403. A password or token may be required.
    Auth,
    /// Reachable OpenCode 2.x server on a different minor than the app targets.
    UpdateRecommended { version: String },
    /// Reachable OpenCode server that is not on the 2.x major version.
    Incompatible { version: String },
    /// Something answered, but it is not an OpenCode server.
    WrongService,
    /// The address could not be reached before the timeout.
    Unreachable { reason: String },
}

impl ProbeStatus {
    /// Classifies a server-reported version string.
    pub fn for_version(version: &str, latency_ms: u64) -> Self {
        let trimmed = version.trim();
        let Some((major, minor)) = version_major_minor(trimmed) else {
            return Self::WrongService;
        };
        if major != TARGET_MAJOR {
            return Self::Incompatible {
                version: trimmed.to_string(),
            };
        }
        if minor.unwrap_or(0) != TARGET_MINOR {
            return Self::UpdateRecommended {
                version: trimmed.to_string(),
            };
        }
        Self::Ok { latency_ms }
    }

    /// Whether a connection attempt can proceed with this status.
    pub fn is_connectable(&self) -> bool {
        matches!(self, Self::Ok { .. } | Self::UpdateRecommended { .. })
    }

    /// Whether connecting is allowed, taking a typed password into account.
    pub fn connect_allowed(&self, has_password: bool) -> bool {
        self.is_connectable() || (matches!(self, Self::Auth) && has_password)
    }

    pub fn version(&self) -> Option<&str> {
        match self {
            Self::UpdateRecommended { version } | Self::Incompatible { version } => Some(version),
            _ => None,
        }
    }

    /// Short plain-text description used in recovery details and connection
    /// failure messages. Never contains credentials.
    pub fn summary(&self) -> String {
        match self {
            Self::Ok { latency_ms } => format!("Connected in {latency_ms} ms."),
            Self::Auth => "The server asks for a password or token.".into(),
            Self::UpdateRecommended { version } => {
                format!("Reachable OpenCode {version}; RustChamber targets OpenCode 2.x.")
            }
            Self::Incompatible { version } => {
                format!("The server reports OpenCode {version}; RustChamber needs OpenCode 2.x.")
            }
            Self::WrongService => {
                "Something answered at that address, but it isn't an OpenCode server.".into()
            }
            Self::Unreachable { reason } => format!("Couldn't reach that address: {reason}"),
        }
    }
}

fn version_major_minor(text: &str) -> Option<(u64, Option<u64>)> {
    let mut parts = text
        .split(|character: char| !character.is_ascii_digit())
        .filter(|part| !part.is_empty());
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().and_then(|part| part.parse().ok());
    Some((major, minor))
}

/// Probes a server URL using the same `/api/info` → `/global/health` fallback
/// as [`crate::Client::info`], with a short timeout and optional Basic auth.
///
/// This never calls any endpoint other than the two the client already uses.
pub async fn probe(base_url: &str, password: Option<&str>, timeout: Duration) -> ProbeStatus {
    let config = match ClientConfig::new(base_url) {
        Ok(config) => config,
        Err(error) => {
            return ProbeStatus::Unreachable {
                reason: error.to_string(),
            };
        }
    };
    let password = password.filter(|value| !value.trim().is_empty());
    let client = match reqwest::Client::builder()
        .connect_timeout(timeout.min(Duration::from_secs(6)))
        .timeout(timeout)
        .user_agent(concat!("rchamber/", env!("CARGO_PKG_VERSION")))
        .build()
    {
        Ok(client) => client,
        Err(error) => {
            return ProbeStatus::Unreachable {
                reason: format!("could not build the HTTP client: {error}"),
            };
        }
    };
    let base = config.base_url.as_str().trim_end_matches('/').to_string();
    let started = Instant::now();
    for path in ["api/info", "global/health"] {
        let mut request = client.get(format!("{base}/{path}"));
        if let Some(password) = password {
            request = request.basic_auth(&config.username, Some(password));
        }
        let response = match request.send().await {
            Ok(response) => response,
            Err(error) => {
                return ProbeStatus::Unreachable {
                    reason: describe_request_error(&error, timeout),
                };
            }
        };
        let status = response.status();
        if status.as_u16() == 401 || status.as_u16() == 403 {
            return ProbeStatus::Auth;
        }
        if status.is_success() {
            let body = response.text().await.unwrap_or_default();
            if let Some(version) = version_from_body(&body) {
                let latency_ms = started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
                return ProbeStatus::for_version(&version, latency_ms);
            }
        }
    }
    ProbeStatus::WrongService
}

fn version_from_body(body: &str) -> Option<String> {
    let value: Value = serde_json::from_str(body).ok()?;
    let version = value.get("version")?.as_str()?.trim();
    if version.is_empty() {
        return None;
    }
    Some(version.to_string())
}

fn describe_request_error(error: &reqwest::Error, timeout: Duration) -> String {
    if error.is_timeout() {
        format!("timed out after {} ms", timeout.as_millis())
    } else if error.is_connect() {
        "connection refused or host unreachable".into()
    } else if error.is_decode() {
        "the server sent an unreadable response".into()
    } else {
        let text = error.to_string();
        let mut short: String = text.chars().take(160).collect();
        if short.len() < text.len() {
            short.push('…');
        }
        short
    }
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;
    use std::sync::Arc;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    #[derive(Clone)]
    struct Reply {
        status: u16,
        body: &'static str,
        require_auth: bool,
        delay: Duration,
    }

    impl Reply {
        fn json(body: &'static str) -> Self {
            Self {
                status: 200,
                body,
                require_auth: false,
                delay: Duration::ZERO,
            }
        }

        fn status(status: u16, body: &'static str) -> Self {
            Self {
                status,
                body,
                require_auth: false,
                delay: Duration::ZERO,
            }
        }
    }

    async fn mock(responder: impl Fn(&str) -> Reply + Send + Sync + 'static) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let responder = Arc::new(responder);
        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let responder = Arc::clone(&responder);
                tokio::spawn(async move {
                    let mut buffer = [0u8; 4096];
                    let count = stream.read(&mut buffer).await.unwrap_or(0);
                    let request = String::from_utf8_lossy(&buffer[..count]).to_string();
                    let path = request
                        .lines()
                        .next()
                        .and_then(|line| line.split_whitespace().nth(1))
                        .unwrap_or("/");
                    let authorized = request
                        .to_ascii_lowercase()
                        .contains("authorization: basic ");
                    let reply = responder(path);
                    if !reply.delay.is_zero() {
                        tokio::time::sleep(reply.delay).await;
                    }
                    if reply.require_auth && !authorized {
                        let response = "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                        let _ = stream.write_all(response.as_bytes()).await;
                        return;
                    }
                    let response = format!(
                        "HTTP/1.1 {} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        reply.status,
                        reply.body.len(),
                        reply.body
                    );
                    let _ = stream.write_all(response.as_bytes()).await;
                });
            }
        });
        addr
    }

    fn url(addr: SocketAddr) -> String {
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn classifies_each_probe_state_against_a_local_mock_server() {
        let timeout = Duration::from_secs(2);

        let ok = mock(|_| Reply::json(r#"{"version":"2.0.1"}"#)).await;
        let status = probe(&url(ok), None, timeout).await;
        assert!(matches!(status, ProbeStatus::Ok { .. }), "{status:?}");

        let fallback = mock(|path| {
            if path == "/api/info" {
                Reply::status(404, r#"{"error":"not found"}"#)
            } else {
                Reply::json(r#"{"healthy":true,"version":"2.0.4"}"#)
            }
        })
        .await;
        assert!(matches!(
            probe(&url(fallback), None, timeout).await,
            ProbeStatus::Ok { .. }
        ));

        let unauthorized = mock(|_| Reply::status(401, "")).await;
        assert_eq!(
            probe(&url(unauthorized), None, timeout).await,
            ProbeStatus::Auth
        );

        let forbidden = mock(|_| Reply::status(403, "")).await;
        assert_eq!(
            probe(&url(forbidden), None, timeout).await,
            ProbeStatus::Auth
        );

        let wrong_service = mock(|_| Reply::json(r#"<!doctype html><html>hi</html>"#)).await;
        assert_eq!(
            probe(&url(wrong_service), None, timeout).await,
            ProbeStatus::WrongService
        );

        let no_version = mock(|_| Reply::json(r#"{"healthy":true}"#)).await;
        assert_eq!(
            probe(&url(no_version), None, timeout).await,
            ProbeStatus::WrongService
        );

        let old = mock(|_| Reply::json(r#"{"version":"1.18.31"}"#)).await;
        assert_eq!(
            probe(&url(old), None, timeout).await,
            ProbeStatus::Incompatible {
                version: "1.18.31".into()
            }
        );

        let different_minor = mock(|_| Reply::json(r#"{"version":"2.3.1"}"#)).await;
        assert_eq!(
            probe(&url(different_minor), None, timeout).await,
            ProbeStatus::UpdateRecommended {
                version: "2.3.1".into()
            }
        );

        // A port that was just released is refused.
        let closed = {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            listener.local_addr().unwrap()
        };
        let refused = probe(&url(closed), None, timeout).await;
        assert!(
            matches!(refused, ProbeStatus::Unreachable { .. }),
            "{refused:?}"
        );

        let slow = mock(|_| Reply {
            status: 200,
            body: r#"{"version":"2.0.1"}"#,
            require_auth: false,
            delay: Duration::from_secs(2),
        })
        .await;
        let timed_out = probe(&url(slow), None, Duration::from_millis(120)).await;
        match timed_out {
            ProbeStatus::Unreachable { reason } => {
                assert!(reason.contains("timed out"), "{reason}")
            }
            other => panic!("expected timeout, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn sends_basic_auth_when_a_password_is_given() {
        let secured = mock(|_| Reply {
            status: 200,
            body: r#"{"version":"2.0.1"}"#,
            require_auth: true,
            delay: Duration::ZERO,
        })
        .await;
        assert_eq!(
            probe(&url(secured), None, Duration::from_secs(2)).await,
            ProbeStatus::Auth
        );
        assert!(matches!(
            probe(&url(secured), Some("secret"), Duration::from_secs(2)).await,
            ProbeStatus::Ok { .. }
        ));
    }

    #[test]
    fn version_classification_and_connect_rules_are_stable() {
        assert_eq!(
            ProbeStatus::for_version("2.0.0", 12),
            ProbeStatus::Ok { latency_ms: 12 }
        );
        assert_eq!(
            ProbeStatus::for_version("v2.4.0", 5),
            ProbeStatus::UpdateRecommended {
                version: "v2.4.0".into()
            }
        );
        assert_eq!(
            ProbeStatus::for_version("1.9.0", 5),
            ProbeStatus::Incompatible {
                version: "1.9.0".into()
            }
        );
        assert_eq!(
            ProbeStatus::for_version("unknown", 5),
            ProbeStatus::WrongService
        );
        assert!(ProbeStatus::Ok { latency_ms: 1 }.connect_allowed(false));
        assert!(
            ProbeStatus::UpdateRecommended {
                version: "2.1.0".into()
            }
            .connect_allowed(false)
        );
        assert!(!ProbeStatus::Auth.connect_allowed(false));
        assert!(ProbeStatus::Auth.connect_allowed(true));
        assert!(!ProbeStatus::WrongService.connect_allowed(true));
        assert!(
            !ProbeStatus::Unreachable {
                reason: "closed".into()
            }
            .connect_allowed(true)
        );
    }
}
