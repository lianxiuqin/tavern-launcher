use std::collections::{BTreeMap, BTreeSet};

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use rand_core::{OsRng, RngCore};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{CoreError, ErrorCode};
use crate::state::DeviceRole;

pub const PAIRING_PROTOCOL_VERSION: u32 = 1;

fn random_b64(len: usize) -> String {
    let mut buf = vec![0u8; len];
    OsRng.fill_bytes(&mut buf);
    BASE64_STANDARD.encode(buf)
}

fn random_hex(len: usize) -> String {
    let mut buf = vec![0u8; len];
    OsRng.fill_bytes(&mut buf);
    hex::encode(buf)
}

pub fn pubkey_fingerprint(pubkey_b64: &str) -> String {
    let mut h = Sha256::new();
    h.update(pubkey_b64.as_bytes());
    hex::encode(h.finalize())[..16].to_string()
}

/// Persistent desktop host cryptographic identity (distinct even if two PCs share the same display name).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostIdentity {
    pub host_id: String,
    pub host_name: String,
    pub public_key_base64: String,
    pub secret_key_base64: String,
    pub fingerprint: String,
}

impl HostIdentity {
    pub fn generate(host_name: impl Into<String>) -> Self {
        let signing = SigningKey::generate(&mut OsRng);
        let pub_b64 = BASE64_STANDARD.encode(signing.verifying_key().to_bytes());
        let sec_b64 = BASE64_STANDARD.encode(signing.to_bytes());
        let fp = pubkey_fingerprint(&pub_b64);
        Self {
            host_id: format!("host-{fp}"),
            host_name: host_name.into(),
            public_key_base64: pub_b64,
            secret_key_base64: sec_b64,
            fingerprint: fp,
        }
    }
}

/// Short-lived one-time QR invitation displayed on desktop.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairingInvitation {
    pub protocol_version: u32,
    pub invite_id: String,
    pub host_id: String,
    pub host_name: String,
    pub host_public_key_base64: String,
    pub host_fingerprint: String,
    pub lan_addr: String,
    pub one_time_secret_base64: String,
    pub expires_at_unix: u64,
    #[serde(default)]
    pub consumed: bool,
}

/// Signed pairing claim submitted by Android APK after scanning QR.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairingClaim {
    pub protocol_version: u32,
    pub invite_id: String,
    pub device_id: String,
    pub device_name: String,
    pub device_public_key_base64: String,
    pub proof_signature_base64: String,
}

/// Paired device record persisted on desktop daemon (private key stays strictly on Android APK).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedDevice {
    pub device_id: String,
    pub device_name: String,
    pub device_public_key_base64: String,
    pub fingerprint: String,
    pub role: DeviceRole,
    pub allowed_env_ids: BTreeSet<String>,
    pub revoked: bool,
    pub paired_at_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthChallenge {
    pub challenge_id: String,
    pub host_id: String,
    pub device_id: String,
    pub nonce_base64: String,
    pub expires_at_unix: u64,
    pub consumed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChallengeResponse {
    pub challenge_id: String,
    pub device_id: String,
    pub signature_base64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveSession {
    pub session_token: String,
    pub device_id: String,
    pub role: DeviceRole,
    pub issued_at_unix: u64,
    pub expires_at_unix: u64,
}

/// Actions evaluated against the S10/S11 permission matrix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteAction {
    ViewEnvironment,
    EnterTavern,
    CreateEnvironment,
    StartStopEnvironment,
    ViewAdminLogs,
    EditEnvironmentConfig,
    UpdateOrBackup,
    DeleteEnvironment,
    OverwriteRestore,
    ManageDeviceAuth,
    GrantAdminRole,
    GlobalExit,
}

impl RemoteAction {
    /// Decision #30: High-impact admin actions require explicit single confirmation on initiator.
    pub fn requires_initiator_confirmation(self) -> bool {
        matches!(
            self,
            Self::DeleteEnvironment
                | Self::OverwriteRestore
                | Self::GrantAdminRole
                | Self::GlobalExit
        )
    }
}

/// Saved host record stored on Android APK for multi-PC grouping & identity pinning.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedDesktopHost {
    pub host_id: String,
    pub host_name: String,
    pub pinned_public_key_base64: String,
    pub last_known_addr: String,
}

