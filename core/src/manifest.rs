use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{CoreError, ErrorCode};
use crate::path_guard::normalize_relative_path;

/// Fixed constants for Tavern Launcher v1 (per 35 confirmed decisions).
pub const MANIFEST_FORMAT_VERSION: u32 = 1;
pub const SUPPORTED_APP_ID: &str = "sillytavern";
pub const SUPPORTED_VARIANT: &str = "stock";
pub const SUPPORTED_ST_VERSION: &str = "1.19.1";
pub const FIXED_NODE_VERSION: &str = "24.24.0";
pub const SUPPORTED_SIG_ALGO: &str = "ed25519";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TargetPlatform {
    Windows,
    Android,
}

impl TargetPlatform {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Windows => "windows",
            Self::Android => "android",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TargetArch {
    X64,
    Arm64,
}

impl TargetArch {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::X64 => "x64",
            Self::Arm64 => "arm64",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetSpec {
    pub platform: TargetPlatform,
    pub arch: TargetArch,
    pub node_version: String,
}

impl TargetSpec {
    pub fn windows_x64() -> Self {
        Self {
            platform: TargetPlatform::Windows,
            arch: TargetArch::X64,
            node_version: FIXED_NODE_VERSION.to_string(),
        }
    }

    pub fn android_arm64() -> Self {
        Self {
            platform: TargetPlatform::Android,
            arch: TargetArch::Arm64,
            node_version: FIXED_NODE_VERSION.to_string(),
        }
    }
}

/// Bundle manifest schema (S02 / S03).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleManifest {
    pub format_version: u32,
    pub app_id: String,
    pub variant: String,
    pub st_version: String,
    pub build_number: u32,
    pub platform: TargetPlatform,
    pub arch: TargetArch,
    pub node_version: String,
    pub entry: String,
    pub download_size: u64,
    pub extracted_size: u64,
    pub package_bytes: u64,
    pub files_digest_sha256: String,
    pub sha256: String,
    pub signature_algorithm: String,
    pub key_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidatedManifest {
    pub manifest: BundleManifest,
    pub normalized_entry: String,
    pub canonical_payload_sha256: String,
}

fn is_valid_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl BundleManifest {
    /// Deterministic canonical signing payload covering every security-relevant manifest field.
    pub fn canonical_signing_payload(&self, normalized_entry: &str) -> String {
        format!(
            concat!(
                "tavern-launcher-manifest-v1\n",
                "format_version={}\n",
                "app_id={}\n",
                "variant={}\n",
                "st_version={}\n",
                "build_number={}\n",
                "platform={}\n",
                "arch={}\n",
                "node_version={}\n",
                "entry={}\n",
                "download_size={}\n",
                "extracted_size={}\n",
                "package_bytes={}\n",
                "files_digest_sha256={}\n",
                "sha256={}\n",
                "signature_algorithm={}\n",
                "key_id={}\n"
            ),
            self.format_version,
            self.app_id,
            self.variant,
            self.st_version,
            self.build_number,
            self.platform.as_str(),
            self.arch.as_str(),
            self.node_version,
            normalized_entry,
            self.download_size,
            self.extracted_size,
            self.package_bytes,
            self.files_digest_sha256,
            self.sha256,
            self.signature_algorithm,
            self.key_id,
        )
    }
}

/// Validates a manifest JSON string against v1 product rules and the requested target.
pub fn validate_manifest_json(
    raw_json: &str,
    expected_target: &TargetSpec,
) -> Result<ValidatedManifest, CoreError> {
    let cleaned = raw_json.trim_start_matches('\u{feff}');
    if cleaned.trim().is_empty() {
        return Err(CoreError::new(
            ErrorCode::MissingConfig,
            "清单内容为空或配置文件缺失",
        ));
    }

    let manifest: BundleManifest = serde_json::from_str(cleaned)
        .map_err(|e| CoreError::new(ErrorCode::InvalidJson, format!("清单 JSON 解析失败: {e}")))?;

    validate_manifest(&manifest, expected_target)
}

pub fn validate_manifest(
    manifest: &BundleManifest,
    expected_target: &TargetSpec,
) -> Result<ValidatedManifest, CoreError> {
    if manifest.format_version != MANIFEST_FORMAT_VERSION {
        return Err(CoreError::with_field(
            ErrorCode::UnsupportedFormatVersion,
            "format_version",
            format!(
                "不支持的清单格式版本: {}（期望 {}）",
                manifest.format_version, MANIFEST_FORMAT_VERSION
            ),
        ));
    }

    if manifest.app_id != SUPPORTED_APP_ID {
        return Err(CoreError::with_field(
            ErrorCode::UnsupportedApp,
            "app_id",
            format!(
                "首版仅支持原版 SillyTavern ({})，收到: {}",
                SUPPORTED_APP_ID, manifest.app_id
            ),
        ));
    }

    if manifest.variant != SUPPORTED_VARIANT {
        return Err(CoreError::with_field(
            ErrorCode::UnsupportedVariant,
            "variant",
            format!(
                "首版仅支持原版构建 ({})，不支持变体: {}",
                SUPPORTED_VARIANT, manifest.variant
            ),
        ));
    }

    if manifest.st_version != SUPPORTED_ST_VERSION {
        return Err(CoreError::with_field(
            ErrorCode::UnsupportedStVersion,
            "st_version",
            format!(
                "首版仅支持原版 ST {}，收到: {}",
                SUPPORTED_ST_VERSION, manifest.st_version
            ),
        ));
    }

    if manifest.build_number == 0 {
        return Err(CoreError::with_field(
            ErrorCode::InvalidBuildNumber,
            "build_number",
            "构建号必须大于 0",
        ));
    }

    if manifest.platform != expected_target.platform {
        return Err(CoreError::with_field(
            ErrorCode::PlatformMismatch,
            "platform",
            format!(
                "平台不匹配: 清单为 {}，当前目标为 {}",
                manifest.platform.as_str(),
                expected_target.platform.as_str()
            ),
        ));
    }

    if manifest.arch != expected_target.arch {
        return Err(CoreError::with_field(
            ErrorCode::ArchMismatch,
            "arch",
            format!(
                "架构不匹配: 清单为 {}，当前目标为 {}",
                manifest.arch.as_str(),
                expected_target.arch.as_str()
            ),
        ));
    }

    if manifest.node_version != expected_target.node_version {
        return Err(CoreError::with_field(
            ErrorCode::NodeVersionMismatch,
            "node_version",
            format!(
                "内置 Node.js 版本不兼容: 清单要求 {}，当前启动器固定为 {}（禁止静默切换）",
                manifest.node_version, expected_target.node_version
            ),
        ));
    }

    let normalized_entry = normalize_relative_path(&manifest.entry).map_err(|e| {
        CoreError::with_field(
            ErrorCode::InvalidEntryPath,
            "entry",
            format!("入口路径非法: {}", e.message),
        )
    })?;

    if manifest.download_size == 0
        || manifest.package_bytes == 0
        || manifest.download_size != manifest.package_bytes
        || manifest.extracted_size < manifest.download_size
    {
        return Err(CoreError::with_field(
            ErrorCode::InvalidSize,
            "download_size",
            format!(
                "包体积声明异常: download_size={}, package_bytes={}, extracted_size={}",
                manifest.download_size, manifest.package_bytes, manifest.extracted_size
            ),
        ));
    }

    if !is_valid_sha256_hex(&manifest.sha256) {
        return Err(CoreError::with_field(
            ErrorCode::InvalidDigest,
            "sha256",
            "包 SHA-256 必须为 64 位小写十六进制字符串",
        ));
    }

    if !is_valid_sha256_hex(&manifest.files_digest_sha256) {
        return Err(CoreError::with_field(
            ErrorCode::InvalidDigest,
            "files_digest_sha256",
            "文件清单摘要必须为 64 位小写十六进制字符串",
        ));
    }

    if manifest.signature_algorithm != SUPPORTED_SIG_ALGO {
        return Err(CoreError::with_field(
            ErrorCode::UnsupportedSignatureAlgorithm,
            "signature_algorithm",
            format!(
                "不支持的签名算法: {}（期望 {}）",
                manifest.signature_algorithm, SUPPORTED_SIG_ALGO
            ),
        ));
    }

    if manifest.key_id.trim().is_empty() {
        return Err(CoreError::with_field(
            ErrorCode::EmptyKeyId,
            "key_id",
            "发布密钥标识不能为空",
        ));
    }

    let payload = manifest.canonical_signing_payload(&normalized_entry);
    let mut hasher = Sha256::new();
    hasher.update(payload.as_bytes());
    let canonical_payload_sha256 = hex::encode(hasher.finalize());

    Ok(ValidatedManifest {
        manifest: manifest.clone(),
        normalized_entry,
        canonical_payload_sha256,
    })
}
