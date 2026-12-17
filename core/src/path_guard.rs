use crate::error::{CoreError, ErrorCode};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

const WINDOWS_RESERVED: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Normalizes and validates a relative path inside an archive or managed environment root.
/// Supports Unicode (e.g. Chinese) and spaces inside path segments while rejecting
/// traversal, absolute paths, drive prefixes, control characters, and Windows-unsafe names.
pub fn normalize_relative_path(raw: &str) -> Result<String, CoreError> {
    if raw.is_empty() {
        return Err(CoreError::new(ErrorCode::PathEmpty, "路径不能为空"));
    }
    if raw.contains('\0') {
        return Err(CoreError::new(
            ErrorCode::PathInvalidChar,
            "路径包含非法空字符",
        ));
    }

    // Reject Windows drive letters (e.g. C:\foo, C:foo) and UNC/root prefixes before normalizing.
    let bytes = raw.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(CoreError::new(
            ErrorCode::PathAbsolute,
            format!("禁止绝对路径或盘符路径: {raw}"),
        ));
    }
    if raw.starts_with('/') || raw.starts_with('\\') {
        return Err(CoreError::new(
            ErrorCode::PathAbsolute,
            format!("禁止根路径或 UNC 路径: {raw}"),
        ));
    }

    let unified = raw.replace('\\', "/");
    let mut normalized_segments: Vec<&str> = Vec::new();

    for segment in unified.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".." {
            return Err(CoreError::new(
                ErrorCode::PathTraversal,
                format!("检测到越界路径段 '..': {raw}"),
            ));
        }

        // Check invalid characters (control chars + Windows-forbidden characters)
        for ch in segment.chars() {
            if ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '|' | '?' | '*') {
                return Err(CoreError::new(
                    ErrorCode::PathInvalidChar,
                    format!("路径段包含跨平台非法字符 '{ch}': {raw}"),
                ));
            }
        }

        // Windows disallows trailing spaces or trailing dots in filenames/directories
        if segment.ends_with(' ') || segment.ends_with('.') {
            return Err(CoreError::new(
                ErrorCode::PathInvalidChar,
                format!("路径段不能以空格或点号结尾: {segment}"),
            ));
        }

        // Reject Windows reserved device names (with or without extension, case-insensitive)
        let stem = segment.split('.').next().unwrap_or(segment);
        let upper = stem.to_ascii_uppercase();
        if WINDOWS_RESERVED.contains(&upper.as_str()) {
            return Err(CoreError::new(
                ErrorCode::PathReservedName,
                format!("路径段使用了系统保留名称: {segment}"),
            ));
        }

        normalized_segments.push(segment);
    }

    if normalized_segments.is_empty() {
        return Err(CoreError::new(ErrorCode::PathEmpty, "归一化后路径为空"));
    }

    Ok(normalized_segments.join("/"))
}

