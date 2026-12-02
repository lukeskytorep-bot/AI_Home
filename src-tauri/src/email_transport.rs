//! Real async SMTP (Implicit TLS / STARTTLS) and IMAP (Implicit TLS) transport
//! for AI Home's two-way Email channel.
//!
//! Security & honesty invariants:
//! - Remote (non-loopback) hosts ALWAYS require TLS verified against OS native root certs.
//! - Plain TCP is permitted ONLY on loopback (`127.0.0.1`, `localhost`, `::1`) for local tests.
//! - SMTP outcomes distinguish `AcceptedByService`, `Uncertain` (network drop after DATA dot),
//!   and `Failed` (error before acceptance) so callers never misreport delivery state.

use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use rustls::pki_types::ServerName;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;

const IO_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_LINE_BYTES: usize = 65_536;
const MAX_BODY_BYTES: usize = 16_384;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SmtpOutcome {
    AcceptedByService(String),
    Uncertain(String),
    Failed(String),
}

#[derive(Debug, Clone)]
pub struct FetchedEmail {
    pub remote_message_id: String,
    pub from: String,
    pub subject: String,
    pub date: String,
    pub body: String,
}

trait AsyncReadWrite: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> AsyncReadWrite for T {}

pub fn parse_host_port(spec: &str, default_port: u16) -> Result<(String, u16), String> {
    let trimmed = spec.trim();
    if trimmed.is_empty() || trimmed.contains("://") || trimmed.chars().any(char::is_whitespace) {
        return Err("Invalid mail server host".into());
    }
    if let Some((host, port_str)) = trimmed.rsplit_once(':') {
        if !host.contains(':') {
            let port = port_str
                .parse::<u16>()
                .map_err(|_| "Invalid mail server port".to_string())?;
            if port == 0 || host.is_empty() {
                return Err("Invalid mail server host or port".into());
            }
            return Ok((host.to_string(), port));
        }
    }
    Ok((trimmed.to_string(), default_port))
}

fn is_loopback_host(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

fn build_tls_connector() -> Result<TlsConnector, String> {
    let mut root_store = rustls::RootCertStore::empty();
    let certs = rustls_native_certs::load_native_certs();
    for cert in certs.certs {
        let _ = root_store.add(cert);
    }
    if root_store.is_empty() {
        return Err("No native TLS root certificates available on this system".into());
    }
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|e| format!("TLS protocol config error: {e}"))?
    .with_root_certificates(root_store)
    .with_no_client_auth();
    Ok(TlsConnector::from(Arc::new(config)))
}

