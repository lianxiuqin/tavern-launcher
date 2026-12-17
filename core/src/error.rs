use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Stable machine-readable error codes shared across Windows x64 and Android ARM64.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCode {
    InvalidJson,
    MissingConfig,
    UnsupportedFormatVersion,
    UnsupportedApp,
    UnsupportedVariant,
    UnsupportedStVersion,
    InvalidBuildNumber,
    PlatformMismatch,
    ArchMismatch,
    NodeVersionMismatch,
    InvalidEntryPath,
    InvalidSize,
    InvalidDigest,
    UnsupportedSignatureAlgorithm,
    EmptyKeyId,
    UnknownKeyId,
    SignatureInvalid,
    ArchiveCorrupted,
    FilesDigestMismatch,
    InsufficientSpace,
    TargetAlreadyExists,
    RuntimeDamaged,
    IoError,
    PathEmpty,
    PathAbsolute,
    PathTraversal,
    PathInvalidChar,
    PathReservedName,
    PathCaseCollision,
    SymlinkEscape,
    ExtractSizeExceeded,
    EnvNotStopped,
    ConflictOperation,
    PortInUse,
    DirectoryConflict,
    GlobalShuttingDown,
    StateCorrupted,
    EnvironmentNotFound,
    InvalidStateTransition,
    PairingInviteExpired,
    PairingInviteUsed,
    HostIdentityChanged,
    DeviceNotPaired,
    DeviceRevoked,
    ChallengeExpired,
    ChallengeReused,
    PermissionDenied,
    LanSharingDisabled,
}

impl ErrorCode {
    pub fn i18n_key(self) -> &'static str {
        match self {
            Self::InvalidJson => "error.manifest.invalid_json",
            Self::MissingConfig => "error.config.missing",
            Self::UnsupportedFormatVersion => "error.manifest.unsupported_format_version",
            Self::UnsupportedApp => "error.manifest.unsupported_app",
            Self::UnsupportedVariant => "error.manifest.unsupported_variant",
            Self::UnsupportedStVersion => "error.manifest.unsupported_st_version",
            Self::InvalidBuildNumber => "error.manifest.invalid_build_number",
            Self::PlatformMismatch => "error.manifest.platform_mismatch",
            Self::ArchMismatch => "error.manifest.arch_mismatch",
            Self::NodeVersionMismatch => "error.manifest.node_version_mismatch",
            Self::InvalidEntryPath => "error.manifest.invalid_entry_path",
            Self::InvalidSize => "error.manifest.invalid_size",
            Self::InvalidDigest => "error.manifest.invalid_digest",
            Self::UnsupportedSignatureAlgorithm => "error.manifest.unsupported_signature_algo",
            Self::EmptyKeyId => "error.manifest.empty_key_id",
            Self::UnknownKeyId => "error.signature.unknown_key_id",
            Self::SignatureInvalid => "error.signature.invalid",
            Self::ArchiveCorrupted => "error.archive.corrupted",
            Self::FilesDigestMismatch => "error.archive.files_digest_mismatch",
            Self::InsufficientSpace => "error.disk.insufficient_space",
            Self::TargetAlreadyExists => "error.install.target_already_exists",
            Self::RuntimeDamaged => "error.runtime.damaged",
            Self::IoError => "error.io.failed",
            Self::PathEmpty => "error.path.empty",
            Self::PathAbsolute => "error.path.absolute",
            Self::PathTraversal => "error.path.traversal",
            Self::PathInvalidChar => "error.path.invalid_char",
            Self::PathReservedName => "error.path.reserved_name",
            Self::PathCaseCollision => "error.path.case_collision",
            Self::SymlinkEscape => "error.path.symlink_escape",
            Self::ExtractSizeExceeded => "error.archive.extract_size_exceeded",
            Self::EnvNotStopped => "error.env.not_stopped",
            Self::ConflictOperation => "error.task.conflict",
            Self::PortInUse => "error.env.port_in_use",
            Self::DirectoryConflict => "error.env.directory_conflict",
            Self::GlobalShuttingDown => "error.system.shutting_down",
            Self::StateCorrupted => "error.state.corrupted",
            Self::EnvironmentNotFound => "error.env.not_found",
            Self::InvalidStateTransition => "error.state.invalid_transition",
            Self::PairingInviteExpired => "error.pairing.invite_expired",
            Self::PairingInviteUsed => "error.pairing.invite_used",
            Self::HostIdentityChanged => "error.pairing.host_identity_changed",
            Self::DeviceNotPaired => "error.pairing.device_not_paired",
            Self::DeviceRevoked => "error.pairing.device_revoked",
            Self::ChallengeExpired => "error.auth.challenge_expired",
            Self::ChallengeReused => "error.auth.challenge_reused",
            Self::PermissionDenied => "error.auth.permission_denied",
            Self::LanSharingDisabled => "error.lan.sharing_disabled",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Error)]
#[error("{message}")]
pub struct CoreError {
    pub code: ErrorCode,
    pub i18n_key: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
}

impl CoreError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            i18n_key: code.i18n_key().to_string(),
            message: message.into(),
            field: None,
        }
    }

    pub fn with_field(
        code: ErrorCode,
        field: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            code,
            i18n_key: code.i18n_key().to_string(),
            message: message.into(),
            field: Some(field.into()),
        }
    }
}

/// Uniform JSON response envelope returned across FFI / JNI / CLI boundaries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiResponse<T> {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<T>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<CoreError>,
}

impl<T> ApiResponse<T> {
    pub fn success(data: T) -> Self {
        Self {
            ok: true,
            data: Some(data),
            error: None,
        }
    }

    pub fn failure(error: CoreError) -> Self {
        Self {
            ok: false,
            data: None,
            error: Some(error),
        }
    }
}
