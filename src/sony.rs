use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};
use openssl::ssl::{SslConnector, SslMethod, SslVerifyMode};
use openssl::x509::X509;

/// Fetch Sony's title update index.
///
/// The NP host still serves a SHA-1 signed certificate with a CN wildcard and no
/// SAN, so modern TLS stacks reject it. Verification still pins the firmware CA
/// and checks the hostname against the certificate CN.
pub fn fetch_https(url: &str, ca_cert: &Path) -> Result<(u16, String)> {
    let (host, path) = split_https_url(url)?;
    let ca_pem =
        std::fs::read(ca_cert).with_context(|| format!("failed to read {}", ca_cert.display()))?;
    let ca = X509::from_pem(&ca_pem)
        .or_else(|_| X509::from_der(&ca_pem))
        .context("failed to parse CA05.cer")?;

    let mut builder =
        SslConnector::builder(SslMethod::tls()).context("failed to create TLS connector")?;
    // Sony's NP chain is SHA-1 signed; OpenSSL rejects that at the default security level.
    builder.set_security_level(0);
    builder.set_verify(SslVerifyMode::PEER);
    builder
        .cert_store_mut()
        .add_cert(ca)
        .context("failed to trust CA05.cer")?;
    let connector = builder.build();

    let stream = TcpStream::connect((host.as_str(), 443))
        .with_context(|| format!("failed to connect to {host}"))?;
    let mut config = connector
        .configure()
        .context("failed to configure TLS connection")?;
    // OpenSSL hostname checks require a SAN; Sony only provides a CN wildcard.
    config.set_verify_hostname(false);
    let mut tls = config
        .connect(&host, stream)
        .with_context(|| format!("TLS handshake with {host} failed"))?;

    let cert = tls
        .ssl()
        .peer_certificate()
        .context("Sony server did not present a certificate")?;
    ensure!(
        hostname_matches(&cert, &host),
        "Sony TLS certificate does not match {host}"
    );

    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nUser-Agent: rpcstools/0.1\r\n\r\n"
    );
    tls.write_all(request.as_bytes())?;
    let mut raw = Vec::new();
    tls.read_to_end(&mut raw)?;
    parse_http_response(&raw)
}

fn split_https_url(url: &str) -> Result<(String, String)> {
    let rest = url
        .strip_prefix("https://")
        .context("Sony index URL must be HTTPS")?;
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    ensure!(!host.is_empty(), "Sony index URL is missing a host");
    Ok((host.to_string(), format!("/{path}")))
}

fn hostname_matches(cert: &X509, host: &str) -> bool {
    if let Some(names) = cert.subject_alt_names() {
        return names
            .iter()
            .any(|name| name.dnsname().is_some_and(|dns| dns_match(dns, host)));
    }

    cert.subject_name()
        .entries_by_nid(openssl::nid::Nid::COMMONNAME)
        .next()
        .and_then(|entry| entry.data().to_string().ok())
        .is_some_and(|cn| dns_match(&cn, host))
}

fn dns_match(pattern: &str, host: &str) -> bool {
    if let Some(suffix) = pattern.strip_prefix("*.") {
        host.split_once('.')
            .is_some_and(|(_, rest)| rest.eq_ignore_ascii_case(suffix))
    } else {
        pattern.eq_ignore_ascii_case(host)
    }
}

fn parse_http_response(raw: &[u8]) -> Result<(u16, String)> {
    let text = String::from_utf8_lossy(raw);
    let (headers, body) = text
        .split_once("\r\n\r\n")
        .context("Sony HTTPS response was truncated")?;
    let status = headers
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .context("Sony HTTPS response had no status")?;
    let status: u16 = status.parse().context("Sony HTTPS status was invalid")?;
    if headers
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        bail!("chunked Sony HTTPS responses are not supported");
    }
    Ok((status, body.to_string()))
}
