use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};

use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Nonce};
use hmac::Hmac;
use pbkdf2::pbkdf2;
use rand_core::{OsRng, RngCore};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zip::write::SimpleFileOptions;
use zip::{ZipArchive, ZipWriter};

use crate::bundle::hash_file_sha256;
use crate::error::{CoreError, ErrorCode};
use crate::files_diag::redact_sensitive_text;
use crate::manifest::TargetPlatform;
use crate::path_guard::normalize_relative_path;
use crate::state::{EnvLifecycleState, EnvironmentRecord};

pub const BACKUP_FORMAT_VERSION: u32 = 1;
const ENCRYPTED_MAGIC: &[u8; 8] = b"TLBKP01\0";
const PBKDF2_ITERS: u32 = 100_000;

/// Names treated as sensitive credentials/secrets (excluded by default in manual backups per Decision #23).
const DEFAULT_SECRET_FILES: &[&str] = &[
    "secrets.json",
    "cookie-secret.txt",
    "users.json",
    "credentials.json",
];

/// Pairing private key artifacts that MUST NEVER migrate with ST backups (Decision #23).
const NEVER_MIGRATE_FILES: &[&str] = &[
    "daemon-endpoint.json",
    "host-identity.json",
    "device-keypair.json",
    "pairing-private.key",
];

