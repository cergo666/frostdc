//! Pure-Rust TLS material using `rustls` (ring provider) + `rcgen` self-signed ECDSA P-256 certs
//! and ADC `KEYP` SHA-256 keyprint pinning.

#![allow(deprecated)]

use crate::CoreError;
use dc_proto::{compute_keyprint, verify_keyprint};
use rcgen::{generate_simple_self_signed, CertifiedKey};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{
    CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, SubjectPublicKeyInfoDer,
    UnixTime,
};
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
        let verifier = Arc::new(KeyprintVerifier {
            expected_keyprint,
            legacy_nmdc: false,
        });
        let config = ClientConfig::builder()
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_no_client_auth();
        Ok(TlsConnector::from(Arc::new(config)))
    }
    pub(crate) fn nmdc_wallet_acceptor(&self, ipv6_nat: bool) -> Result<TlsAcceptor, CoreError> {
        let config = if ipv6_nat {
            ServerConfig::builder_with_protocol_versions(&[&rustls::version::TLS13])
        } else {
            ServerConfig::builder()
        };
        let config = config
            .with_client_cert_verifier(Arc::new(NmdcClientCertVerifier))
            .with_single_cert(
                vec![CertificateDer::from(self.cert_der.clone())],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.key_der.clone())),
            )
            .map_err(|error| CoreError::Tls(error.to_string()))?;
        Ok(TlsAcceptor::from(Arc::new(config)))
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
                legacy_nmdc: true,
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
        self.peer_connector_with_policy(expected_keyprint, false)
    }

    pub(crate) fn nmdc_peer_connector(&self) -> Result<TlsConnector, CoreError> {
        self.peer_connector_with_policy(None, true)
    }

    fn peer_connector_with_policy(
        &self,
        expected_keyprint: Option<String>,
        legacy_nmdc: bool,
    ) -> Result<TlsConnector, CoreError> {
        Self::install_provider();
        let verifier = Arc::new(KeyprintVerifier {
            expected_keyprint,
            legacy_nmdc,
        });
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
    legacy_nmdc: bool,
}

