//! TLS 1.3 with raw Ed25519 public keys (RFC 7250).

use std::sync::Arc;

use rustls::{
    client::{
        danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
        AlwaysResolvesClientRawPublicKeys, Resumption,
    },
    crypto::verify_tls13_signature_with_raw_key,
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime},
    server::{
        danger::{ClientCertVerified, ClientCertVerifier},
        AlwaysResolvesServerRawPublicKeys, NoServerSessionStorage,
    },
    sign::CertifiedKey,
    CertificateError, ClientConfig, DigitallySignedStruct, DistinguishedName, Error, ServerConfig,
    SignatureScheme,
};
use sha2::{Digest, Sha256};

use super::{unavailable, Pin};
use crate::receipt::secret::KeyringItem;
use crate::tls_provider::ring_provider;
use chobiyori_core::error::AppResult;

const IDENTITY: KeyringItem<'static> = KeyringItem("lan-handoff-identity-v1");

pub fn identity() -> AppResult<Arc<CertifiedKey>> {
    let pkcs8 = match IDENTITY.get_bytes()? {
        Some(saved) => saved,
        None => {
            let generated = generate()?;
            IDENTITY.set_bytes(&generated)?;
            generated
        }
    };
    key(pkcs8)
}

pub(super) fn generate() -> AppResult<Vec<u8>> {
    Ok(
        ring::signature::Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new())
            .map_err(|_| unavailable())?
            .as_ref()
            .to_vec(),
    )
}

pub(super) fn key(pkcs8: Vec<u8>) -> AppResult<Arc<CertifiedKey>> {
    let signer = ring_provider()
        .key_provider
        .load_private_key(PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(pkcs8)))
        .map_err(|_| unavailable())?;
    let spki = signer.public_key().ok_or_else(unavailable)?;
    let cert = CertificateDer::from(spki.as_ref().to_vec());
    Ok(Arc::new(CertifiedKey::new(vec![cert], signer)))
}

pub fn pin(bytes: &[u8]) -> Pin {
    Sha256::digest(bytes).into()
}

// During pairing the key is provisional, but its handshake signature is always verified.
// A pairing session can only exchange comparison and consent messages.
#[derive(Debug)]
struct VerifyPeer {
    expected: Option<Pin>,
}

impl VerifyPeer {
    fn check(
        &self,
        key: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
    ) -> Result<(), Error> {
        if !intermediates.is_empty()
            || self
                .expected
                .is_some_and(|expected| pin(key.as_ref()) != expected)
        {
            return Err(Error::InvalidCertificate(
                CertificateError::ApplicationVerificationFailure,
            ));
        }
        Ok(())
    }

    fn signature(
        message: &[u8],
        key: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature_with_raw_key(
            message,
            &key.as_ref().into(),
            dss,
            &ring_provider().signature_verification_algorithms,
        )
    }
}

impl ServerCertVerifier for VerifyPeer {
    fn verify_server_cert(
        &self,
        end: &CertificateDer<'_>,
        rest: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        self.check(end, rest)?;
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(Error::General("TLS 1.3 required".into()))
    }
    fn verify_tls13_signature(
        &self,
        msg: &[u8],
        key: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Self::signature(msg, key, dss)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }
    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

impl ClientCertVerifier for VerifyPeer {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }
    fn verify_client_cert(
        &self,
        end: &CertificateDer<'_>,
        rest: &[CertificateDer<'_>],
        _: UnixTime,
    ) -> Result<ClientCertVerified, Error> {
        self.check(end, rest)?;
        Ok(ClientCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(Error::General("TLS 1.3 required".into()))
    }
    fn verify_tls13_signature(
        &self,
        msg: &[u8],
        key: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Self::signature(msg, key, dss)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }
    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

pub fn server(
    key: Arc<CertifiedKey>,
    peer: Option<Pin>,
    alpn: &[u8],
) -> AppResult<Arc<ServerConfig>> {
    let mut config = ServerConfig::builder_with_provider(ring_provider().into())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|_| unavailable())?
        .with_client_cert_verifier(Arc::new(VerifyPeer { expected: peer }))
        .with_cert_resolver(Arc::new(AlwaysResolvesServerRawPublicKeys::new(key)));
    config.alpn_protocols = vec![alpn.to_vec()];
    config.session_storage = Arc::new(NoServerSessionStorage {});
    config.send_tls13_tickets = 0;
    Ok(Arc::new(config))
}

pub fn client(
    key: Arc<CertifiedKey>,
    peer: Option<Pin>,
    alpn: &[u8],
) -> AppResult<Arc<ClientConfig>> {
    let mut config = ClientConfig::builder_with_provider(ring_provider().into())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|_| unavailable())?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(VerifyPeer { expected: peer }))
        .with_client_cert_resolver(Arc::new(AlwaysResolvesClientRawPublicKeys::new(key)));
    config.alpn_protocols = vec![alpn.to_vec()];
    config.resumption = Resumption::disabled();
    Ok(Arc::new(config))
}