/// Verifies that a discovered or manually entered desktop endpoint still matches
/// the pinned cryptographic identity (rejects MITM / identity replacement on IP reuse).
pub fn verify_host_identity_pin(
    saved: &SavedDesktopHost,
    observed_host_id: &str,
    observed_pubkey_b64: &str,
) -> Result<(), CoreError> {
    if saved.host_id != observed_host_id || saved.pinned_public_key_base64 != observed_pubkey_b64 {
        return Err(CoreError::new(
            ErrorCode::HostIdentityChanged,
            format!(
                "目标电脑身份与已配对公钥不匹配（主机 {}），拒绝自动重连，请核实后重新配对",
                saved.host_name
            ),
        ));
    }
    Ok(())
}

/// Builds a client pairing proof signed by the Android device's private Ed25519 key.
pub fn create_pairing_claim(
    invite: &PairingInvitation,
    device_id: impl Into<String>,
    device_name: impl Into<String>,
    device_secret_b64: &str,
) -> Result<PairingClaim, CoreError> {
    let device_id = device_id.into();
    let signing = decode_signing_key(device_secret_b64)?;
    let device_pub_b64 = BASE64_STANDARD.encode(signing.verifying_key().to_bytes());
    let payload = pairing_claim_payload(
        invite.protocol_version,
        &invite.invite_id,
        &invite.host_id,
        &device_id,
        &invite.one_time_secret_base64,
    );
    let sig = signing.sign(payload.as_bytes());
    Ok(PairingClaim {
        protocol_version: invite.protocol_version,
        invite_id: invite.invite_id.clone(),
        device_id,
        device_name: device_name.into(),
        device_public_key_base64: device_pub_b64,
        proof_signature_base64: BASE64_STANDARD.encode(sig.to_bytes()),
    })
}

/// Signs an authentication challenge using the Android device's private Ed25519 key.
pub fn sign_auth_challenge(
    challenge: &AuthChallenge,
    device_secret_b64: &str,
) -> Result<ChallengeResponse, CoreError> {
    let signing = decode_signing_key(device_secret_b64)?;
    let payload = challenge_payload(
        &challenge.challenge_id,
        &challenge.host_id,
        &challenge.device_id,
        &challenge.nonce_base64,
    );
    let sig = signing.sign(payload.as_bytes());
    Ok(ChallengeResponse {
        challenge_id: challenge.challenge_id.clone(),
        device_id: challenge.device_id.clone(),
        signature_base64: BASE64_STANDARD.encode(sig.to_bytes()),
    })
}

/// Desktop-side pairing, challenge authentication, session tracking, and permission manager.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairingManager {
    pub host: HostIdentity,
    pub invites: BTreeMap<String, PairingInvitation>,
    pub devices: BTreeMap<String, PairedDevice>,
    pub challenges: BTreeMap<String, AuthChallenge>,
    pub sessions: BTreeMap<String, ActiveSession>,
}

impl PairingManager {
    pub fn new(host: HostIdentity) -> Self {
        Self {
            host,
            invites: BTreeMap::new(),
            devices: BTreeMap::new(),
            challenges: BTreeMap::new(),
            sessions: BTreeMap::new(),
        }
    }

    pub fn create_invitation(
        &mut self,
        lan_addr: impl Into<String>,
        now_unix: u64,
        ttl_secs: u64,
    ) -> PairingInvitation {
        let invite = PairingInvitation {
            protocol_version: PAIRING_PROTOCOL_VERSION,
            invite_id: format!("inv-{}", random_hex(8)),
            host_id: self.host.host_id.clone(),
            host_name: self.host.host_name.clone(),
            host_public_key_base64: self.host.public_key_base64.clone(),
            host_fingerprint: self.host.fingerprint.clone(),
            lan_addr: lan_addr.into(),
            one_time_secret_base64: random_b64(24),
            expires_at_unix: now_unix.saturating_add(ttl_secs),
            consumed: false,
        };
        self.invites
            .insert(invite.invite_id.clone(), invite.clone());
        invite
    }

