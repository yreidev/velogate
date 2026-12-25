use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use std::sync::Arc;

use anyhow::Context;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::ServerConfig;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
use vg_proto::ORIGIN_LINK_ALPN;

pub fn load_cert_key(
    cert_path: &Path,
    key_path: &Path,
) -> anyhow::Result<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>)> {
    let cert_file = File::open(cert_path)
        .with_context(|| format!("failed to open TLS cert {}", cert_path.display()))?;
    let mut cert_reader = BufReader::new(cert_file);
    let certs: Vec<_> = rustls_pemfile::certs(&mut cert_reader)
        .collect::<Result<Vec<_>, _>>()
        .context("failed to parse PEM certificates")?;

    let key_file = File::open(key_path)
        .with_context(|| format!("failed to open TLS key {}", key_path.display()))?;
    let mut key_reader = BufReader::new(key_file);
    let key = rustls_pemfile::private_key(&mut key_reader)
        .context("failed to parse PEM private key")?
        .ok_or_else(|| anyhow::anyhow!("no private key found in {}", key_path.display()))?;

    Ok((certs, key))
}

pub fn build_tls_acceptor(cert_path: &Path, key_path: &Path) -> anyhow::Result<TlsAcceptor> {
    let (certs, key) = load_cert_key(cert_path, key_path)?;

    let mut cfg = ServerConfig::builder_with_provider(Arc::new(
        tokio_rustls::rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .context("invalid default TLS protocol versions")?
    .with_no_client_auth()
    .with_single_cert(certs, key)
    .context("invalid TLS cert/key pair")?;

    cfg.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    Ok(TlsAcceptor::from(Arc::new(cfg)))
}

/// Build a QUIC `quinn::ServerConfig` for `origin-link` (`velogate-link/1` ALPN).
/// Uses configured TLS certs when present, or generates an ephemeral self-signed X.509 cert
/// (tunnel access is strictly gated by HMAC-SHA256 `ControlFrame::AuthHello` on Stream 0).
pub fn build_quic_server_config(
    cert_path: Option<&Path>,
    key_path: Option<&Path>,
) -> anyhow::Result<quinn::ServerConfig> {
    let (certs, key) = match (cert_path, key_path) {
        (Some(c), Some(k)) => load_cert_key(c, k)?,
        _ => {
            let ck = rcgen::generate_simple_self_signed(vec![
                "velogate-origin.local".to_string(),
                "localhost".to_string(),
                "127.0.0.1".to_string(),
            ])
            .context("failed to generate ephemeral QUIC TLS certificate")?;
            let cert_der = ck.cert.der().clone();
            let key_der = PrivateKeyDer::Pkcs8(ck.signing_key.serialize_der().into());
            (vec![cert_der], key_der)
        }
    };

    let mut tls_cfg = ServerConfig::builder_with_provider(Arc::new(
        tokio_rustls::rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .context("invalid QUIC TLS versions")?
    .with_no_client_auth()
    .with_single_cert(certs, key)
    .context("invalid QUIC TLS cert/key")?;

    tls_cfg.alpn_protocols = vec![ORIGIN_LINK_ALPN.to_vec()];
    let quic_crypto = quinn::crypto::rustls::QuicServerConfig::try_from(tls_cfg)
        .map_err(|e| anyhow::anyhow!("invalid quic rustls server config: {e}"))?;
    let mut server_cfg = quinn::ServerConfig::with_crypto(Arc::new(quic_crypto));
    let mut transport = quinn::TransportConfig::default();
    transport.keep_alive_interval(Some(std::time::Duration::from_secs(15)));
    transport.max_concurrent_bidi_streams(1024u32.into());
    server_cfg.transport_config(Arc::new(transport));
    Ok(server_cfg)
}
