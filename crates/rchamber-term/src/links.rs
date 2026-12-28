//! Detection of local development-server URLs in terminal output.
//!
//! Terminal programs print URLs wrapped in ANSI color, cursor and title
//! sequences, sometimes split across PTY read chunks. The parser here strips
//! escapes first, tolerates chunk boundaries, and only accepts `http`/`https`
//! URLs that point at the local loopback names (`localhost`, `127.0.0.1`)
//! with an explicit port.

/// Maximum number of distinct URLs remembered per terminal tab.
pub const MAX_DETECTED_URLS: usize = 8;
const MAX_PENDING_ESCAPE: usize = 4096;

/// Strips ANSI escape sequences from `input`.
///
/// Returns the visible text and any incomplete trailing escape sequence so the
/// next PTY chunk can complete it. An unterminated OSC/DCS string that grows
/// past a small bound is dropped instead of being buffered forever.
pub fn strip_ansi(input: &str) -> (String, String) {
    let bytes = input.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] != 0x1b {
            out.push(bytes[index]);
            index += 1;
            continue;
        }
        // Escape sequence starts here.
        let Some(&next) = bytes.get(index + 1) else {
            return finish(out, &bytes[index..]);
        };
        match next {
            b'[' => {
                // CSI: parameter/intermediate bytes then a final byte 0x40..=0x7e.
                let mut cursor = index + 2;
                while cursor < bytes.len() && !(0x40..=0x7e).contains(&bytes[cursor]) {
                    cursor += 1;
                }
                if cursor >= bytes.len() {
                    let rest = &bytes[index..];
                    if rest.len() > MAX_PENDING_ESCAPE {
                        index = bytes.len();
                        continue;
                    }
                    return finish(out, rest);
                }
                index = cursor + 1;
            }
            b']' | b'P' | b'_' | b'^' | b'X' => {
                // OSC / DCS / APC / PM / SOS: terminated by BEL or ST (ESC \).
                let mut cursor = index + 2;
                let mut terminated = false;
                while cursor < bytes.len() {
                    if bytes[cursor] == 0x07 {
                        index = cursor + 1;
                        terminated = true;
                        break;
                    }
                    if bytes[cursor] == 0x1b {
                        if cursor + 1 >= bytes.len() {
                            return finish(out, &bytes[index..]);
                        }
                        if bytes[cursor + 1] == b'\\' {
                            index = cursor + 2;
                            terminated = true;
                            break;
                        }
                    }
                    cursor += 1;
                }
                if !terminated {
                    let rest = &bytes[index..];
                    if next != b']' || rest.len() > MAX_PENDING_ESCAPE {
                        index = bytes.len();
                        continue;
                    }
                    return finish(out, rest);
                }
            }
            0x20..=0x2f => {
                // nF escape with intermediates, terminated by 0x30..=0x7e.
                let mut cursor = index + 2;
                while cursor < bytes.len() && (0x20..=0x2f).contains(&bytes[cursor]) {
                    cursor += 1;
                }
                if cursor >= bytes.len() {
                    return finish(out, &bytes[index..]);
                }
                index = cursor + 1;
            }
            _ => {
                // Two-byte escape (e.g. ESC =, ESC >, ESC M).
                index += 2;
            }
        }
    }
    (String::from_utf8_lossy(&out).into_owned(), String::new())
}

fn finish(out: Vec<u8>, pending: &[u8]) -> (String, String) {
    (
        String::from_utf8_lossy(&out).into_owned(),
        String::from_utf8_lossy(pending).into_owned(),
    )
}

/// Extracts local dev-server URLs from plain text, preserving order and
/// ignoring duplicates within the input.
pub fn extract_urls(text: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for url in scan_urls(text) {
        remember_url(&mut found, &url);
    }
    found
}

/// Adds a URL to a bounded, deduplicated list. A repeated URL moves to the
/// end so the most recently printed one is always last.
pub fn remember_url(urls: &mut Vec<String>, url: &str) {
    let url = url.trim();
    if url.is_empty() {
        return;
    }
    if let Some(index) = urls.iter().position(|existing| existing == url) {
        urls.remove(index);
    }
    urls.push(url.to_string());
    if urls.len() > MAX_DETECTED_URLS {
        let excess = urls.len() - MAX_DETECTED_URLS;
        urls.drain(..excess);
    }
}

fn scan_urls(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut urls = Vec::new();
    let mut index = 0usize;
    while index < bytes.len() {
        let Some((scheme_len, _)) = scheme_at(bytes, index) else {
            index += 1;
            continue;
        };
        let start = index;
        let mut end = start + scheme_len;
        while end < bytes.len() && is_url_byte(bytes[end]) {
            end += 1;
        }
        let mut slice_end = end;
        loop {
            if slice_end <= start + scheme_len {
                break;
            }
            let last = bytes[slice_end - 1];
            if is_trailing_punctuation(last) {
                slice_end -= 1;
                continue;
            }
            if last == b')' {
                let candidate = &text[start..slice_end];
                if candidate.bytes().filter(|byte| *byte == b')').count()
                    > candidate.bytes().filter(|byte| *byte == b'(').count()
                {
                    slice_end -= 1;
                    continue;
                }
            }
            break;
        }
        let candidate = &text[start..slice_end];
        if local_dev_url(candidate) {
            urls.push(candidate.to_string());
        }
        index = end.max(index + scheme_len);
    }
    urls
}