    /// Completes pairing after desktop user confirms device identity and role.
    /// Decision #26: `grant_admin` MUST default to `false` on desktop UI.
    pub fn confirm_pairing(
        &mut self,
        claim: &PairingClaim,
        grant_admin: bool,
        initial_allowed_envs: BTreeSet<String>,
        now_unix: u64,
    ) -> Result<PairedDevice, CoreError> {
        let invite = self
            .invites
            .get_mut(&claim.invite_id)
            .ok_or_else(|| CoreError::new(ErrorCode::PairingInviteExpired, "配对邀请不存在"))?;
        if invite.consumed {
            return Err(CoreError::new(
                ErrorCode::PairingInviteUsed,
                "一次性配对邀请已被使用，请重新生成二维码",
            ));
        }
        if now_unix > invite.expires_at_unix {
            return Err(CoreError::new(
                ErrorCode::PairingInviteExpired,
                "配对二维码已过期，请重新生成",
            ));
        }

        let verifying = decode_verifying_key(&claim.device_public_key_base64)?;
        let sig = decode_signature(&claim.proof_signature_base64)?;
        let payload = pairing_claim_payload(
            invite.protocol_version,
            &invite.invite_id,
            &invite.host_id,
            &claim.device_id,
            &invite.one_time_secret_base64,
        );
        verifying
            .verify(payload.as_bytes(), &sig)
            .map_err(|_| CoreError::new(ErrorCode::SignatureInvalid, "设备配对签名校验失败"))?;

        invite.consumed = true;
        let device = PairedDevice {
            device_id: claim.device_id.clone(),
            device_name: claim.device_name.clone(),
            device_public_key_base64: claim.device_public_key_base64.clone(),
            fingerprint: pubkey_fingerprint(&claim.device_public_key_base64),
            role: if grant_admin {
                DeviceRole::Admin
            } else {
                DeviceRole::Standard
            },
            allowed_env_ids: initial_allowed_envs,
            revoked: false,
            paired_at_unix: now_unix,
        };
        self.devices
            .insert(device.device_id.clone(), device.clone());
        Ok(device)
    }

    pub fn issue_challenge(
        &mut self,
        device_id: &str,
        now_unix: u64,
        ttl_secs: u64,
    ) -> Result<AuthChallenge, CoreError> {
        let dev = self
            .devices
            .get(device_id)
            .ok_or_else(|| CoreError::new(ErrorCode::DeviceNotPaired, "设备尚未配对"))?;
        if dev.revoked {
            return Err(CoreError::new(
                ErrorCode::DeviceRevoked,
                "该设备授权已被撤销，拒绝签发挑战",
            ));
        }
        let ch = AuthChallenge {
            challenge_id: format!("ch-{}", random_hex(8)),
            host_id: self.host.host_id.clone(),
            device_id: device_id.to_string(),
            nonce_base64: random_b64(32),
            expires_at_unix: now_unix.saturating_add(ttl_secs),
            consumed: false,
        };
        self.challenges.insert(ch.challenge_id.clone(), ch.clone());
        Ok(ch)
    }