/// Validates a user-chosen base directory path (desktop custom data/install dir).
/// Allows absolute local paths including Chinese characters and spaces,
/// while rejecting empty paths, NUL/control chars, and unresolved '..' segments.
pub fn validate_host_base_dir(raw: &str) -> Result<String, CoreError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CoreError::new(ErrorCode::PathEmpty, "基础目录不能为空"));
    }
    if trimmed.contains('\0') {
        return Err(CoreError::new(
            ErrorCode::PathInvalidChar,
            "目录路径包含非法空字符",
        ));
    }

    let unified = trimmed.replace('\\', "/");
    let mut parts = unified.split('/').peekable();

    // Allow optional Windows drive prefix like "C:" or leading "/" on POSIX
    if let Some(&first) = parts.peek() {
        let b = first.as_bytes();
        if b.len() == 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
            parts.next();
        }
    }

    for seg in parts {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return Err(CoreError::new(
                ErrorCode::PathTraversal,
                format!("基础目录不得包含 '..': {raw}"),
            ));
        }
        for ch in seg.chars() {
            if ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '|' | '?' | '*') {
                return Err(CoreError::new(
                    ErrorCode::PathInvalidChar,
                    format!("目录名包含非法字符 '{ch}': {raw}"),
                ));
            }
        }
        let stem = seg.split('.').next().unwrap_or(seg);
        if WINDOWS_RESERVED.contains(&stem.to_ascii_uppercase().as_str()) {
            return Err(CoreError::new(
                ErrorCode::PathReservedName,
                format!("目录名使用了系统保留名称: {seg}"),
            ));
        }
    }

    Ok(trimmed.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveEntryMeta {
    pub path: String,
    pub size: u64,
    #[serde(default)]
    pub is_symlink: bool,
    #[serde(default)]
    pub link_target: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveCheckSummary {
    pub entry_count: usize,
    pub total_bytes: u64,
    pub normalized_paths: Vec<String>,
}

/// Validates a full archive entry listing against declared extracted size,
/// traversal/escape rules, symlink targets, and case-insensitive filename collisions.
pub fn validate_archive_entries(
    entries: &[ArchiveEntryMeta],
    declared_max_bytes: u64,
) -> Result<ArchiveCheckSummary, CoreError> {
    let mut seen_lower: HashSet<String> = HashSet::with_capacity(entries.len());
    let mut normalized_paths: Vec<String> = Vec::with_capacity(entries.len());
    let mut total_bytes: u64 = 0;

    for entry in entries {
        let norm = normalize_relative_path(&entry.path)?;

        // Cross-platform case-insensitive collision check (Windows NTFS vs Android ext4/f2fs)
        let lower = norm.to_lowercase();
        if !seen_lower.insert(lower) {
            return Err(CoreError::with_field(
                ErrorCode::PathCaseCollision,
                norm.clone(),
                format!("压缩包存在冲突文件名（大小写不敏感）: {norm}"),
            ));
        }

        if entry.is_symlink {
            let target = entry.link_target.as_deref().unwrap_or("");
            validate_symlink_within_root(&norm, target)?;
        }

        total_bytes = total_bytes
            .checked_add(entry.size)
            .ok_or_else(|| CoreError::new(ErrorCode::ExtractSizeExceeded, "解压总大小溢出"))?;
        if total_bytes > declared_max_bytes {
            return Err(CoreError::new(
                ErrorCode::ExtractSizeExceeded,
                format!(
                    "解压总大小 ({total_bytes} 字节) 超出清单声明上限 ({declared_max_bytes} 字节)"
                ),
            ));
        }

        normalized_paths.push(norm);
    }

    Ok(ArchiveCheckSummary {
        entry_count: normalized_paths.len(),
        total_bytes,
        normalized_paths,
    })
}

fn validate_symlink_within_root(entry_norm: &str, target: &str) -> Result<(), CoreError> {
    if target.is_empty() || target.starts_with('/') || target.starts_with('\\') {
        return Err(CoreError::with_field(
            ErrorCode::SymlinkEscape,
            entry_norm.to_string(),
            format!("符号链接目标指向根目录外或为空: {entry_norm} -> {target}"),
        ));
    }
    let bytes = target.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(CoreError::with_field(
            ErrorCode::SymlinkEscape,
            entry_norm.to_string(),
            format!("符号链接目标不得含盘符: {entry_norm} -> {target}"),
        ));
    }

    // Resolve relative to parent directory of entry_norm
    let mut stack: Vec<&str> = entry_norm.split('/').collect();
    stack.pop(); // remove file name itself

    let unified = target.replace('\\', "/");
    for seg in unified.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            if stack.pop().is_none() {
                return Err(CoreError::with_field(
                    ErrorCode::SymlinkEscape,
                    entry_norm.to_string(),
                    format!("符号链接逃逸解压根目录: {entry_norm} -> {target}"),
                ));
            }
        } else {
            stack.push(seg);
        }
    }
    Ok(())
}
