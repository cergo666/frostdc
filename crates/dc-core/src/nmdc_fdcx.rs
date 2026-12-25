use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FdcxWallet {
    pub address: String,
    pub keyprint: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FdcxHubWallet {
    pub address: String,
    pub minimum_tip: u64,
    pub pinned_hub: bool,
    pub payer_tag: String,
}

pub(crate) fn address_network(address: &str) -> Option<bech32::Hrp> {
    if address.len() > 90
        || !address
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
    {
        return None;
    }
    let (hrp, _) = bech32::decode(address).ok()?;
    matches!(hrp.as_str(), "fdcx" | "tfdcx" | "rfdcx").then_some(hrp)
}

pub(crate) fn validate_keyprint(keyprint: &str) -> bool {
    let Some(encoded) = keyprint.strip_prefix("SHA256/") else {
        return false;
    };
    encoded.len() == 52
        && dc_proto::decode_base32(encoded)
            .is_ok_and(|bytes| bytes.len() == 32 && dc_proto::encode_base32(&bytes) == encoded)
}

pub(crate) fn parse_wallet(address: &str, keyprint: &str, own: &str) -> Option<FdcxWallet> {
    if address_network(address)? != address_network(own)? || !validate_keyprint(keyprint) {
        return None;
    }
    Some(FdcxWallet {
        address: address.to_owned(),
        keyprint: keyprint.to_owned(),
    })
}

pub(crate) fn tip_tag(hub_name: &[u8], nick: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let name = &hub_name[..hub_name.len().min(1024)];
    let name = if name.starts_with(b" - ") {
        name
    } else {
        &name[..name
            .windows(3)
            .position(|part| part == b" - ")
            .unwrap_or(name.len())]
    };
    let mut digest = Sha256::new();
    digest.update(name);
    digest.update([0]);
    digest.update(nick);
    b"feardc:"
        .iter()
        .chain(digest.finalize()[..16].iter())
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub(crate) fn valid_txid(txid: &str) -> bool {
    txid.len() == 64
        && txid
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

pub(crate) fn relay_endpoint(value: &str) -> Option<dc_proto::HubUrl> {
    let endpoint = dc_proto::HubUrl::parse(value).ok()?;
    (endpoint.protocol == dc_proto::HubProtocol::Nmdcs
        && endpoint.keyprint.as_deref().is_some_and(validate_keyprint))
    .then_some(endpoint)
}

pub(crate) fn relay_token(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

pub(crate) struct RelayRequest {
    pub endpoint: dc_proto::HubUrl,
    pub token: String,
    pub nick: String,
    pub peer: String,
    pub address: String,
    pub expected: FdcxWallet,
    pub encoding: dc_proto::NmdcEncoding,
    pub tls: crate::tls::TlsMaterial,
    pub checking: bool,
}

impl RelayRequest {
    pub(crate) async fn exchange(self) -> Result<(), crate::CoreError> {
        use tokio::io::AsyncWriteExt;
        const MAX: usize = 8192;
        const LOCK: &[u8] = b"EXTENDEDPROTOCOLABCABCABCABCABCABC";
        let result = tokio::time::timeout(std::time::Duration::from_secs(12), async {
            let socket = tokio::net::TcpStream::connect(self.endpoint.socket_addr_str()).await?;
            let name = rustls::pki_types::ServerName::try_from(self.endpoint.host.clone())
                .map_err(|_| error("Некорректное имя ретранслятора FDCX"))?;
            let mut socket = self
                .tls
                .connector(self.endpoint.keyprint.clone())?
                .connect(name, socket)
                .await?;
            socket
                .write_all(format!("$FDCXR {}|", self.token).as_bytes())
                .await?;
            if crate::transfer::read_frame(&mut socket, b'|', MAX).await? != b"$FDCXR" {
                return Err(error("Ретранслятор FDCX не подтвердил соединение"));
            }
            let greeting = self.encoding.encode(&format!(
                "$MyNick {}|$Lock EXTENDEDPROTOCOLABCABCABCABCABCABC Pk=FrostDC|",
                self.nick
            ));
            if self.checking {
                socket.write_all(&greeting).await?;
            }
            let nick = crate::transfer::read_frame(&mut socket, b'|', MAX).await?;
            let lock = crate::transfer::read_frame(&mut socket, b'|', MAX).await?;
            if !matches!(dc_proto::NmdcCommand::parse_bytes(&nick, &self.encoding),
                dc_proto::NmdcCommand::MyNick(nick) if nick == self.peer)
            {
                return Err(error("Ретранслятор FDCX подключил другого участника"));
            }
            let dc_proto::NmdcCommand::Lock { lock, .. } =
                dc_proto::NmdcCommand::parse_bytes(&lock, &self.encoding)
            else {
                return Err(error("Неверное рукопожатие через ретранслятор FDCX"));
            };
            if !self.checking {
                socket.write_all(&greeting).await?;
            }
            let direction = if self.checking { "Download" } else { "Upload" };
            let mut features =
                format!("$Supports FDCX|$Direction {direction} 12345|$Key ").into_bytes();
            features.extend_from_slice(&dc_proto::lock_to_key(&lock));
            features.push(b'|');
            socket.write_all(&features).await?;
            let mut supported = false;
            for _ in 0..10 {
                let frame = crate::transfer::read_frame(&mut socket, b'|', MAX).await?;
                if frame.starts_with(b"$Supports ") {
                    supported |= frame
                        .split(|&byte| byte == b' ')
                        .any(|feature| feature == b"FDCX");
                }
                if let Some(key) = frame.strip_prefix(b"$Key ") {
                    if !supported || key != dc_proto::lock_to_key(LOCK) {
                        return Err(error("Участник не согласовал проверку FDCX"));
                    }
                    socket.write_all(self.signed_address()?.as_bytes()).await?;
                    let frame = crate::transfer::read_frame(&mut socket, b'|', MAX).await?;
                    let answer = std::str::from_utf8(&frame)
                        .map_err(|_| error("Некорректный ответ FDCX"))?;
                    return self.verify_answer(answer);
                }
            }
            Err(error("Участник не показал адрес FDCX"))
        })
        .await;
        result.map_err(|_| error("Ретранслятор FDCX не ответил вовремя"))?
    }

    fn signed_address(&self) -> Result<String, crate::CoreError> {
        use base64::Engine;
        let key = rustls::pki_types::PrivatePkcs8KeyDer::from(self.tls.key_der.clone());
        let signer = rustls::crypto::ring::sign::any_supported_type(&key.into())
            .map_err(|error| crate::CoreError::Tls(error.to_string()))?;
        let signer = signer
            .choose_scheme(&[
                rustls::SignatureScheme::ECDSA_NISTP256_SHA256,
                rustls::SignatureScheme::RSA_PKCS1_SHA256,
            ])
            .ok_or_else(|| error("Ключ FrostDC не подходит для подписи FDCX"))?;
        let message = relay_transcript(
            &self.token,
            &self.encoding.encode(&self.nick),
            &self.address,
        );
        let signature = signer
            .sign(&message)
            .map_err(|error| crate::CoreError::Tls(error.to_string()))?;
        let base64 = base64::engine::general_purpose::STANDARD;
        Ok(format!(
            "$FDCX {} {} {}|",
            self.address,
            base64.encode(&self.tls.cert_der),
            base64.encode(signature)
        ))
    }

    fn verify_answer(&self, answer: &str) -> Result<(), crate::CoreError> {
        use base64::Engine;
        use x509_parser::prelude::{FromDer, X509Certificate};
        let rejected = || error("Адрес, сертификат или подпись участника FDCX не подтверждены");
        let mut fields = answer
            .strip_prefix("$FDCX ")
            .ok_or_else(rejected)?
            .split_ascii_whitespace();
        let base64 = base64::engine::general_purpose::STANDARD;
        let address = fields.next().ok_or_else(rejected)?;
        let certificate = base64
            .decode(fields.next().ok_or_else(rejected)?)
            .map_err(|_| rejected())?;
        let signature = base64
            .decode(fields.next().ok_or_else(rejected)?)
            .map_err(|_| rejected())?;
        if address != self.expected.address
            || fields.next().is_some()
            || !dc_proto::verify_keyprint(&certificate, &self.expected.keyprint)
        {
            return Err(rejected());
        }
        let (remaining, certificate) =
            X509Certificate::from_der(&certificate).map_err(|_| rejected())?;
        if !remaining.is_empty() {
            return Err(rejected());
        }
        let public_key =
            rustls::pki_types::SubjectPublicKeyInfoDer::from(certificate.public_key().raw);
        let key = webpki::RawPublicKeyEntity::try_from(&public_key).map_err(|_| rejected())?;
        let message = relay_transcript(&self.token, &self.encoding.encode(&self.peer), address);
        let algorithms =
            rustls::crypto::aws_lc_rs::default_provider().signature_verification_algorithms;
        if !algorithms
            .mapping
            .iter()
            .filter(|(scheme, _)| {
                matches!(
                    scheme,
                    rustls::SignatureScheme::ECDSA_NISTP256_SHA256
                        | rustls::SignatureScheme::RSA_PKCS1_SHA256
                        | rustls::SignatureScheme::RSA_PSS_SHA256
                )
            })
            .flat_map(|(_, algorithms)| algorithms.iter())
            .any(|algorithm| {
                key.verify_signature(*algorithm, &message, &signature)
                    .is_ok()
            })
        {
            return Err(rejected());
        }
        Ok(())
    }
}

fn relay_transcript(token: &str, nick: &[u8], address: &str) -> Vec<u8> {
    let mut message = format!("FDCX relay|{token}|").into_bytes();
    message.extend_from_slice(nick);
    message.push(b'|');
    message.extend_from_slice(address.as_bytes());
    message
}

fn error(message: &str) -> crate::CoreError {
    crate::CoreError::Transfer(message.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checks_the_checksum_network_and_canonical_keyprint() {
        let address = "fdcx1qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq98qp4q";
        let pin = dc_proto::compute_keyprint(b"fixture");
        assert_eq!(parse_wallet(address, &pin, address).unwrap().keyprint, pin);
        assert!(parse_wallet(&address.replace("qp4q", "qp4p"), &pin, address).is_none());
        assert!(parse_wallet(address, &pin.to_ascii_lowercase(), address).is_none());
        let testnet =
            bech32::encode::<bech32::Bech32m>(bech32::Hrp::parse("tfdcx").unwrap(), &[0; 20])
                .unwrap();
        assert!(parse_wallet(&testnet, &pin, address).is_none());
    }

    #[test]
    fn relay_signature_is_bound_to_the_token_and_nick() {
        let temp = tempfile::tempdir().unwrap();
        let tls = crate::tls::TlsMaterial::load_or_generate(temp.path()).unwrap();
        let address = "fdcx1qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq98qp4q".to_owned();
        let keyprint = tls.keyprint.clone();
        let token = "0123456789abcdef0123456789abcdef".to_owned();
        let mut request = RelayRequest {
            endpoint: dc_proto::HubUrl::parse("nmdcs://localhost:411").unwrap(),
            token,
            nick: "Алиса".into(),
            peer: "Алиса".into(),
            address: address.clone(),
            expected: FdcxWallet { address, keyprint },
            encoding: dc_proto::NmdcEncoding::from_label("windows-1251"),
            tls,
            checking: true,
        };
        let signed = request.signed_address().unwrap();
        let signed = signed.trim_end_matches('|');
        request.verify_answer(signed).unwrap();
        request.token.replace_range(0..1, "f");
        assert!(request.verify_answer(signed).is_err());
        request.token.replace_range(0..1, "0");
        request.peer = "Боб".into();
        assert!(request.verify_answer(signed).is_err());
    }
}
