use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
use quinn::{ClientConfig, ServerConfig, TransportConfig};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};

pub const QUIC_SERVER_NAME: &str = "radrust.local";

/// Install the process-wide rustls crypto provider. Safe to call repeatedly.
pub fn init_crypto() {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
}

#[derive(Debug, Clone)]
pub struct TlsIdentity {
    pub cert_der: Vec<u8>,
    pub key_der: Vec<u8>,
}

impl TlsIdentity {
    /// Generate a self-signed server certificate. Its DER bytes are distributed
    /// inside the out-of-band invite token and are the client's only trust anchor.
    pub fn generate() -> Result<Self> {
        let certified = rcgen::generate_simple_self_signed(vec![QUIC_SERVER_NAME.to_string()])
            .context("generating QUIC certificate")?;
        let cert_der = certified.cert.der().to_vec();
        let key_der = certified.key_pair.serialize_der();
        Ok(Self { cert_der, key_der })
    }
}

fn transport_config() -> Result<TransportConfig> {
    let mut transport = TransportConfig::default();
    transport.keep_alive_interval(Some(Duration::from_secs(5)));
    transport.max_idle_timeout(Some(
        Duration::from_secs(25)
            .try_into()
            .context("invalid idle timeout")?,
    ));
    // Datagrams are unreliable by design. A generous receive buffer absorbs
    // bursts while the hub or local reader catches up.
    transport.datagram_receive_buffer_size(Some(8 * 1024 * 1024));
    transport.datagram_send_buffer_size(4 * 1024 * 1024);
    Ok(transport)
}

pub fn quic_server_config(identity: &TlsIdentity) -> Result<ServerConfig> {
    init_crypto();
    let cert = CertificateDer::from(identity.cert_der.clone());
    let key = PrivatePkcs8KeyDer::from(identity.key_der.clone());
    let mut config = ServerConfig::with_single_cert(vec![cert], key.into())
        .context("building QUIC server TLS config")?;
    config.transport_config(Arc::new(transport_config()?));
    Ok(config)
}

pub fn quic_client_config(hub_cert_der: &[u8]) -> Result<ClientConfig> {
    init_crypto();
    let mut roots = rustls::RootCertStore::empty();
    roots
        .add(CertificateDer::from(hub_cert_der.to_vec()))
        .context("adding pinned hub certificate")?;
    let mut config = ClientConfig::with_root_certificates(Arc::new(roots))
        .context("building QUIC client TLS config")?;
    config.transport_config(Arc::new(transport_config()?));
    Ok(config)
}

/// Trust-on-first-use verifier used only while enrolling a new address-based
/// room. It captures the exact self-signed certificate presented by the hub;
/// the caller persists it and all later connections use `quic_client_config`
/// with that pinned certificate. Server signature proofs are still verified.
#[derive(Debug)]
struct TofuVerifier {
    seen: Arc<Mutex<Option<Vec<u8>>>>,
    algorithms: rustls::crypto::WebPkiSupportedAlgorithms,
}

impl rustls::client::danger::ServerCertVerifier for TofuVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &rustls::pki_types::CertificateDer<'_>,
        _intermediates: &[rustls::pki_types::CertificateDer<'_>],
        _server_name: &rustls::pki_types::ServerName<'_>,
        _ocsp_response: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        let mut guard = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(end_entity.as_ref().to_vec());
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

/// Build a QUIC client config that accepts the certificate on first contact
/// and returns the captured DER bytes for pinning.
pub type PinnedCertificate = Arc<Mutex<Option<Vec<u8>>>>;

pub fn quic_client_config_tofu() -> Result<(ClientConfig, PinnedCertificate)> {
    init_crypto();
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    let algorithms = provider.signature_verification_algorithms;
    let seen = Arc::new(Mutex::new(None));
    let verifier = TofuVerifier {
        seen: seen.clone(),
        algorithms,
    };
    let inner = rustls::ClientConfig::builder_with_provider(Arc::new(provider))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .context("selecting TLS 1.3 for first-contact room enrollment")?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    let quic_crypto = quinn::crypto::rustls::QuicClientConfig::try_from(inner)
        .context("building first-contact QUIC client crypto")?;
    let mut config = ClientConfig::new(Arc::new(quic_crypto));
    config.transport_config(Arc::new(transport_config()?));
    Ok((config, seen))
}