    pub fn verify_challenge(
        &mut self,
        resp: &ChallengeResponse,
        now_unix: u64,
        session_ttl_secs: u64,
    ) -> Result<ActiveSession, CoreError> {
        let ch = self
            .challenges
            .get_mut(&resp.challenge_id)
            .ok_or_else(|| CoreError::new(ErrorCode::ChallengeExpired, "认证挑战不存在"))?;
        if ch.consumed {
            return Err(CoreError::new(
                ErrorCode::ChallengeReused,
                "认证挑战已被使用，禁止重放",
            ));
        }
        if now_unix > ch.expires_at_unix {
            return Err(CoreError::new(
                ErrorCode::ChallengeExpired,
                "认证挑战已过期，请重新发起重连认证",
            ));
        }
        if ch.device_id != resp.device_id {
            return Err(CoreError::new(
                ErrorCode::PermissionDenied,
                "挑战与设备身份不匹配",
            ));
        }

        let dev = self
            .devices
            .get(&resp.device_id)
            .ok_or_else(|| CoreError::new(ErrorCode::DeviceNotPaired, "设备尚未配对"))?;
        if dev.revoked {
            return Err(CoreError::new(ErrorCode::DeviceRevoked, "设备已被撤销授权"));
        }

        let verifying = decode_verifying_key(&dev.device_public_key_base64)?;
        let sig = decode_signature(&resp.signature_base64)?;
        let payload = challenge_payload(
            &ch.challenge_id,
            &ch.host_id,
            &ch.device_id,
            &ch.nonce_base64,
        );
        verifying
            .verify(payload.as_bytes(), &sig)
            .map_err(|_| CoreError::new(ErrorCode::SignatureInvalid, "设备挑战签名无效"))?;

        ch.consumed = true;
        let session = ActiveSession {
            session_token: random_hex(32),
            device_id: dev.device_id.clone(),
            role: dev.role,
            issued_at_unix: now_unix,
            expires_at_unix: now_unix.saturating_add(session_ttl_secs),
        };
        self.sessions
            .insert(session.session_token.clone(), session.clone());
        Ok(session)
    }

    /// Grants an already-paired standard device access to another environment without re-pairing (Decision #18/A05.18).
    pub fn grant_env_access(&mut self, device_id: &str, env_id: &str) -> Result<(), CoreError> {
        let dev = self
            .devices
            .get_mut(device_id)
            .ok_or_else(|| CoreError::new(ErrorCode::DeviceNotPaired, "设备尚未配对"))?;
        if dev.revoked {
            return Err(CoreError::new(ErrorCode::DeviceRevoked, "设备已被撤销"));
        }
        dev.allowed_env_ids.insert(env_id.to_string());
        Ok(())
    }

    /// Revokes access to a single environment immediately while keeping other environments active.
    pub fn revoke_env_access(&mut self, device_id: &str, env_id: &str) -> Result<(), CoreError> {
        let dev = self
            .devices
            .get_mut(device_id)
            .ok_or_else(|| CoreError::new(ErrorCode::DeviceNotPaired, "设备尚未配对"))?;
        dev.allowed_env_ids.remove(env_id);
        Ok(())
    }

    /// Unpairs/revokes a lost or untrusted device immediately, dropping ALL of its sessions
    /// while preserving all other devices' sessions and permissions (Decision #31).
    pub fn unpair_device(&mut self, device_id: &str) -> Result<usize, CoreError> {
        let dev = self
            .devices
            .get_mut(device_id)
            .ok_or_else(|| CoreError::new(ErrorCode::DeviceNotPaired, "设备尚未配对"))?;
        dev.revoked = true;
        dev.allowed_env_ids.clear();
        let before = self.sessions.len();
        self.sessions.retain(|_, s| s.device_id != device_id);
        Ok(before - self.sessions.len())
    }

    /// Decision #29: Before re-enabling LAN sharing on an environment, returns the list
    /// of paired non-revoked devices whose access will automatically be restored.
    pub fn preview_restored_devices_for_env(&self, env_id: &str) -> Vec<String> {
        self.devices
            .values()
            .filter(|d| {
                !d.revoked && (d.role == DeviceRole::Admin || d.allowed_env_ids.contains(env_id))
            })
            .map(|d| format!("{} ({:?})", d.device_name, d.role))
            .collect()
    }

