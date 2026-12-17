use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::bundle::hash_file_sha256;
use crate::error::{CoreError, ErrorCode};
use crate::path_guard::normalize_relative_path;
use crate::state::{EnvLifecycleState, EnvironmentRecord};

pub const DEFAULT_DIAGNOSTIC_MAX_ENTRIES: usize = 500;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManagedFileItem {
    pub relative_path: String,
    pub bytes: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProgramDiffReport {
    pub added: Vec<String>,
    pub modified: Vec<String>,
    pub deleted: Vec<String>,
}

impl ProgramDiffReport {
    pub fn has_modifications(&self) -> bool {
        !self.added.is_empty() || !self.modified.is_empty() || !self.deleted.is_empty()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeleteWarningPreview {
    pub target_name: String,
    pub backup_reminder: String,
    pub affected_paths: Vec<String>,
    pub total_bytes: u64,
    pub preserves_unlisted_user_data: bool,
}

/// Ensures an environment is stopped and user acknowledged the file-management disclaimer
/// (Decisions #13 & #21) before performing any write/edit/migrate operation.
pub fn check_file_mutation_guard(
    env: &EnvironmentRecord,
    disclaimer_acknowledged: bool,
) -> Result<(), CoreError> {
    if !disclaimer_acknowledged {
        return Err(CoreError::new(
            ErrorCode::PermissionDenied,
            "修改环境文件前须确认风险提示与免责声明",
        ));
    }
    if env.state != EnvLifecycleState::Stopped {
        return Err(CoreError::new(
            ErrorCode::EnvNotStopped,
            format!(
                "一切与环境直接相关的文件修改均须先停服，当前状态为 {:?}",
                env.state
            ),
        ));
    }
    Ok(())
}

/// Resolves a user-requested relative path strictly inside `allowed_root`,
/// rejecting traversal, absolute paths, Windows reserved names, and escaping symlinks.
pub fn resolve_confined_path(
    allowed_root: &Path,
    relative_path: &str,
) -> Result<PathBuf, CoreError> {
    let norm = normalize_relative_path(relative_path)?;
    let canon_root = fs::canonicalize(allowed_root).map_err(|e| {
        CoreError::new(
            ErrorCode::IoError,
            format!("无法解析环境根目录 {}: {e}", allowed_root.display()),
        )
    })?;
    let target = canon_root.join(&norm);

    // Check existing ancestors for symlink escape
    let mut probe = target.as_path();
    while !probe.exists() {
        match probe.parent() {
            Some(p) => probe = p,
            None => break,
        }
    }
    if probe.exists() {
        let canon_probe = fs::canonicalize(probe)
            .map_err(|e| CoreError::new(ErrorCode::SymlinkEscape, format!("路径解析失败: {e}")))?;
        if !canon_probe.starts_with(&canon_root) {
            return Err(CoreError::new(
                ErrorCode::SymlinkEscape,
                format!("检测到指向环境授权目录外的链接或路径逃逸: {relative_path}"),
            ));
        }
    }
    Ok(target)
}

/// Safely edits a file inside a stopped environment after disclaimer confirmation.
pub fn safe_write_managed_file(
    env: &EnvironmentRecord,
    allowed_root: &Path,
    relative_path: &str,
    content: &[u8],
    disclaimer_acknowledged: bool,
) -> Result<ManagedFileItem, CoreError> {
    check_file_mutation_guard(env, disclaimer_acknowledged)?;
    let target = resolve_confined_path(allowed_root, relative_path)?;
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| CoreError::new(ErrorCode::IoError, format!("创建父目录失败: {e}")))?;
    }
    // Atomic write via temp file to protect against partial write on power/disk failure
    let tmp = target.with_extension("tl-write-tmp");
    if let Err(e) = fs::write(&tmp, content) {
        let _ = fs::remove_file(&tmp);
        return Err(CoreError::new(
            ErrorCode::IoError,
            format!("写入文件失败: {e}"),
        ));
    }
    if target.exists() {
        let _ = fs::remove_file(&target);
    }
    if let Err(e) = fs::rename(&tmp, &target) {
        let _ = fs::remove_file(&tmp);
        return Err(CoreError::new(
            ErrorCode::IoError,
            format!("提交文件失败: {e}"),
        ));
    }
    let (bytes, sha256) = hash_file_sha256(&target)?;
    Ok(ManagedFileItem {
        relative_path: normalize_relative_path(relative_path)?,
        bytes,
        sha256,
    })
}

/// Safe directory migration (S08): copies & SHA-256 verifies every file to `dest_dir`
/// BEFORE switching pointer, leaving `src_dir` intact until user chooses to clean it.
pub fn copy_and_verify_directory(src_dir: &Path, dest_dir: &Path) -> Result<usize, CoreError> {
    if dest_dir.exists() {
        return Err(CoreError::new(
            ErrorCode::TargetAlreadyExists,
            format!("迁移目标目录已存在: {}", dest_dir.display()),
        ));
    }
    let mut files = Vec::new();
    collect_files_recursive(src_dir, src_dir, &mut files)?;

    fs::create_dir_all(dest_dir)
        .map_err(|e| CoreError::new(ErrorCode::IoError, format!("创建迁移目录失败: {e}")))?;

    for (rel, src_file) in &files {
        let (_, src_sha) = hash_file_sha256(src_file)?;
        let dst_file = dest_dir.join(rel);
        if let Some(parent) = dst_file.parent() {
            fs::create_dir_all(parent).map_err(|e| {
                let _ = fs::remove_dir_all(dest_dir);
                CoreError::new(ErrorCode::IoError, format!("创建迁移子目录失败: {e}"))
            })?;
        }
        if let Err(e) = fs::copy(src_file, &dst_file) {
            let _ = fs::remove_dir_all(dest_dir);
            return Err(CoreError::new(
                ErrorCode::IoError,
                format!("复制文件失败 {rel}: {e}"),
            ));
        }
        let (_, dst_sha) = hash_file_sha256(&dst_file)?;
        if src_sha != dst_sha {
            let _ = fs::remove_dir_all(dest_dir);
            return Err(CoreError::new(
                ErrorCode::FilesDigestMismatch,
                format!("迁移文件校验不一致: {rel}"),
            ));
        }
    }
    Ok(files.len())
}

/// Detects added, modified, and deleted program files compared to the installed baseline
/// so updates can show local program edits to the user before proceeding (Decision A05.7 / S08 / S13).
pub fn detect_program_modifications(
    program_dir: &Path,
    baseline_hashes: &BTreeMap<String, String>,
) -> Result<ProgramDiffReport, CoreError> {
    let mut current_files = Vec::new();
    collect_files_recursive(program_dir, program_dir, &mut current_files)?;
    let mut current_map = BTreeMap::new();
    for (rel, full) in current_files {
        let (_, sha) = hash_file_sha256(&full)?;
        current_map.insert(rel, sha);
    }

    let mut added = Vec::new();
    let mut modified = Vec::new();
    let mut deleted = Vec::new();

    for (rel, cur_sha) in &current_map {
        match baseline_hashes.get(rel) {
            None => added.push(rel.clone()),
            Some(base_sha) if base_sha != cur_sha => modified.push(rel.clone()),
            _ => {}
        }
    }
    for rel in baseline_hashes.keys() {
        if !current_map.contains_key(rel) {
            deleted.push(rel.clone());
        }
    }

    Ok(ProgramDiffReport {
        added,
        modified,
        deleted,
    })
}

/// Builds a conservative delete/uninstall warning reminding user to confirm backup (Decision #24).
pub fn build_delete_warning(target_name: &str, paths: &[PathBuf]) -> DeleteWarningPreview {
    let mut total_bytes = 0u64;
    let mut listed = Vec::new();
    for p in paths {
        listed.push(p.to_string_lossy().into_owned());
        if p.is_file() {
            total_bytes += fs::metadata(p).map(|m| m.len()).unwrap_or(0);
        } else if p.is_dir() {
            let mut files = Vec::new();
            if collect_files_recursive(p, p, &mut files).is_ok() {
                for (_, f) in files {
                    total_bytes += fs::metadata(f).map(|m| m.len()).unwrap_or(0);
                }
            }
        }
    }
    DeleteWarningPreview {
        target_name: target_name.to_string(),
        backup_reminder: "删除前请确认您已备份重要角色、聊天记录与扩展数据。未明确列出的外部目录与手动备份将被保留。".to_string(),
        affected_paths: listed,
        total_bytes,
        preserves_unlisted_user_data: true,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosticEntry {
    pub utc: String,
    pub launcher_version: String,
    pub env_id: Option<String>,
    pub stage: String,
    pub error_code: Option<ErrorCode>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosticBundle {
    pub launcher_version: String,
    pub redacted: bool,
    pub auto_upload: bool,
    pub entry_count: usize,
    pub entries: Vec<DiagnosticEntry>,
}

/// Local bounded diagnostic log buffer with mandatory redaction and manual-only export (Decision #34).
pub struct DiagnosticRingBuffer {
    max_entries: usize,
    entries: VecDeque<DiagnosticEntry>,
}

impl DiagnosticRingBuffer {
    pub fn new(max_entries: usize) -> Self {
        Self {
            max_entries: max_entries.max(1),
            entries: VecDeque::new(),
        }
    }

    pub fn push(&mut self, mut entry: DiagnosticEntry) {
        entry.message = redact_sensitive_text(&entry.message);
        if self.entries.len() >= self.max_entries {
            self.entries.pop_front();
        }
        self.entries.push_back(entry);
    }

    pub fn preview_redacted_export(&self) -> DiagnosticBundle {
        let entries: Vec<DiagnosticEntry> = self
            .entries
            .iter()
            .cloned()
            .map(|mut e| {
                e.message = redact_sensitive_text(&e.message);
                e
            })
            .collect();
        DiagnosticBundle {
            launcher_version: env!("CARGO_PKG_VERSION").to_string(),
            redacted: true,
            auto_upload: false,
            entry_count: entries.len(),
            entries,
        }
    }

    pub fn export_to_file(&self, out_path: &Path) -> Result<DiagnosticBundle, CoreError> {
        let bundle = self.preview_redacted_export();
        let json = serde_json::to_string_pretty(&bundle).map_err(|e| {
            CoreError::new(ErrorCode::InvalidJson, format!("序列化诊断包失败: {e}"))
        })?;
        fs::write(out_path, json)
            .map_err(|e| CoreError::new(ErrorCode::IoError, format!("导出诊断包失败: {e}")))?;
        Ok(bundle)
    }
}

/// Scrubs credentials, bearer tokens, API keys, pairing secrets, and private user home paths.
pub fn redact_sensitive_text(input: &str) -> String {
    let mut out = input.to_string();

    // Redact common key=value or Header: value patterns line-by-line
    let sensitive_prefixes = [
        "Authorization:",
        "authorization:",
        "X-Tavern-Control-Token:",
        "x-tavern-control-token:",
        "Bearer ",
        "api_key=",
        "apiKey=",
        "password=",
        "secret_key_base64",
        "one_time_secret_base64",
        "SYNTHETIC_SECRET_",
        "sk-",
    ];

    for pat in sensitive_prefixes {
        while let Some(idx) = out.find(pat) {
            let start = idx + pat.len();
            let rest = &out[start..];
            let end_rel = rest
                .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | '}' | '&'))
                .unwrap_or(rest.len());
            if pat.starts_with("SYNTHETIC_SECRET_") || pat == "sk-" {
                out.replace_range(idx..(start + end_rel), "[REDACTED]");
            } else {
                out.replace_range(start..(start + end_rel), "[REDACTED]");
                // Advance past replacement by swapping marker temporarily? Instead break if already redacted
                if out[start..].starts_with("[REDACTED]") {
                    break;
                }
            }
        }
    }

    // Redact Windows user home directory segments (C:\Users\<name>\...)
    for prefix in ["C:\\Users\\", "c:\\users\\", "/Users/", "/home/"] {
        let mut search_from = 0;
        while let Some(rel) = out[search_from..].find(prefix) {
            let abs = search_from + rel;
            let name_start = abs + prefix.len();
            let rest = &out[name_start..];
            let sep = if prefix.contains('\\') { '\\' } else { '/' };
            let name_end = rest
                .find(|c: char| c == sep || c.is_whitespace() || matches!(c, '"' | '\''))
                .unwrap_or(rest.len());
            if name_end > 0 && &rest[..name_end] != "<USER>" {
                out.replace_range(name_start..(name_start + name_end), "<USER>");
                search_from = name_start + "<USER>".len();
            } else {
                search_from = name_start + name_end;
            }
        }
    }

    out
}

fn collect_files_recursive(
    root: &Path,
    dir: &Path,
    out: &mut Vec<(String, PathBuf)>,
) -> Result<(), CoreError> {
    if !dir.is_dir() {
        return Ok(());
    }
    let read_dir = fs::read_dir(dir).map_err(|e| {
        CoreError::new(
            ErrorCode::IoError,
            format!("遍历目录失败 {}: {e}", dir.display()),
        )
    })?;
    for entry in read_dir {
        let entry = entry.map_err(|e| CoreError::new(ErrorCode::IoError, e.to_string()))?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)
            .map_err(|e| CoreError::new(ErrorCode::IoError, e.to_string()))?;
        if meta.file_type().is_symlink() {
            return Err(CoreError::new(
                ErrorCode::SymlinkEscape,
                format!("拒绝处理符号链接: {}", path.display()),
            ));
        }
        if meta.is_dir() {
            collect_files_recursive(root, &path, out)?;
        } else if meta.is_file() {
            let rel = path
                .strip_prefix(root)
                .map_err(|e| CoreError::new(ErrorCode::PathInvalidChar, e.to_string()))?
                .to_string_lossy()
                .replace('\\', "/");
            out.push((rel, path));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(())
}