/// Platform-native binaries never copied across platforms (Decision #22).
const PLATFORM_BINARY_EXTS: &[&str] = &[".exe", ".dll", ".so", ".dylib", ".node", ".bat", ".cmd"];

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BackupExportOptions {
    pub include_secrets: bool,
    pub redact_text_configs: bool,
    pub passphrase: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupFileEntry {
    pub archive_path: String,
    pub bytes: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExcludedItem {
    pub relative_path: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupManifest {
    pub format_version: u32,
    pub source_platform: TargetPlatform,
    pub source_st_version: String,
    pub source_build_number: u32,
    pub include_secrets: bool,
    pub redacted: bool,
    pub encrypted: bool,
    pub entries: Vec<BackupFileEntry>,
    pub excluded_items: Vec<ExcludedItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RestoreReport {
    pub source_platform: TargetPlatform,
    pub target_platform: TargetPlatform,
    pub restored_files: usize,
    pub skipped_items: Vec<ExcludedItem>,
    pub previous_backup_preserved_at: Option<String>,
    pub verified_hashes_matched: bool,
}

/// Exports a manual ST migration backup covering:
/// - `data_root` (characters, chats, settings, world info, attachments)
/// - `config.yaml`
/// - `stock/public/scripts/extensions/third-party/`
/// - `stock/plugins/`
///
/// Strictly excludes device pairing private keys, excludes model/login secrets by default
/// (opt-in via `options.include_secrets`), and supports optional AEAD passphrase encryption
/// (ChaCha20-Poly1305 + PBKDF2-HMAC-SHA256) and text redaction.
pub fn export_manual_backup(
    env: &EnvironmentRecord,
    source_platform: TargetPlatform,
    out_file: &Path,
    options: &BackupExportOptions,
) -> Result<BackupManifest, CoreError> {
    let mut zip_buf = Cursor::new(Vec::<u8>::new());
    let mut entries = Vec::new();
    let mut excluded = Vec::new();

    {
        let mut zw = ZipWriter::new(&mut zip_buf);
        let opts = SimpleFileOptions::default();

        let data_root = Path::new(&env.data_root);
        if data_root.is_dir() {
            pack_subtree(
                data_root,
                "data",
                options,
                &mut zw,
                opts,
                &mut entries,
                &mut excluded,
            )?;
        }

        let prog_root = Path::new(&env.program_root);
        let cfg_file = prog_root.join("config.yaml");
        if cfg_file.is_file() {
            pack_single_file(
                &cfg_file,
                "config/config.yaml",
                options,
                &mut zw,
                opts,
                &mut entries,
                &mut excluded,
            )?;
        }

        let ext_dir = prog_root.join("stock/public/scripts/extensions/third-party");
        if ext_dir.is_dir() {
            pack_subtree(
                &ext_dir,
                "extensions/third-party",
                options,
                &mut zw,
                opts,
                &mut entries,
                &mut excluded,
            )?;
        }

        let plugins_dir = prog_root.join("stock/plugins");
        if plugins_dir.is_dir() {
            pack_subtree(
                &plugins_dir,
                "plugins",
                options,
                &mut zw,
                opts,
                &mut entries,
                &mut excluded,
            )?;
        }

        let manifest = BackupManifest {
            format_version: BACKUP_FORMAT_VERSION,
            source_platform,
            source_st_version: env.st_version.clone(),
            source_build_number: env.build_number,
            include_secrets: options.include_secrets,
            redacted: options.redact_text_configs,
            encrypted: options.passphrase.is_some(),
            entries: entries.clone(),
            excluded_items: excluded.clone(),
        };

        let manifest_bytes = serde_json::to_vec_pretty(&manifest).map_err(|e| {
            CoreError::new(ErrorCode::InvalidJson, format!("序列化备份清单失败: {e}"))
        })?;
        zw.start_file("backup-manifest.json", opts)
            .map_err(|e| CoreError::new(ErrorCode::IoError, format!("写入备份清单失败: {e}")))?;
        zw.write_all(&manifest_bytes).map_err(|e| {
            CoreError::new(ErrorCode::IoError, format!("写入备份清单字节失败: {e}"))
        })?;
        zw.finish()
            .map_err(|e| CoreError::new(ErrorCode::IoError, format!("完成备份归档失败: {e}")))?;
    }

    let plain_zip = zip_buf.into_inner();
    let final_bytes = if let Some(pass) = &options.passphrase {
        encrypt_payload(&plain_zip, pass)?
    } else {
        plain_zip
    };

    if let Some(parent) = out_file.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            CoreError::new(ErrorCode::IoError, format!("创建备份输出目录失败: {e}"))
        })?;
    }
    fs::write(out_file, final_bytes)
        .map_err(|e| CoreError::new(ErrorCode::IoError, format!("写入备份文件失败: {e}")))?;

    Ok(BackupManifest {
        format_version: BACKUP_FORMAT_VERSION,
        source_platform,
        source_st_version: env.st_version.clone(),
        source_build_number: env.build_number,
        include_secrets: options.include_secrets,
        redacted: options.redact_text_configs,
        encrypted: options.passphrase.is_some(),
        entries,
        excluded_items: excluded,
    })
}

/// Restores a same-platform or cross-platform backup into a stopped target environment.
/// Requires explicit single overwrite confirmation, validates passphrase/AEAD integrity,
/// stages into a candidate directory first, skips incompatible platform binaries, preserves
/// a recoverable snapshot of existing target data, and verifies SHA-256 of restored files.
pub fn restore_backup(
    target_env: &EnvironmentRecord,
    target_platform: TargetPlatform,
    backup_file: &Path,
    passphrase: Option<&str>,
    overwrite_confirmed: bool,
    available_disk_bytes: u64,
) -> Result<RestoreReport, CoreError> {
    if target_env.state != EnvLifecycleState::Stopped {
        return Err(CoreError::new(
            ErrorCode::EnvNotStopped,
            format!("恢复前必须停止目标环境，当前状态为 {:?}", target_env.state),
        ));
    }
    if !overwrite_confirmed {
        return Err(CoreError::new(
            ErrorCode::PermissionDenied,
            "覆盖恢复前需在发起端明确确认一次",
        ));
    }

    let raw = fs::read(backup_file)
        .map_err(|e| CoreError::new(ErrorCode::IoError, format!("无法读取备份包: {e}")))?;

    let plain_zip = if raw.starts_with(ENCRYPTED_MAGIC) {
        let pass = passphrase.ok_or_else(|| {
            CoreError::new(ErrorCode::SignatureInvalid, "备份包已加密，请提供解密口令")
        })?;
        decrypt_payload(&raw, pass)?
    } else {
        raw
    };

    let mut archive = ZipArchive::new(Cursor::new(plain_zip)).map_err(|e| {
        CoreError::new(
            ErrorCode::ArchiveCorrupted,
            format!("备份包损坏或非有效归档: {e}"),
        )
    })?;

    let manifest: BackupManifest = {
        let mut mf = archive.by_name("backup-manifest.json").map_err(|_| {
            CoreError::new(
                ErrorCode::ArchiveCorrupted,
                "备份包缺少 backup-manifest.json",
            )
        })?;
        let mut text = String::new();
        mf.read_to_string(&mut text).map_err(|e| {
            CoreError::new(
                ErrorCode::ArchiveCorrupted,
                format!("读取备份清单失败: {e}"),
            )
        })?;
        serde_json::from_str(&text)
            .map_err(|e| CoreError::new(ErrorCode::InvalidJson, format!("解析备份清单失败: {e}")))?
    };

    let total_needed: u64 = manifest.entries.iter().map(|e| e.bytes).sum();
    if available_disk_bytes < total_needed.saturating_add(8 * 1024 * 1024) {
        return Err(CoreError::new(
            ErrorCode::InsufficientSpace,
            format!(
                "磁盘空间不足以恢复备份：需要 {} 字节，可用 {} 字节",
                total_needed, available_disk_bytes
            ),
        ));
    }

    let expected_map: BTreeMap<String, String> = manifest
        .entries
        .iter()
        .map(|e| (e.archive_path.clone(), e.sha256.clone()))
        .collect();

    let data_root = Path::new(&target_env.data_root);
    let prog_root = Path::new(&target_env.program_root);
    let parent = data_root.parent().unwrap_or(prog_root);
    let staging = parent.join(format!(".tl-restore-staging-{}", target_env.env_id));
    if staging.exists() {
        let _ = fs::remove_dir_all(&staging);
    }
    fs::create_dir_all(&staging)
        .map_err(|e| CoreError::new(ErrorCode::IoError, format!("创建恢复临时目录失败: {e}")))?;

    let mut skipped_items = Vec::new();
    let mut restored_files = 0usize;

    let extract_res: Result<(), CoreError> = (|| {
        for i in 0..archive.len() {
            let mut entry = archive.by_index(i).map_err(|e| {
                CoreError::new(
                    ErrorCode::ArchiveCorrupted,
                    format!("读取备份条目失败: {e}"),
                )
            })?;
            if entry.is_dir() || entry.name() == "backup-manifest.json" {
                continue;
            }
            let norm = normalize_relative_path(entry.name())?;
            let lower = norm.to_lowercase();
            let fname = Path::new(&lower)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("");

            if NEVER_MIGRATE_FILES.contains(&fname) {
                skipped_items.push(ExcludedItem {
                    relative_path: norm,
                    reason: "设备配对私钥禁止随 ST 备份迁移".to_string(),
                });
                continue;
            }
            if PLATFORM_BINARY_EXTS.iter().any(|ext| lower.ends_with(ext)) {
                skipped_items.push(ExcludedItem {
                    relative_path: norm,
                    reason: "跳过平台原生可执行/动态库文件（目标平台使用对应原版 ST 与依赖）"
                        .to_string(),
                });
                continue;
            }

            let mut buf = Vec::new();
            entry.read_to_end(&mut buf).map_err(|e| {
                CoreError::new(
                    ErrorCode::ArchiveCorrupted,
                    format!("解压备份文件失败: {e}"),
                )
            })?;

            // Verify SHA-256 against backup manifest before committing
            if let Some(exp_sha) = expected_map.get(&norm) {
                let mut h = Sha256::new();
                h.update(&buf);
                let act_sha = hex::encode(h.finalize());
                if &act_sha != exp_sha {
                    return Err(CoreError::new(
                        ErrorCode::FilesDigestMismatch,
                        format!("备份文件校验失败: {norm}"),
                    ));
                }
            }

            let out_path = staging.join(&norm);
            if let Some(p) = out_path.parent() {
                fs::create_dir_all(p)
                    .map_err(|e| CoreError::new(ErrorCode::IoError, e.to_string()))?;
            }
            fs::write(&out_path, &buf)
                .map_err(|e| CoreError::new(ErrorCode::IoError, e.to_string()))?;
            restored_files += 1;
        }
        Ok(())
    })();

    if let Err(err) = extract_res {
        let _ = fs::remove_dir_all(&staging);
        return Err(err);
    }

    // Preserve previous target data copy before swapping
    let mut prev_preserved = None;
    if data_root.is_dir() {
        let prev_dir = parent.join(format!(".tl-pre-restore-{}", target_env.env_id));
        if prev_dir.exists() {
            let _ = fs::remove_dir_all(&prev_dir);
        }
        fs::rename(data_root, &prev_dir).map_err(|e| {
            let _ = fs::remove_dir_all(&staging);
            CoreError::new(ErrorCode::IoError, format!("保留旧数据副本失败: {e}"))
        })?;
        prev_preserved = Some(prev_dir.to_string_lossy().into_owned());
    }

    // Move staged subtrees into target environment locations
    let staged_data = staging.join("data");
    if staged_data.is_dir() {
        fs::rename(&staged_data, data_root)
            .map_err(|e| CoreError::new(ErrorCode::IoError, format!("提交数据目录失败: {e}")))?;
    } else {
        let _ = fs::create_dir_all(data_root);
    }

    let staged_cfg = staging.join("config/config.yaml");
    if staged_cfg.is_file() {
        let _ = fs::create_dir_all(prog_root);
        let _ = fs::copy(&staged_cfg, prog_root.join("config.yaml"));
    }

    let staged_ext = staging.join("extensions/third-party");
    if staged_ext.is_dir() {
        let target_ext = prog_root.join("stock/public/scripts/extensions/third-party");
        let _ = fs::create_dir_all(&target_ext);
        copy_tree_overwrite(&staged_ext, &target_ext)?;
    }

    let staged_plugins = staging.join("plugins");
    if staged_plugins.is_dir() {
        let target_plugins = prog_root.join("stock/plugins");
        let _ = fs::create_dir_all(&target_plugins);
        copy_tree_overwrite(&staged_plugins, &target_plugins)?;
    }

    let _ = fs::remove_dir_all(&staging);

    Ok(RestoreReport {
        source_platform: manifest.source_platform,
        target_platform,
        restored_files,
        skipped_items,
        previous_backup_preserved_at: prev_preserved,
        verified_hashes_matched: true,
    })
}

fn encrypt_payload(plain: &[u8], passphrase: &str) -> Result<Vec<u8>, CoreError> {
    let mut salt = [0u8; 16];
    let mut nonce_bytes = [0u8; 12];
    OsRng.fill_bytes(&mut salt);
    OsRng.fill_bytes(&mut nonce_bytes);

    let mut key = [0u8; 32];
    pbkdf2::<Hmac<Sha256>>(passphrase.as_bytes(), &salt, PBKDF2_ITERS, &mut key)
        .map_err(|e| CoreError::new(ErrorCode::IoError, format!("密钥派生失败: {e}")))?;

    let cipher = ChaCha20Poly1305::new_from_slice(&key)
        .map_err(|e| CoreError::new(ErrorCode::IoError, format!("初始化加密器失败: {e}")))?;
    let ciphertext = cipher
        .encrypt(Nonce::from_slice(&nonce_bytes), plain)
        .map_err(|_| CoreError::new(ErrorCode::IoError, "备份加密失败"))?;

    let mut out = Vec::with_capacity(8 + 16 + 12 + ciphertext.len());
    out.extend_from_slice(ENCRYPTED_MAGIC);
    out.extend_from_slice(&salt);
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&ciphertext);
    Ok(out)
}