async fn read_line_limited<R: AsyncBufReadExt + Unpin>(reader: &mut R) -> Result<String, String> {
    let mut buf = Vec::new();
    let mut total = 0usize;
    loop {
        let available = timeout(IO_TIMEOUT, reader.fill_buf())
            .await
            .map_err(|_| "Timed out waiting for mail server response".to_string())?
            .map_err(|e| format!("Mail server read error: {e}"))?;
        if available.is_empty() {
            if buf.is_empty() {
                return Err("Mail server closed connection unexpectedly".into());
            }
            break;
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            if total + take > MAX_LINE_BYTES {
                return Err("Mail server response line exceeded safety limit".into());
            }
            buf.extend_from_slice(&available[..take]);
            reader.consume(take);
            break;
        } else {
            let len = available.len();
            if total + len > MAX_LINE_BYTES {
                return Err("Mail server response line exceeded safety limit".into());
            }
            buf.extend_from_slice(available);
            total += len;
            reader.consume(len);
        }
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

async fn read_smtp_reply<R: AsyncBufReadExt + Unpin>(reader: &mut R) -> Result<(u16, String), String> {
    let mut full = String::new();
    for _ in 0..64 {
        let line = read_line_limited(reader).await?;
        let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
        if trimmed.len() < 3 {
            return Err(format!("Malformed SMTP response: {trimmed}"));
        }
        let code = trimmed[..3]
            .parse::<u16>()
            .map_err(|_| format!("Malformed SMTP status code: {trimmed}"))?;
        if !full.is_empty() {
            full.push(' ');
        }
        full.push_str(trimmed);
        if trimmed.as_bytes().get(3) != Some(&b'-') {
            return Ok((code, full));
        }
    }
    Err("SMTP multiline response exceeded limit".into())
}

async fn write_all_timed<W: AsyncWrite + Unpin>(writer: &mut W, data: &[u8]) -> Result<(), String> {
    timeout(IO_TIMEOUT, writer.write_all(data))
        .await
        .map_err(|_| "Timed out writing to mail server".to_string())?
        .map_err(|e| format!("Mail server write error: {e}"))?;
    timeout(IO_TIMEOUT, writer.flush())
        .await
        .map_err(|_| "Timed out flushing mail server stream".to_string())?
        .map_err(|e| format!("Mail server flush error: {e}"))?;
    Ok(())
}

fn sanitize_header(v: &str) -> String {
    v.replace(['\r', '\n'], " ").trim().to_string()
}

fn encode_rfc2047_header(v: &str) -> String {
    let clean = sanitize_header(v);
    if clean.is_ascii() {
        clean
    } else {
        format!("=?UTF-8?B?{}?=", BASE64.encode(clean.as_bytes()))
    }
}

fn dot_stuff_body(body: &str) -> String {
    let mut out = String::with_capacity(body.len() + 32);
    for line in body.replace("\r\n", "\n").split('\n') {
        if line.starts_with('.') {
            out.push('.');
        }
        out.push_str(line);
        out.push_str("\r\n");
    }
    out
}

pub async fn smtp_send_real(
    smtp_host_spec: &str,
    username: &str,
    password: &str,
    from_addr: &str,
    to_addr: &str,
    subject: &str,
    body: &str,
    message_id: &str,
) -> SmtpOutcome {
    let (host, port) = match parse_host_port(smtp_host_spec, 465) {
        Ok(hp) => hp,
        Err(e) => return SmtpOutcome::Failed(e),
    };
    let loopback = is_loopback_host(&host);
    let tcp = match timeout(IO_TIMEOUT, TcpStream::connect((host.as_str(), port))).await {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => return SmtpOutcome::Failed(format!("SMTP connect failed: {e}")),
        Err(_) => return SmtpOutcome::Failed("SMTP connect timed out".into()),
    };

    let mut stream: Box<dyn AsyncReadWrite> = if !loopback && port == 465 {
        let connector = match build_tls_connector() {
            Ok(c) => c,
            Err(e) => return SmtpOutcome::Failed(e),
        };
        let server_name = match ServerName::try_from(host.clone()) {
            Ok(sn) => sn,
            Err(_) => return SmtpOutcome::Failed("Invalid SMTP TLS server name".into()),
        };
        match timeout(IO_TIMEOUT, connector.connect(server_name, tcp)).await {
            Ok(Ok(tls)) => Box::new(tls),
            Ok(Err(e)) => return SmtpOutcome::Failed(format!("SMTP TLS handshake failed: {e}")),
            Err(_) => return SmtpOutcome::Failed("SMTP TLS handshake timed out".into()),
        }
    } else {
        Box::new(tcp)
    };

    let mut reader = BufReader::new(stream);
    let (code, msg) = match read_smtp_reply(&mut reader).await {
        Ok(r) => r,
        Err(e) => return SmtpOutcome::Failed(e),
    };
    if code != 220 {
        return SmtpOutcome::Failed(format!("SMTP greeting rejected ({code}): {msg}"));
    }

    if let Err(e) = write_all_timed(reader.get_mut(), b"EHLO aihome.local\r\n").await {
        return SmtpOutcome::Failed(e);
    }
    let (code, msg) = match read_smtp_reply(&mut reader).await {
        Ok(r) => r,
        Err(e) => return SmtpOutcome::Failed(e),
    };
    if code != 250 {
        return SmtpOutcome::Failed(format!("SMTP EHLO rejected ({code}): {msg}"));
    }

    // Upgrade via STARTTLS for non-loopback non-465 ports (e.g., 587).
    if !loopback && port != 465 {
        if let Err(e) = write_all_timed(reader.get_mut(), b"STARTTLS\r\n").await {
            return SmtpOutcome::Failed(e);
        }
        let (code, msg) = match read_smtp_reply(&mut reader).await {
            Ok(r) => r,
            Err(e) => return SmtpOutcome::Failed(e),
        };
        if code != 220 {
            return SmtpOutcome::Failed(format!("SMTP STARTTLS rejected ({code}): {msg}"));
        }
        let inner = reader.into_inner();
        let connector = match build_tls_connector() {
            Ok(c) => c,
            Err(e) => return SmtpOutcome::Failed(e),
        };
        let server_name = match ServerName::try_from(host.clone()) {
            Ok(sn) => sn,
            Err(_) => return SmtpOutcome::Failed("Invalid SMTP TLS server name".into()),
        };
        let tls = match timeout(IO_TIMEOUT, connector.connect(server_name, inner)).await {
            Ok(Ok(t)) => t,
            Ok(Err(e)) => return SmtpOutcome::Failed(format!("SMTP STARTTLS handshake failed: {e}")),
            Err(_) => return SmtpOutcome::Failed("SMTP STARTTLS handshake timed out".into()),
        };
        stream = Box::new(tls);
        reader = BufReader::new(stream);
        if let Err(e) = write_all_timed(reader.get_mut(), b"EHLO aihome.local\r\n").await {
            return SmtpOutcome::Failed(e);
        }
        let (code, msg) = match read_smtp_reply(&mut reader).await {
            Ok(r) => r,
            Err(e) => return SmtpOutcome::Failed(e),
        };
        if code != 250 {
            return SmtpOutcome::Failed(format!("SMTP post-TLS EHLO rejected ({code}): {msg}"));
        }
    }

    // AUTH LOGIN with automatic RFC 4616 AUTH PLAIN fallback for broader SMTP compatibility.
    if let Err(e) = write_all_timed(reader.get_mut(), b"AUTH LOGIN\r\n").await {
        return SmtpOutcome::Failed(e);
    }
    let (code, msg) = match read_smtp_reply(&mut reader).await {
        Ok(r) => r,
        Err(e) => return SmtpOutcome::Failed(e),
    };
    if code == 334 {
        let user_b64 = format!("{}\r\n", BASE64.encode(username.as_bytes()));
        if let Err(e) = write_all_timed(reader.get_mut(), user_b64.as_bytes()).await {
            return SmtpOutcome::Failed(e);
        }
        let (code, msg) = match read_smtp_reply(&mut reader).await {
            Ok(r) => r,
            Err(e) => return SmtpOutcome::Failed(e),
        };
        if code != 334 {
            return SmtpOutcome::Failed(format!("SMTP username rejected ({code}): {msg}"));
        }
        let pass_b64 = format!("{}\r\n", BASE64.encode(password.as_bytes()));
        if let Err(e) = write_all_timed(reader.get_mut(), pass_b64.as_bytes()).await {
            return SmtpOutcome::Failed(e);
        }
        let (code, msg) = match read_smtp_reply(&mut reader).await {
            Ok(r) => r,
            Err(e) => return SmtpOutcome::Failed(e),
        };
        if code != 235 {
            return SmtpOutcome::Failed(format!("SMTP authentication failed ({code}): {msg}"));
        }
    } else {
        // Fallback: AUTH PLAIN \0username\0password
        let mut plain_raw = Vec::with_capacity(username.len() + password.len() + 2);
        plain_raw.push(0);
        plain_raw.extend_from_slice(username.as_bytes());
        plain_raw.push(0);
        plain_raw.extend_from_slice(password.as_bytes());
        let plain_cmd = format!("AUTH PLAIN {}\r\n", BASE64.encode(&plain_raw));
        if let Err(e) = write_all_timed(reader.get_mut(), plain_cmd.as_bytes()).await {
            return SmtpOutcome::Failed(e);
        }
        let (plain_code, plain_msg) = match read_smtp_reply(&mut reader).await {
            Ok(r) => r,
            Err(e) => return SmtpOutcome::Failed(e),
        };
        if plain_code != 235 {
            return SmtpOutcome::Failed(format!(
                "SMTP authentication failed (LOGIN {code}: {msg}; PLAIN {plain_code}: {plain_msg})"
            ));
        }
    }

    // Envelope
    let mail_from = format!("MAIL FROM:<{}>\r\n", sanitize_header(from_addr));
    if let Err(e) = write_all_timed(reader.get_mut(), mail_from.as_bytes()).await {
        return SmtpOutcome::Failed(e);
    }
    let (code, msg) = match read_smtp_reply(&mut reader).await {
        Ok(r) => r,
        Err(e) => return SmtpOutcome::Failed(e),
    };
    if code != 250 {
        return SmtpOutcome::Failed(format!("SMTP MAIL FROM rejected ({code}): {msg}"));
    }

    let rcpt_to = format!("RCPT TO:<{}>\r\n", sanitize_header(to_addr));
    if let Err(e) = write_all_timed(reader.get_mut(), rcpt_to.as_bytes()).await {
        return SmtpOutcome::Failed(e);
    }
    let (code, msg) = match read_smtp_reply(&mut reader).await {
        Ok(r) => r,
        Err(e) => return SmtpOutcome::Failed(e),
    };
    if code != 250 && code != 251 {
        return SmtpOutcome::Failed(format!("SMTP RCPT TO rejected ({code}): {msg}"));
    }

    if let Err(e) = write_all_timed(reader.get_mut(), b"DATA\r\n").await {
        return SmtpOutcome::Failed(e);
    }
    let (code, msg) = match read_smtp_reply(&mut reader).await {
        Ok(r) => r,
        Err(e) => return SmtpOutcome::Failed(e),
    };
    if code != 354 {
        return SmtpOutcome::Failed(format!("SMTP DATA rejected ({code}): {msg}"));
    }

    let date_rfc2822 = chrono::Utc::now().to_rfc2822();
    let payload = format!(
        "From: {}\r\nTo: {}\r\nSubject: {}\r\nDate: {}\r\nMessage-ID: {}\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=UTF-8\r\n\r\n{}.\r\n",
        sanitize_header(from_addr),
        sanitize_header(to_addr),
        encode_rfc2047_header(subject),
        date_rfc2822,
        sanitize_header(message_id),
        dot_stuff_body(body),
    );

    if let Err(e) = write_all_timed(reader.get_mut(), payload.as_bytes()).await {
        // Network error while flushing DATA payload/dot: delivery outcome is uncertain.
        return SmtpOutcome::Uncertain(format!("Connection interrupted while transmitting message: {e}"));
    }

    // Critical honesty boundary: if server disconnects or times out after final dot,
    // we MUST report Uncertain rather than Failed or Accepted.
    match read_smtp_reply(&mut reader).await {
        Ok((250, ok_msg)) => {
            let _ = write_all_timed(reader.get_mut(), b"QUIT\r\n").await;
            SmtpOutcome::AcceptedByService(ok_msg)
        }
        Ok((err_code, err_msg)) => {
            let _ = write_all_timed(reader.get_mut(), b"QUIT\r\n").await;
            SmtpOutcome::Failed(format!("SMTP server rejected message ({err_code}): {err_msg}"))
        }
        Err(e) => SmtpOutcome::Uncertain(format!(
            "No confirmation received after message transmission: {e}"
        )),
    }
}

fn imap_quote(s: &str) -> String {
    let escaped = s.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

async fn imap_read_tagged<R: AsyncBufReadExt + Unpin>(
    reader: &mut R,
    tag: &str,
) -> Result<Vec<String>, String> {
    let mut lines = Vec::new();
    let prefix_ok = format!("{tag} OK");
    let prefix_no = format!("{tag} NO");
    let prefix_bad = format!("{tag} BAD");
    for _ in 0..512 {
        let line = read_line_limited(reader).await?;
        let trimmed = line.trim_end_matches(&['\r', '\n'][..]).to_string();
        if trimmed.starts_with(&prefix_ok) {
            return Ok(lines);
        }
        if trimmed.starts_with(&prefix_no) || trimmed.starts_with(&prefix_bad) {
            return Err(format!("IMAP command {tag} rejected: {trimmed}"));
        }
        lines.push(trimmed);
    }
    Err(format!("IMAP response for {tag} exceeded line limit"))
}

fn parse_literal_size(line: &str) -> Option<usize> {
    let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
    if !trimmed.ends_with('}') {
        return None;
    }
    let open = trimmed.rfind('{')?;
    trimmed[open + 1..trimmed.len() - 1].parse::<usize>().ok()
}

async fn imap_fetch_parts<R: AsyncBufReadExt + AsyncReadExt + Unpin>(
    reader: &mut R,
    tag: &str,
) -> Result<(String, String), String> {
    let prefix_ok = format!("{tag} OK");
    let prefix_no = format!("{tag} NO");
    let prefix_bad = format!("{tag} BAD");
    let mut literals: Vec<String> = Vec::new();

    for _ in 0..256 {
        let line = read_line_limited(reader).await?;
        let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
        if trimmed.starts_with(&prefix_ok) {
            break;
        }
        if trimmed.starts_with(&prefix_no) || trimmed.starts_with(&prefix_bad) {
            return Err(format!("IMAP FETCH rejected: {trimmed}"));
        }
        if let Some(len) = parse_literal_size(trimmed) {
            let capped = len.min(MAX_BODY_BYTES * 2);
            let mut raw = vec![0u8; capped];
            timeout(IO_TIMEOUT, reader.read_exact(&mut raw))
                .await
                .map_err(|_| "Timed out reading IMAP literal".to_string())?
                .map_err(|e| format!("IMAP literal read error: {e}"))?;
            // Drain any remaining bytes if literal exceeded our cap.
            if len > capped {
                let mut remain = len - capped;
                let mut discard = [0u8; 1024];
                while remain > 0 {
                    let chunk = remain.min(discard.len());
                    timeout(IO_TIMEOUT, reader.read_exact(&mut discard[..chunk]))
                        .await
                        .map_err(|_| "Timed out draining IMAP literal".to_string())?
                        .map_err(|e| format!("IMAP literal drain error: {e}"))?;
                    remain -= chunk;
                }
            }
            literals.push(String::from_utf8_lossy(&raw).into_owned());
        }
    }

    let headers = literals.first().cloned().unwrap_or_default();
    let mut body = literals.get(1).cloned().unwrap_or_default();
    if body.len() > MAX_BODY_BYTES {
        body.truncate(MAX_BODY_BYTES);
    }
    Ok((headers, body))
}

fn extract_header(headers: &str, name: &str) -> String {
    let target = format!("{}:", name.to_ascii_lowercase());
    let mut found = String::new();
    let mut collecting = false;
    for raw_line in headers.replace("\r\n", "\n").lines() {
        if collecting {
            if raw_line.starts_with(' ') || raw_line.starts_with('\t') {
                found.push(' ');
                found.push_str(raw_line.trim());
                continue;
            } else {
                break;
            }
        }
        let lower = raw_line.to_ascii_lowercase();
        if lower.starts_with(&target) {
            found.push_str(raw_line[target.len()..].trim());
            collecting = true;
        }
    }
    found.trim().to_string()
}

pub async fn imap_poll_real(
    imap_host_spec: &str,
    username: &str,
    password: &str,
    max_messages: usize,
) -> Result<Vec<FetchedEmail>, String> {
    let (host, port) = parse_host_port(imap_host_spec, 993)?;
    let loopback = is_loopback_host(&host);
    let tcp = timeout(IO_TIMEOUT, TcpStream::connect((host.as_str(), port)))
        .await
        .map_err(|_| "IMAP connect timed out".to_string())?
        .map_err(|e| format!("IMAP connect failed: {e}"))?;

    let stream: Box<dyn AsyncReadWrite> = if !loopback {
        let connector = build_tls_connector()?;
        let server_name =
            ServerName::try_from(host.clone()).map_err(|_| "Invalid IMAP TLS server name".to_string())?;
        let tls = timeout(IO_TIMEOUT, connector.connect(server_name, tcp))
            .await
            .map_err(|_| "IMAP TLS handshake timed out".to_string())?
            .map_err(|e| format!("IMAP TLS handshake failed: {e}"))?;
        Box::new(tls)
    } else {
        Box::new(tcp)
    };

    let mut reader = BufReader::new(stream);
    let greeting = read_line_limited(&mut reader).await?;
    if !greeting.starts_with("* OK") && !greeting.starts_with("* PREAUTH") {
        return Err(format!("Unexpected IMAP greeting: {}", greeting.trim()));
    }

    let login_cmd = format!(
        "A001 LOGIN {} {}\r\n",
        imap_quote(username),
        imap_quote(password)
    );
    write_all_timed(reader.get_mut(), login_cmd.as_bytes()).await?;
    imap_read_tagged(&mut reader, "A001").await?;

    write_all_timed(reader.get_mut(), b"A002 SELECT INBOX\r\n").await?;
    imap_read_tagged(&mut reader, "A002").await?;

    write_all_timed(reader.get_mut(), b"A003 SEARCH ALL\r\n").await?;
    let search_lines = imap_read_tagged(&mut reader, "A003").await?;
    let mut seqs: Vec<u32> = Vec::new();
    for line in search_lines {
        if let Some(rest) = line.strip_prefix("* SEARCH") {
            for tok in rest.split_whitespace() {
                if let Ok(n) = tok.parse::<u32>() {
                    seqs.push(n);
                }
            }
        }
    }

    let limit = max_messages.clamp(1, 50);
    let start = seqs.len().saturating_sub(limit);
    let mut fetched = Vec::new();
    for (idx, seq) in seqs[start..].iter().enumerate() {
        let tag = format!("F{:03}", idx + 1);
        let cmd = format!(
            "{tag} FETCH {seq} (BODY.PEEK[HEADER.FIELDS (FROM SUBJECT DATE MESSAGE-ID)] BODY.PEEK[TEXT])\r\n"
        );
        write_all_timed(reader.get_mut(), cmd.as_bytes()).await?;
        let (headers, body) = imap_fetch_parts(&mut reader, &tag).await?;
        let from = extract_header(&headers, "From");
        let subject = extract_header(&headers, "Subject");
        let date = extract_header(&headers, "Date");
        let msg_id = extract_header(&headers, "Message-ID");
        fetched.push(FetchedEmail {
            remote_message_id: msg_id,
            from: if from.is_empty() {
                "unknown@sender".into()
            } else {
                from
            },
            subject: if subject.is_empty() {
                "(no subject)".into()
            } else {
                subject
            },
            date,
            body: decode_email_body(&body),
        });
    }

    let _ = write_all_timed(reader.get_mut(), b"A999 LOGOUT\r\n").await;
    Ok(fetched)
}

fn decode_quoted_printable(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'=' {
            if i + 2 < bytes.len() && bytes[i + 1] == b'\r' && bytes[i + 2] == b'\n' {
                i += 3;
                continue;
            }
            if i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                i += 2;
                continue;
            }
            if i + 2 < bytes.len() {
                if let (Some(hi), Some(lo)) = (
                    (bytes[i + 1] as char).to_digit(16),
                    (bytes[i + 2] as char).to_digit(16),
                ) {
                    out.push(((hi << 4) | lo) as u8);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn decode_email_body(raw: &str) -> String {
    let normalized = raw.replace("\r\n", "\n");
    // Extract first `text/plain` part when body is a MIME multipart payload.
    let (transfer_enc, candidate) = if let Some(ct_pos) = normalized
        .to_ascii_lowercase()
        .find("content-type: text/plain")
    {
        let tail = &normalized[ct_pos..];
        let (part_hdrs, part_rest) = match tail.find("\n\n") {
            Some(sep) => (&tail[..sep], &tail[sep + 2..]),
            None => ("", tail),
        };
        let enc = extract_header(part_hdrs, "Content-Transfer-Encoding").to_ascii_lowercase();
        let mut lines = Vec::new();
        for line in part_rest.lines() {
            if line.starts_with("--") && line.len() > 6 {
                break;
            }
            lines.push(line);
        }
        (enc, lines.join("\n"))
    } else {
        (String::new(), normalized)
    };

    let decoded = if transfer_enc.contains("base64") {
        let compact: String = candidate.chars().filter(|c| !c.is_whitespace()).collect();
        BASE64
            .decode(compact.as_bytes())
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or(candidate)
    } else if transfer_enc.contains("quoted-printable")
        || candidate.contains("=\n")
        || candidate.contains("=C3=")
        || candidate.contains("=C4=")
        || candidate.contains("=C5=")
    {
        decode_quoted_printable(&candidate)
    } else {
        candidate
    };
    decoded.trim().to_string()
}