    /// Evaluates every remote HTTP/WebSocket/Management request against live device auth,
    /// role matrix, and per-environment LAN sharing status.
    pub fn authorize(
        &self,
        session_token: &str,
        action: RemoteAction,
        target_env_id: Option<&str>,
        env_lan_shared: bool,
        now_unix: u64,
    ) -> Result<&PairedDevice, CoreError> {
        let session = self
            .sessions
            .get(session_token)
            .ok_or_else(|| CoreError::new(ErrorCode::DeviceNotPaired, "会话无效或已失效"))?;
        if now_unix > session.expires_at_unix {
            return Err(CoreError::new(ErrorCode::ChallengeExpired, "会话已过期"));
        }
        let dev = self
            .devices
            .get(&session.device_id)
            .ok_or_else(|| CoreError::new(ErrorCode::DeviceNotPaired, "设备记录不存在"))?;
        if dev.revoked {
            return Err(CoreError::new(
                ErrorCode::DeviceRevoked,
                "设备授权已撤销，连接已断开",
            ));
        }

        match dev.role {
            DeviceRole::Admin => {
                // Admin can manage ALL environments (even unshared); entering tavern still respects LAN share toggle.
                if action == RemoteAction::EnterTavern && !env_lan_shared {
                    return Err(CoreError::new(
                        ErrorCode::LanSharingDisabled,
                        "该环境未开启局域网共享（管理员可先在管理页开启共享）",
                    ));
                }
                Ok(dev)
            }
            DeviceRole::Standard => match action {
                RemoteAction::ViewEnvironment | RemoteAction::EnterTavern => {
                    if !env_lan_shared {
                        return Err(CoreError::new(
                            ErrorCode::LanSharingDisabled,
                            "该环境已关闭局域网共享，远程访问已立即断开",
                        ));
                    }
                    let env_id = target_env_id.ok_or_else(|| {
                        CoreError::new(ErrorCode::EnvironmentNotFound, "缺少目标环境 ID")
                    })?;
                    if !dev.allowed_env_ids.contains(env_id) {
                        return Err(CoreError::new(
                            ErrorCode::PermissionDenied,
                            "当前普通设备未获准访问该环境",
                        ));
                    }
                    Ok(dev)
                }
                _ => Err(CoreError::new(
                    ErrorCode::PermissionDenied,
                    "普通设备无权执行启动器管理操作",
                )),
            },
        }
    }
}

fn pairing_claim_payload(
    proto: u32,
    invite_id: &str,
    host_id: &str,
    device_id: &str,
    secret_b64: &str,
) -> String {
    format!("tavern-pair-v{proto}\n{invite_id}\n{host_id}\n{device_id}\n{secret_b64}\n")
}

fn challenge_payload(
    challenge_id: &str,
    host_id: &str,
    device_id: &str,
    nonce_b64: &str,
) -> String {
    format!("tavern-auth-v1\n{challenge_id}\n{host_id}\n{device_id}\n{nonce_b64}\n")
}

fn decode_signing_key(b64: &str) -> Result<SigningKey, CoreError> {
    let raw = BASE64_STANDARD
        .decode(b64.trim())
        .map_err(|e| CoreError::new(ErrorCode::SignatureInvalid, format!("私钥编码错误: {e}")))?;
    let bytes: [u8; 32] = raw
        .try_into()
        .map_err(|_| CoreError::new(ErrorCode::SignatureInvalid, "Ed25519 私钥必须为 32 字节"))?;
    Ok(SigningKey::from_bytes(&bytes))
}

fn decode_verifying_key(b64: &str) -> Result<VerifyingKey, CoreError> {
    let raw = BASE64_STANDARD
        .decode(b64.trim())
        .map_err(|e| CoreError::new(ErrorCode::SignatureInvalid, format!("公钥编码错误: {e}")))?;
    let bytes: [u8; 32] = raw
        .try_into()
        .map_err(|_| CoreError::new(ErrorCode::SignatureInvalid, "Ed25519 公钥必须为 32 字节"))?;
    VerifyingKey::from_bytes(&bytes)
        .map_err(|e| CoreError::new(ErrorCode::SignatureInvalid, format!("无效公钥: {e}")))
}

fn decode_signature(b64: &str) -> Result<Signature, CoreError> {
    let raw = BASE64_STANDARD
        .decode(b64.trim())
        .map_err(|e| CoreError::new(ErrorCode::SignatureInvalid, format!("签名编码错误: {e}")))?;
    let bytes: [u8; 64] = raw
        .try_into()
        .map_err(|_| CoreError::new(ErrorCode::SignatureInvalid, "Ed25519 签名必须为 64 字节"))?;
    Ok(Signature::from_bytes(&bytes))
}
