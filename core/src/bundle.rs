use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zip::ZipArchive;

use crate::error::{CoreError, ErrorCode};
use crate::manifest::{TargetSpec, ValidatedManifest, FIXED_NODE_VERSION};
use crate::path_guard::{normalize_relative_path, validate_archive_entries, ArchiveEntryMeta};
use crate::signing::{verify_signed_envelope, SignedBundleEnvelope, TrustedKeyRing};

/// Summary returned after a verified bundle installation completes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallReport {
    pub app_id: String,
    pub st_version: String,
    pub build_number: u32,
    pub node_version: String,
    pub destination: String,
    pub entry_path: String,
    pub files_extracted: usize,
    pub bytes_extracted: u64,
    pub files_digest_sha256: String,
    pub package_sha256: String,
}

/// Result of checking the bundled Node.js runtime health.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeHealthReport {
    pub healthy: bool,
    pub expected_version: String,
    pub binary_path: String,
    pub actual_sha256: Option<String>,
    pub expected_sha256: String,
    pub management_available: bool,
}

/// Computes SHA-256 hex (lowercase) and byte length of a file by streaming.
pub fn hash_file_sha256(path: &Path) -> Result<(u64, String), CoreError> {
    let mut file = File::open(path).map_err(|e| {
        CoreError::new(
            ErrorCode::IoError,
            format!("无法打开文件 {}: {e}", path.display()),
        )
    })?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65536];
    let mut total: u64 = 0;
    loop {
        let n = file.read(&mut buf).map_err(|e| {
            CoreError::new(
                ErrorCode::IoError,
                format!("读取文件失败 {}: {e}", path.display()),
            )
        })?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += n as u64;
    }
    Ok((total, hex::encode(hasher.finalize())))
}

/// Computes deterministic files digest over sorted `relative_path:sha256\n` lines.
pub fn compute_files_digest(file_hashes: &BTreeMap<String, String>) -> String {
    let mut hasher = Sha256::new();
    for (rel_path, sha) in file_hashes {
        hasher.update(rel_path.as_bytes());
        hasher.update(b":");
        hasher.update(sha.as_bytes());
        hasher.update(b"\n");
    }
    hex::encode(hasher.finalize())
}

/// Checks bundled fixed Node.js runtime integrity without falling back to system Node.
/// Even when the runtime is missing or corrupted, returns a structured report so the
/// launcher UI and repair flows remain operational.
pub fn check_runtime_health(
    binary_path: &Path,
    expected_sha256: &str,
) -> Result<RuntimeHealthReport, CoreError> {
    if !binary_path.is_file() {
        return Err(CoreError::with_field(
            ErrorCode::RuntimeDamaged,
            "runtime",
            format!(
                "内置 Node.js {} 缺失: {}（管理界面与修复入口仍可用，不会回退到系统 Node.js）",
                FIXED_NODE_VERSION,
                binary_path.display()
            ),
        ));
    }

    let (_, actual) = hash_file_sha256(binary_path)?;
    if actual != expected_sha256.to_ascii_lowercase() {
        return Err(CoreError::with_field(
            ErrorCode::RuntimeDamaged,
            "runtime",
            format!(
                "内置 Node.js {} 校验失败: 期望 {}，实际 {}（请通过图形修复入口重装同构建）",
                FIXED_NODE_VERSION, expected_sha256, actual
            ),
        ));
    }

    Ok(RuntimeHealthReport {
        healthy: true,
        expected_version: FIXED_NODE_VERSION.to_string(),
        binary_path: binary_path.to_string_lossy().into_owned(),
        actual_sha256: Some(actual),
        expected_sha256: expected_sha256.to_ascii_lowercase(),
        management_available: true,
    })
}