impl KeyprintVerifier {
    fn legacy_public_key<'a>(
        &self,
        cert: &'a CertificateDer<'_>,
        error: &rustls::Error,
    ) -> Option<SubjectPublicKeyInfoDer<'a>> {
        use x509_parser::prelude::{FromDer, X509Certificate, X509Version};

        let rustls::Error::InvalidCertificate(rustls::CertificateError::Other(other)) = error
        else {
            return None;
        };
        if !self.legacy_nmdc
            || other.0.downcast_ref::<webpki::Error>()
                != Some(&webpki::Error::UnsupportedCertVersion)
        {
            return None;
        }
        let (rest, certificate) = X509Certificate::from_der(cert.as_ref()).ok()?;
        if !rest.is_empty() || certificate.version() != X509Version::V1 {
            return None;
        }
        // Some NMDC peers send an X.509 v1 certificate. Keep proof of key possession
        // using the same verifier algorithms, with the public key parsed separately.
        Some(SubjectPublicKeyInfoDer::from(
            certificate.tbs_certificate.subject_pki.raw,
        ))
    }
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
        let algorithms = rustls::crypto::ring::default_provider().signature_verification_algorithms;
        let result = rustls::crypto::verify_tls12_signature(message, cert, dss, &algorithms);
        let Err(error) = result else { return result };
        let Some(spki) = self.legacy_public_key(cert, &error) else {
            return Err(error);
        };
        let key = webpki::RawPublicKeyEntity::try_from(&spki).map_err(|_| {
            rustls::Error::InvalidCertificate(rustls::CertificateError::BadEncoding)
        })?;
        let verified = algorithms
            .mapping
            .iter()
            .find(|(scheme, _)| *scheme == dss.scheme)
            .is_some_and(|(_, candidates)| {
                candidates.iter().any(|algorithm| {
                    key.verify_signature(*algorithm, message, dss.signature())
                        .is_ok()
                })
            });
        if verified {
            Ok(HandshakeSignatureValid::assertion())
        } else {
            Err(rustls::Error::InvalidCertificate(
                rustls::CertificateError::BadSignature,
            ))
        }
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let algorithms = rustls::crypto::ring::default_provider().signature_verification_algorithms;
        let result = rustls::crypto::verify_tls13_signature(message, cert, dss, &algorithms);
        let Err(error) = result else { return result };
        let Some(spki) = self.legacy_public_key(cert, &error) else {
            return Err(error);
        };
        rustls::crypto::verify_tls13_signature_with_raw_key(message, &spki, dss, &algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        rustls::crypto::ring::default_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

#[derive(Debug)]
struct NmdcClientCertVerifier;

impl rustls::server::danger::ClientCertVerifier for NmdcClientCertVerifier {
    fn client_auth_mandatory(&self) -> bool {
        false
    }

    fn root_hint_subjects(&self) -> &[rustls::DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: UnixTime,
    ) -> Result<rustls::server::danger::ClientCertVerified, rustls::Error> {
        // DC peers use self-signed certificates. Proof of key possession is
        // enforced below and FDCX matches the leaf with the advertised pin.
        Ok(rustls::server::danger::ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        KeyprintVerifier {
            expected_keyprint: None,
            legacy_nmdc: true,
        }
        .verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        KeyprintVerifier {
            expected_keyprint: None,
            legacy_nmdc: true,
        }
        .verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        KeyprintVerifier {
            expected_keyprint: None,
            legacy_nmdc: true,
        }
        .supported_verify_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::server::{ClientHello, ResolvesServerCert};
    use rustls::sign::CertifiedKey;

    // Fixed throwaway X.509 v1 certificate and corresponding test key.
    const V1_CERT: &str = "GCBACNZQQHPAEAIBGAFAMCBKQZEM4PIEAMBDAJZREUYCGBQDKUCAGDA4IZZG643UIRBSATSNIRBSA5RREB2GK43UEBTGS6DUOVZGKMBAC4GTENJQGEYDCMBQGAYDAMC2DAHTEMBVGAYDCMBRGAYDAMBQGBNDAJZREUYCGBQDKUCAGDA4IZZG643UIRBSATSNIRBSA5RREB2GK43UEBTGS6DUOVZGKMCZGAJQMBZKQZEM4PICAEDAQKUGJDHD2AYBA4BUEAAEQ5IA7ZLMARBS7MN4I76MVZIDZJ3KFJ44RFJWOLZETEJN6563Y3KGYDS6T6AQLA2333YQ6ZZGKPGZPGUOQPQ676QZJV7VT3R4IVORFGZQBIDAQKUGJDHD2BADAIBUQABQIUBCCAFTPIKVMRSZJLP2VLU4DMYB5W4QI35GRU65X3SI2E4S5OERQPGSRABCAWMDHVEQTKY4NVXB6JTPMEH4VPWTNNLL2EYMHYEAFSFRBCLKSSTI";
    const V1_KEY: &str = "GCAYOAQBAAYBGBQHFKDERTR5AIAQMCBKQZEM4PIDAEDQI3JQNMBACAIEEAKF4IPO22WQASLEL3WUCTHH35EOQETB4ZJZMEZHB57UDHCSP3ZDNIKEANBAABEHKAH6K3AEIMX3DPCH7TFOKA6KO2RKPHEJKNTS6JEZCLPXPW6G2RWA4XU7QECYGW666EHWOJSTZWLZVDUD4HX7UGKNP5M64PCFLUJJW";

    #[derive(Debug)]
    struct FixtureCertificate(Arc<CertifiedKey>);

    impl ResolvesServerCert for FixtureCertificate {
        fn resolve(&self, _: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
            Some(self.0.clone())
        }
    }

    #[tokio::test]
    async fn nmdc_accepts_v1_certificate_only_with_valid_handshake_signatures() {
        let temp = tempfile::tempdir().unwrap();
        let tls = TlsMaterial::load_or_generate(temp.path()).unwrap();
        let cert = CertificateDer::from(dc_proto::decode_base32(V1_CERT).unwrap());
        for version in [&rustls::version::TLS12, &rustls::version::TLS13] {
            for (legacy_nmdc, matching_key) in [(false, true), (true, false), (true, true)] {
                let key = if matching_key {
                    dc_proto::decode_base32(V1_KEY).unwrap()
                } else {
                    tls.key_der.clone()
                };
                let signer = rustls::crypto::ring::sign::any_supported_type(&PrivateKeyDer::Pkcs8(
                    PrivatePkcs8KeyDer::from(key),
                ))
                .unwrap();
                let certificate = CertifiedKey::new(vec![cert.clone()], signer);
                let server = ServerConfig::builder_with_protocol_versions(&[version])
                    .with_no_client_auth()
                    .with_cert_resolver(Arc::new(FixtureCertificate(Arc::new(certificate))));
                let (client_io, server_io) = tokio::io::duplex(8192);
                let server = TlsAcceptor::from(Arc::new(server));
                let connector = tls.peer_connector_with_policy(None, legacy_nmdc).unwrap();
                let name = ServerName::try_from("localhost").unwrap();
                let (client, server) =
                    tokio::time::timeout(std::time::Duration::from_secs(3), async {
                        tokio::join!(connector.connect(name, client_io), server.accept(server_io))
                    })
                    .await
                    .unwrap();
                assert_eq!(
                    client.is_ok() && server.is_ok(),
                    legacy_nmdc && matching_key,
                    "version={version:?} legacy={legacy_nmdc} matching={matching_key}",
                );
            }
        }
    }
}