fn decrypt_payload(blob: &[u8], passphrase: &str) -> Result<Vec<u8>, CoreError> {
    if blob.len() < 8 + 16 + 12 + 16 || &blob[..8] != ENCRYPTED_MAGIC {
        return Err(CoreError::new(
            ErrorCode::ArchiveCorrupted,
            "加密备份头损坏",
        ));
    }
    let salt = &blob[8..24];
    let nonce_bytes = &blob[24..36];
    let ciphertext = &blob[36..];

    let mut key = [0u8; 32];
    pbkdf2::<Hmac<Sha256>>(passphrase.as_bytes(), salt, PBKDF2_ITERS, &mut key)
        .map_err(|e| CoreError::new(ErrorCode::IoError, format!("密钥派生失败: {e}")))?;

    let cipher = ChaCha20Poly1305::new_from_slice(&key)
        .map_err(|e| CoreError::new(ErrorCode::IoError, format!("初始化解密器失败: {e}")))?;
    cipher
        .decrypt(Nonce::from_slice(nonce_bytes), ciphertext)
        .map_err(|_| {
            CoreError::new(
                ErrorCode::SignatureInvalid,
                "备份解密失败：口令错误或备份文件已损坏",
            )
        })
}

fn pack_subtree(
    root: &Path,
    prefix: &str,
    options: &BackupExportOptions,
    zw: &mut ZipWriter<&mut Cursor<Vec<u8>>>,
    opts: SimpleFileOptions,
    entries: &mut Vec<BackupFileEntry>,
    excluded: &mut Vec<ExcludedItem>,
) -> Result<(), CoreError> {
    let mut stack: Vec<PathBuf> = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let mut children: Vec<PathBuf> = fs::read_dir(&dir)
            .map_err(|e| CoreError::new(ErrorCode::IoError, e.to_string()))?
            .filter_map(|e| e.ok().map(|x| x.path()))
            .collect();
        children.sort();
        for p in children {
            let meta = fs::symlink_metadata(&p)
                .map_err(|e| CoreError::new(ErrorCode::IoError, e.to_string()))?;
            if meta.file_type().is_symlink() {
                let rel = p
                    .strip_prefix(root)
                    .unwrap_or(&p)
                    .to_string_lossy()
                    .replace('\\', "/");
                excluded.push(ExcludedItem {
                    relative_path: format!("{prefix}/{rel}"),
                    reason: "跳过符号链接".to_string(),
                });
                continue;
            }
            if meta.is_dir() {
                stack.push(p);
            } else if meta.is_file() {
                let rel = p
                    .strip_prefix(root)
                    .unwrap_or(&p)
                    .to_string_lossy()
                    .replace('\\', "/");
                let archive_path = format!("{prefix}/{rel}");
                pack_single_file(&p, &archive_path, options, zw, opts, entries, excluded)?;
            }
        }
    }
    Ok(())
}