/// Unified trust, verification, and safe-extraction pipeline for ST bundles.
/// Used identically for direct download, mirror/relay, cache hit, and offline import.
///
/// Safety guarantees:
/// 1. Verifies manifest schema, platform/arch, fixed Node version, and Ed25519 signature first.
/// 2. Checks available disk space before writing any bytes.
/// 3. Verifies exact archive length and SHA-256 before opening ZIP.
/// 4. Pre-scans every ZIP entry for path traversal, absolute paths, reserved names,
///    case-insensitive collisions, symlink escapes, and declared extraction size bounds.
/// 5. Extracts into an isolated staging directory owned by this call, streaming-verifying
///    actual written byte totals and computing `files_digest_sha256`.
/// 6. Atomically commits staging directory into `destination` (refusing to overwrite an
///    existing directory). On ANY failure, cleans up ONLY the staging directory it created.
pub fn install_verified_bundle(
    envelope: &SignedBundleEnvelope,
    archive_path: &Path,
    destination: &Path,
    expected_target: &TargetSpec,
    keyring: &TrustedKeyRing,
    available_disk_bytes: u64,
    staging_token: &str,
) -> Result<InstallReport, CoreError> {
    // 1. Verify manifest & Ed25519 signature
    let validated: ValidatedManifest = verify_signed_envelope(envelope, expected_target, keyring)?;
    let manifest = &validated.manifest;

    // 2. Never overwrite an existing live destination directory
    if destination.exists() {
        return Err(CoreError::with_field(
            ErrorCode::TargetAlreadyExists,
            "destination",
            format!("目标安装目录已存在，拒绝覆盖: {}", destination.display()),
        ));
    }

    // 3. Check available disk space (declared extracted size + 16 MiB headroom)
    let required_bytes = manifest.extracted_size.saturating_add(16 * 1024 * 1024);
    if available_disk_bytes < required_bytes {
        return Err(CoreError::with_field(
            ErrorCode::InsufficientSpace,
            "available_disk_bytes",
            format!(
                "可用磁盘空间不足：至少需要 {} 字节，当前可用 {} 字节",
                required_bytes, available_disk_bytes
            ),
        ));
    }

    // 4. Verify archive byte length and SHA-256 before parsing ZIP
    let (actual_len, actual_sha) = hash_file_sha256(archive_path)?;
    if actual_len != manifest.package_bytes || actual_sha != manifest.sha256 {
        return Err(CoreError::with_field(
            ErrorCode::ArchiveCorrupted,
            "sha256",
            format!(
                "整包完整性校验失败：长度 {}/{}，SHA-256 {}/{}",
                actual_len, manifest.package_bytes, actual_sha, manifest.sha256
            ),
        ));
    }

    // 5. Open ZIP and pre-scan all entries before creating any staging files
    let file = File::open(archive_path)
        .map_err(|e| CoreError::new(ErrorCode::ArchiveCorrupted, format!("无法打开压缩包: {e}")))?;
    let mut zip = ZipArchive::new(file).map_err(|e| {
        CoreError::new(
            ErrorCode::ArchiveCorrupted,
            format!("ZIP 结构损坏或格式无效: {e}"),
        )
    })?;

    let mut metas: Vec<ArchiveEntryMeta> = Vec::with_capacity(zip.len());
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| {
            CoreError::new(
                ErrorCode::ArchiveCorrupted,
                format!("读取 ZIP 条目 #{i} 失败: {e}"),
            )
        })?;
        let raw_name = entry.name().to_string();
        if entry.is_dir() {
            // Still validate directory path safety (ignoring trailing slash)
            let trimmed = raw_name.trim_end_matches(['/', '\\']);
            if !trimmed.is_empty() {
                normalize_relative_path(trimmed)?;
            }
            continue;
        }

        let is_symlink = entry
            .unix_mode()
            .map(|m| (m & 0o170000) == 0o120000)
            .unwrap_or(false);
        let link_target = if is_symlink {
            let mut target_str = String::new();
            entry
                .by_ref()
                .take(4096)
                .read_to_string(&mut target_str)
                .map_err(|e| {
                    CoreError::new(
                        ErrorCode::SymlinkEscape,
                        format!("无法读取符号链接目标: {e}"),
                    )
                })?;
            Some(target_str)
        } else {
            None
        };

        metas.push(ArchiveEntryMeta {
            path: raw_name,
            size: entry.size(),
            is_symlink,
            link_target,
        });
    }

    // Reject traversal, absolute paths, reserved names, case collisions, symlink escapes, size overflow
    validate_archive_entries(&metas, manifest.extracted_size)?;

    // Also forbid any symlink inside ST distribution bundles (strict v1 hardening)
    if let Some(sym) = metas.iter().find(|m| m.is_symlink) {
        return Err(CoreError::with_field(
            ErrorCode::SymlinkEscape,
            sym.path.clone(),
            format!("整包不允许包含符号链接条目: {}", sym.path),
        ));
    }

    // 6. Create owned staging directory next to destination and extract safely
    let parent = destination
        .parent()
        .ok_or_else(|| CoreError::new(ErrorCode::PathInvalidChar, "目标路径缺少父目录"))?;
    fs::create_dir_all(parent).map_err(|e| {
        CoreError::new(
            ErrorCode::IoError,
            format!("无法创建父目录 {}: {e}", parent.display()),
        )
    })?;

    let safe_token: String = staging_token
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    if safe_token.is_empty() {
        return Err(CoreError::new(ErrorCode::PathEmpty, "临时目录标识不能为空"));
    }
    let staging_dir: PathBuf = parent.join(format!(".tl-staging-{safe_token}"));
    if staging_dir.exists() {
        return Err(CoreError::new(
            ErrorCode::TargetAlreadyExists,
            format!("临时目录已存在，拒绝复用: {}", staging_dir.display()),
        ));
    }

    fs::create_dir(&staging_dir)
        .map_err(|e| CoreError::new(ErrorCode::IoError, format!("无法创建临时解压目录: {e}")))?;

    // Guard ensures ONLY our owned `staging_dir` is cleaned up if any step fails before commit.
    let extract_result = extract_into_staging(&mut zip, &staging_dir, manifest.extracted_size);
    let (files_extracted, bytes_extracted, files_digest) = match extract_result {
        Ok(summary) => summary,
        Err(err) => {
            let _ = fs::remove_dir_all(&staging_dir);
            return Err(err);
        }
    };

    // 7. Verify computed files_digest_sha256 and required entry file presence
    if files_digest != manifest.files_digest_sha256 {
        let _ = fs::remove_dir_all(&staging_dir);
        return Err(CoreError::with_field(
            ErrorCode::FilesDigestMismatch,
            "files_digest_sha256",
            format!(
                "解压后文件清单摘要不匹配：期望 {}，实际 {}",
                manifest.files_digest_sha256, files_digest
            ),
        ));
    }

    let entry_full = staging_dir.join(&validated.normalized_entry);
    if !entry_full.is_file() {
        let _ = fs::remove_dir_all(&staging_dir);
        return Err(CoreError::with_field(
            ErrorCode::InvalidEntryPath,
            "entry",
            format!("整包缺少声明的入口文件: {}", validated.normalized_entry),
        ));
    }

    // 8. Commit staging directory to final destination atomically
    if let Err(e) = fs::rename(&staging_dir, destination) {
        let _ = fs::remove_dir_all(&staging_dir);
        return Err(CoreError::new(
            ErrorCode::IoError,
            format!("提交安装目录失败: {e}"),
        ));
    }

    Ok(InstallReport {
        app_id: manifest.app_id.clone(),
        st_version: manifest.st_version.clone(),
        build_number: manifest.build_number,
        node_version: manifest.node_version.clone(),
        destination: destination.to_string_lossy().into_owned(),
        entry_path: validated.normalized_entry,
        files_extracted,
        bytes_extracted,
        files_digest_sha256: files_digest,
        package_sha256: actual_sha,
    })
}