fn scheme_at(bytes: &[u8], index: usize) -> Option<(usize, &'static str)> {
    for scheme in ["https://", "http://"] {
        let len = scheme.len();
        if index + len <= bytes.len()
            && bytes[index..index + len].eq_ignore_ascii_case(scheme.as_bytes())
        {
            return Some((len, scheme));
        }
    }
    None
}

fn is_url_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'-' | b'.'
                | b'_'
                | b'~'
                | b':'
                | b'/'
                | b'?'
                | b'#'
                | b'['
                | b']'
                | b'@'
                | b'!'
                | b'$'
                | b'&'
                | b'\''
                | b'('
                | b')'
                | b'*'
                | b'+'
                | b','
                | b';'
                | b'='
                | b'%'
        )
}

fn is_trailing_punctuation(byte: u8) -> bool {
    matches!(
        byte,
        b'.' | b',' | b';' | b':' | b'!' | b'?' | b'\'' | b'"' | b'`' | b'>'
    )
}

/// Returns true when `candidate` is an `http`/`https` URL for `localhost` or
/// `127.0.0.1` with an explicit valid port.
pub fn local_dev_url(candidate: &str) -> bool {
    let lower = candidate.to_ascii_lowercase();
    let rest = if let Some(rest) = lower.strip_prefix("https://") {
        rest
    } else if let Some(rest) = lower.strip_prefix("http://") {
        rest
    } else {
        return false;
    };
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) => (host, port),
        None => return false,
    };
    if !matches!(host, "localhost" | "127.0.0.1") {
        return false;
    }
    if port.is_empty() || port.len() > 5 || !port.bytes().all(|byte| byte.is_ascii_digit()) {
        return false;
    }
    matches!(port.parse::<u32>(), Ok(1..=65535))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_csi_osc_and_two_byte_escapes() {
        let (visible, pending) = strip_ansi(
            "\x1b[1;32mready\x1b[0m on \x1b]0;dev server title\x07http://localhost:3000\x1b[K\n",
        );
        assert_eq!(pending, "");
        assert_eq!(visible, "ready on http://localhost:3000\n");

        let (visible, pending) = strip_ansi("a\x1b(Bb\x1b=c");
        assert_eq!(visible, "abc");
        assert_eq!(pending, "");
    }

    #[test]
    fn incomplete_escape_sequences_are_held_for_the_next_chunk() {
        let (visible, pending) = strip_ansi("listening \x1b[3");
        assert_eq!(visible, "listening ");
        assert_eq!(pending, "\x1b[3");
        let (visible, pending) =
            strip_ansi(&format!("{pending}2mhttp://localhost:5173{}{}", "\x1b", ""));
        assert_eq!(visible, "http://localhost:5173");
        assert_eq!(pending, "\x1b");

        let (_, pending) = strip_ansi("\x1b]0;part of title");
        assert_eq!(pending, "\x1b]0;part of title");
    }

    #[test]
    fn extracts_local_http_and_https_urls_only() {
        let text = "\
  ➜  Local:   http://localhost:5173/
  ➜  Network: http://192.168.1.20:5173/
  ➜  Admin:   https://127.0.0.1:8443/admin?tab=1#top.
  docs:      https://example.com:443/guide
  bad port:  http://localhost:99999/
  no port:   http://localhost/
  spoof:     http://localhost.example.com:3000/
  userinfo:  http://user@localhost:3000/
";
        let urls = extract_urls(text);
        assert_eq!(
            urls,
            vec![
                "http://localhost:5173/".to_string(),
                "https://127.0.0.1:8443/admin?tab=1#top".to_string(),
            ]
        );
        assert!(local_dev_url("http://localhost:3000"));
        assert!(local_dev_url("http://localhost:3000/"));
        assert!(local_dev_url("HTTP://LOCALHOST:80/"));
        assert_eq!(
            extract_urls("(see http://localhost:3000/docs)"),
            vec!["http://localhost:3000/docs".to_string()]
        );
        assert!(!local_dev_url("http://0.0.0.0:3000/"));
        assert!(!local_dev_url("ftp://localhost:21/"));
        assert!(!local_dev_url("http://localhost:0/"));
    }

    #[test]
    fn extracts_urls_after_ansi_stripping_and_dedupes_in_order() {
        let (visible, _) = strip_ansi(
            "\x1b[32mhttp://localhost:3000\x1b[0m\nhttp://localhost:3000\nhttp://127.0.0.1:4000/x\n",
        );
        let mut urls = Vec::new();
        for url in extract_urls(&visible) {
            remember_url(&mut urls, &url);
        }
        assert_eq!(
            urls,
            vec![
                "http://localhost:3000".to_string(),
                "http://127.0.0.1:4000/x".to_string(),
            ]
        );
        // Re-printing an earlier URL moves it to the most recent slot.
        remember_url(&mut urls, "http://localhost:3000");
        assert_eq!(
            urls,
            vec![
                "http://127.0.0.1:4000/x".to_string(),
                "http://localhost:3000".to_string(),
            ]
        );
        for port in 0..MAX_DETECTED_URLS + 4 {
            remember_url(&mut urls, &format!("http://localhost:{}", 5000 + port));
        }
        assert_eq!(urls.len(), MAX_DETECTED_URLS);
        assert!(urls.last().unwrap().ends_with(":5011"));
    }
}
