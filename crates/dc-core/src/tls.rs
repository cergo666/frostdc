//! Pure-Rust TLS material using `rustls` (ring provider) + `rcgen` self-signed ECDSA P-256 certs
//! and ADC `KEYP` SHA-256 keyprint pinning.

#![allow(deprecated)]

use crate::CoreError;
use dc_proto::{compute_keyprint, verify_keyprint};
use rcgen::{generate_simple_self_signed, CertifiedKey};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, ServerConfig, SignatureScheme};
use std::path::Path;
use std::sync::Arc;
use tokio_rustls::{TlsAcceptor, TlsConnector};

#[derive(Clone)]
pub struct TlsMaterial {
    pub cert_der: Vec<u8>,
    pub key_der: Vec<u8>,
    pub keyprint: String,
    pub server_config: Arc<ServerConfig>,
}

impl TlsMaterial {
    /// Ensures the `ring` crypto provider is installed globally (idempotent).
    pub fn install_provider() {
        let _ = rustls::crypto::ring::default_provider().install_default();
    }

    /// Loads or generates a persistent self-signed ECDSA client/server certificate in `certs_dir`.
    pub fn load_or_generate(certs_dir: &Path) -> Result<Self, CoreError> {
        Self::install_provider();
        std::fs::create_dir_all(certs_dir)?;
        let cert_path = certs_dir.join("client.der");
        let key_path = certs_dir.join("client.key.der");

        let (cert_der, key_der) = if cert_path.exists() && key_path.exists() {
            (std::fs::read(&cert_path)?, std::fs::read(&key_path)?)
        } else {
            let CertifiedKey { cert, key_pair } =
                generate_simple_self_signed(vec!["frostdc".to_string()])
                    .map_err(|e| CoreError::Tls(e.to_string()))?;
            let c = cert.der().to_vec();
            let k = key_pair.serialize_der();
            let _ = std::fs::write(&cert_path, &c);
            let _ = std::fs::write(&key_path, &k);
            (c, k)
        };

        let keyprint = compute_keyprint(&cert_der);
        let server_config = ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(cert_der.clone())],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key_der.clone())),
            )
            .map_err(|e| CoreError::Tls(e.to_string()))?;

        Ok(Self {
            cert_der,
            key_der,
            keyprint,
            server_config: Arc::new(server_config),
        })
    }

    pub fn acceptor(&self) -> TlsAcceptor {
        TlsAcceptor::from(self.server_config.clone())
    }

    /// Builds a client TLS connector with optional `KEYP` SHA-256 certificate pinning (TOFU otherwise).
    pub fn connector(&self, expected_keyprint: Option<String>) -> Result<TlsConnector, CoreError> {
        Self::install_provider();
        let verifier = Arc::new(KeyprintVerifier { expected_keyprint });
        let config = ClientConfig::builder()
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_no_client_auth();
        Ok(TlsConnector::from(Arc::new(config)))
    }
    pub(crate) fn nat_ip6_acceptor(&self) -> Result<TlsAcceptor, CoreError> {
        let config = ServerConfig::builder_with_protocol_versions(&[&rustls::version::TLS13])
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(self.cert_der.clone())],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.key_der.clone())),
            )
            .map_err(|error| CoreError::Tls(error.to_string()))?;
        Ok(TlsAcceptor::from(Arc::new(config)))
    }

    pub(crate) fn nat_ip6_connector(&self) -> Result<TlsConnector, CoreError> {
        let config = ClientConfig::builder_with_protocol_versions(&[&rustls::version::TLS13])
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(KeyprintVerifier {
                expected_keyprint: None,
            }))
            .with_client_auth_cert(
                vec![CertificateDer::from(self.cert_der.clone())],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.key_der.clone())),
            )
            .map_err(|error| CoreError::Tls(error.to_string()))?;
        Ok(TlsConnector::from(Arc::new(config)))
    }

    /// Presents the local DC certificate on peer connections that request mutual TLS.
    pub fn peer_connector(
        &self,
        expected_keyprint: Option<String>,
    ) -> Result<TlsConnector, CoreError> {
        Self::install_provider();
        let verifier = Arc::new(KeyprintVerifier { expected_keyprint });
        let config = ClientConfig::builder()
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_client_auth_cert(
                vec![CertificateDer::from(self.cert_der.clone())],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.key_der.clone())),
            )
            .map_err(|error| CoreError::Tls(error.to_string()))?;
        Ok(TlsConnector::from(Arc::new(config)))
    }
}

#[derive(Debug)]
struct KeyprintVerifier {
    expected_keyprint: Option<String>,
}

impl ServerCertVerifier for KeyprintVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if let Some(ref kp) = self.expected_keyprint {
            if !verify_keyprint(end_entity.as_ref(), kp) {
                return Err(rustls::Error::General(format!(
                    "TLS KEYP mismatch (expected {kp}, got {})",
                    compute_keyprint(end_entity.as_ref())
                )));
            }
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &rustls::crypto::ring::default_provider().signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &rustls::crypto::ring::default_provider().signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        rustls::crypto::ring::default_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}