fn extract_into_staging(
    zip: &mut ZipArchive<File>,
    staging_dir: &Path,
    max_total_bytes: u64,
) -> Result<(usize, u64, String), CoreError> {
    let mut file_hashes: BTreeMap<String, String> = BTreeMap::new();
    let mut seen_lower: HashSet<String> = HashSet::new();
    let mut total_written: u64 = 0;
    let mut buf = [0u8; 65536];

    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| {
            CoreError::new(
                ErrorCode::ArchiveCorrupted,
                format!("读取条目 #{i} 失败: {e}"),
            )
        })?;
        if entry.is_dir() {
            continue;
        }
        let norm = normalize_relative_path(entry.name())?;
        if !seen_lower.insert(norm.to_lowercase()) {
            return Err(CoreError::with_field(
                ErrorCode::PathCaseCollision,
                norm.clone(),
                format!("解压阶段发现重复文件: {norm}"),
            ));
        }

        let out_path = staging_dir.join(&norm);
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| CoreError::new(ErrorCode::IoError, format!("创建子目录失败: {e}")))?;
        }

        let mut out_file = File::create(&out_path)
            .map_err(|e| CoreError::new(ErrorCode::IoError, format!("创建文件失败 {norm}: {e}")))?;
        let mut hasher = Sha256::new();

        loop {
            let n = entry.read(&mut buf).map_err(|e| {
                CoreError::new(
                    ErrorCode::ArchiveCorrupted,
                    format!("解压读取失败 {norm}: {e}"),
                )
            })?;
            if n == 0 {
                break;
            }
            total_written = total_written.checked_add(n as u64).ok_or_else(|| {
                CoreError::new(ErrorCode::ExtractSizeExceeded, "实际解压字节数溢出")
            })?;
            if total_written > max_total_bytes {
                return Err(CoreError::new(
                    ErrorCode::ExtractSizeExceeded,
                    format!(
                        "实际解压大小 ({total_written} 字节) 超出声明上限 ({max_total_bytes} 字节)"
                    ),
                ));
            }
            hasher.update(&buf[..n]);
            out_file.write_all(&buf[..n]).map_err(|e| {
                if e.kind() == io::ErrorKind::StorageFull {
                    CoreError::new(
                        ErrorCode::InsufficientSpace,
                        format!("写入时磁盘空间不足: {e}"),
                    )
                } else {
                    CoreError::new(ErrorCode::IoError, format!("写入文件失败 {norm}: {e}"))
                }
            })?;
        }

        file_hashes.insert(norm, hex::encode(hasher.finalize()));
    }

    let digest = compute_files_digest(&file_hashes);
    Ok((file_hashes.len(), total_written, digest))
}