fn pack_single_file(
    src: &Path,
    archive_path: &str,
    options: &BackupExportOptions,
    zw: &mut ZipWriter<&mut Cursor<Vec<u8>>>,
    opts: SimpleFileOptions,
    entries: &mut Vec<BackupFileEntry>,
    excluded: &mut Vec<ExcludedItem>,
) -> Result<(), CoreError> {
    let lower = archive_path.to_lowercase();
    let fname = src
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_lowercase();

    if NEVER_MIGRATE_FILES.contains(&fname.as_str()) {
        excluded.push(ExcludedItem {
            relative_path: archive_path.to_string(),
            reason: "设备配对私钥不随 ST 数据迁移".to_string(),
        });
        return Ok(());
    }

    if !options.include_secrets && DEFAULT_SECRET_FILES.contains(&fname.as_str()) {
        excluded.push(ExcludedItem {
            relative_path: archive_path.to_string(),
            reason: "默认排除模型密钥与登录凭据（可由用户主动勾选加入）".to_string(),
        });
        return Ok(());
    }

    if PLATFORM_BINARY_EXTS.iter().any(|ext| lower.ends_with(ext)) {
        excluded.push(ExcludedItem {
            relative_path: archive_path.to_string(),
            reason: "排除平台原生二进制文件，跨端恢复由目标平台重新准备".to_string(),
        });
        return Ok(());
    }

    let mut data = fs::read(src)
        .map_err(|e| CoreError::new(ErrorCode::IoError, format!("读取文件失败: {e}")))?;
    if options.redact_text_configs
        && (lower.ends_with(".yaml") || lower.ends_with(".json") || lower.ends_with(".txt"))
    {
        if let Ok(text) = String::from_utf8(data.clone()) {
            data = redact_sensitive_text(&text).into_bytes();
        }
    }

    let mut h = Sha256::new();
    h.update(&data);
    let sha = hex::encode(h.finalize());

    zw.start_file(archive_path, opts)
        .map_err(|e| CoreError::new(ErrorCode::IoError, e.to_string()))?;
    zw.write_all(&data)
        .map_err(|e| CoreError::new(ErrorCode::IoError, e.to_string()))?;

    entries.push(BackupFileEntry {
        archive_path: archive_path.to_string(),
        bytes: data.len() as u64,
        sha256: sha,
    });
    Ok(())
}

fn copy_tree_overwrite(src: &Path, dst: &Path) -> Result<(), CoreError> {
    let mut f = File::open(src).ok();
    drop(f.take());
    for entry in fs::read_dir(src).map_err(|e| CoreError::new(ErrorCode::IoError, e.to_string()))? {
        let entry = entry.map_err(|e| CoreError::new(ErrorCode::IoError, e.to_string()))?;
        let sp = entry.path();
        let dp = dst.join(entry.file_name());
        if sp.is_dir() {
            fs::create_dir_all(&dp)
                .map_err(|e| CoreError::new(ErrorCode::IoError, e.to_string()))?;
            copy_tree_overwrite(&sp, &dp)?;
        } else if sp.is_file() {
            fs::copy(&sp, &dp).map_err(|e| CoreError::new(ErrorCode::IoError, e.to_string()))?;
            let (_, s1) = hash_file_sha256(&sp)?;
            let (_, s2) = hash_file_sha256(&dp)?;
            if s1 != s2 {
                return Err(CoreError::new(
                    ErrorCode::FilesDigestMismatch,
                    format!("恢复复制校验失败: {}", dp.display()),
                ));
            }
        }
    }
    Ok(())
}
