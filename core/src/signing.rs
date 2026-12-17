use std::collections::BTreeMap;

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use rand_core::OsRng;
use serde::{Deserialize, Serialize};

use crate::error::{CoreError, ErrorCode};
use crate::manifest::{validate_manifest, BundleManifest, TargetSpec, ValidatedManifest};

/// Signed bundle manifest envelope verified identically across direct download,
/// mirror/relay download, cache hit, and offline import.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedBundleEnvelope {
    pub manifest: BundleManifest,
    pub signature_base64: String,
}

/// Keyring of trusted publisher Ed25519 public keys indexed by `key_id`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TrustedKeyRing {
    /// Map of key_id -> base64-encoded 32-byte Ed25519 verifying key.
    pub keys: BTreeMap<String, String>,
}

impl TrustedKeyRing {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert_base64(&mut self, key_id: impl Into<String>, pubkey_b64: impl Into<String>) {
        self.keys.insert(key_id.into(), pubkey_b64.into());
    }

    pub fn get_verifying_key(&self, key_id: &str) -> Result<VerifyingKey, CoreError> {
        let b64 = self.keys.get(key_id).ok_or_else(|| {
            CoreError::with_field(
                ErrorCode::UnknownKeyId,
                "key_id",
                format!("不受信任的发布密钥标识: {key_id}"),
            )
        })?;
        let raw = BASE64_STANDARD.decode(b64.trim()).map_err(|e| {
            CoreError::with_field(
                ErrorCode::SignatureInvalid,
                "key_id",
                format!("公钥编码损坏: {e}"),
            )
        })?;
        let bytes: [u8; 32] = raw.try_into().map_err(|_| {
            CoreError::with_field(
                ErrorCode::SignatureInvalid,
                "key_id",
                "Ed25519 公钥长度必须为 32 字节",
            )
        })?;
        VerifyingKey::from_bytes(&bytes).map_err(|e| {
            CoreError::with_field(
                ErrorCode::SignatureInvalid,
                "key_id",
                format!("无效的 Ed25519 公钥: {e}"),
            )
        })
    }
}

/// Ephemeral keypair representation for test/dev bundle signing tools.
/// Production keys must NEVER be stored in the repository or embedded in tests.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeyPairExport {
    pub key_id: String,
    pub public_key_base64: String,
    pub secret_key_base64: String,
}

pub fn generate_ed25519_keypair(key_id: impl Into<String>) -> KeyPairExport {
    let signing = SigningKey::generate(&mut OsRng);
    let verifying = signing.verifying_key();
    KeyPairExport {
        key_id: key_id.into(),
        public_key_base64: BASE64_STANDARD.encode(verifying.to_bytes()),
        secret_key_base64: BASE64_STANDARD.encode(signing.to_bytes()),
    }
}

pub fn sign_manifest_with_secret_b64(
    manifest: &BundleManifest,
    secret_key_b64: &str,
) -> Result<SignedBundleEnvelope, CoreError> {
    let target = TargetSpec {
        platform: manifest.platform,
        arch: manifest.arch,
        node_version: manifest.node_version.clone(),
    };
    let validated = validate_manifest(manifest, &target)?;
    let raw_secret = BASE64_STANDARD.decode(secret_key_b64.trim()).map_err(|e| {
        CoreError::new(
            ErrorCode::SignatureInvalid,
            format!("私钥 Base64 解码失败: {e}"),
        )
    })?;
    let secret_bytes: [u8; 32] = raw_secret.try_into().map_err(|_| {
        CoreError::new(
            ErrorCode::SignatureInvalid,
            "Ed25519 私钥长度必须为 32 字节",
        )
    })?;
    let signing = SigningKey::from_bytes(&secret_bytes);
    let payload = manifest.canonical_signing_payload(&validated.normalized_entry);
    let sig: Signature = signing.sign(payload.as_bytes());
    Ok(SignedBundleEnvelope {
        manifest: manifest.clone(),
        signature_base64: BASE64_STANDARD.encode(sig.to_bytes()),
    })
}

/// Validates manifest fields, target/runtime compatibility, AND Ed25519 signature.
pub fn verify_signed_envelope(
    envelope: &SignedBundleEnvelope,
    expected_target: &TargetSpec,
    keyring: &TrustedKeyRing,
) -> Result<ValidatedManifest, CoreError> {
    let validated = validate_manifest(&envelope.manifest, expected_target)?;
    let verifying_key = keyring.get_verifying_key(&envelope.manifest.key_id)?;

    let raw_sig = BASE64_STANDARD
        .decode(envelope.signature_base64.trim())
        .map_err(|e| {
            CoreError::with_field(
                ErrorCode::SignatureInvalid,
                "signature_base64",
                format!("签名 Base64 解码失败: {e}"),
            )
        })?;
    let sig_bytes: [u8; 64] = raw_sig.try_into().map_err(|_| {
        CoreError::with_field(
            ErrorCode::SignatureInvalid,
            "signature_base64",
            "Ed25519 签名长度必须为 64 字节",
        )
    })?;
    let signature = Signature::from_bytes(&sig_bytes);
    let payload = envelope
        .manifest
        .canonical_signing_payload(&validated.normalized_entry);

    verifying_key
        .verify(payload.as_bytes(), &signature)
        .map_err(|_| {
            CoreError::with_field(
                ErrorCode::SignatureInvalid,
                "signature_base64",
                "清单 Ed25519 签名校验失败：发布方不匹配或内容已被篡改",
            )
        })?;

    Ok(validated)
}
