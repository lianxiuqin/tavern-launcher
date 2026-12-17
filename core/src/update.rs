use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::bundle::{install_verified_bundle, InstallReport};
use crate::error::{CoreError, ErrorCode};
use crate::files_diag::{
    copy_and_verify_directory, detect_program_modifications, ProgramDiffReport,
};
use crate::manifest::TargetSpec;
use crate::signing::{verify_signed_envelope, SignedBundleEnvelope, TrustedKeyRing};
use crate::state::{EnvLifecycleState, EnvironmentRecord};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateTargetKind {
    LauncherApp,
    SillyTavernBundle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateStage {
    Preflight,
    BackupOldInstance,
    ExtractNewBundle,
    CopyUserData,
    AutoVerify,
    CommitAndRotate,
}

/// Optional fault-injection hook for S13 automated crash/interruption verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateFaultPoint {
    FailDuringBackup,
    FailDuringExtract,
    FailDuringCopyData,
    FailDuringAutoVerify,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdatePreflightReport {
    pub target_kind: UpdateTargetKind,
    pub current_version: String,
    pub current_build: u32,
    pub target_version: String,
    pub target_build: u32,
    pub fixed_node_version: String,
    pub required_bytes: u64,
    pub available_bytes: u64,
    pub local_program_diff: ProgramDiffReport,
    pub requires_local_edit_confirmation: bool,
    pub auto_checked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateTransactionResult {
    pub succeeded: bool,
    pub failed_stage: Option<UpdateStage>,
    pub new_slot_dir: Option<String>,
    pub previous_working_slot: String,
    pub auto_backup_rotated: bool,
    pub manual_recovery_options: Vec<String>,
    pub install_report: Option<InstallReport>,
    pub error: Option<CoreError>,
}

/// Manual ST update preflight check (Decision A05.29 / S13).
/// Only runs on explicit user trigger; verifies signature, target platform/arch,
/// fixed Node.js version, disk space, and lists local program modifications.
pub fn evaluate_st_update_preflight(
    env: &EnvironmentRecord,
    envelope: &SignedBundleEnvelope,
    expected_target: &TargetSpec,
    keyring: &TrustedKeyRing,
    baseline_program_hashes: &BTreeMap<String, String>,
    available_disk_bytes: u64,
) -> Result<UpdatePreflightReport, CoreError> {
    let validated = verify_signed_envelope(envelope, expected_target, keyring)?;
    let required_bytes = validated.manifest.extracted_size.saturating_mul(2);
    if available_disk_bytes < required_bytes {
        return Err(CoreError::with_field(
            ErrorCode::InsufficientSpace,
            "available_disk_bytes",
            format!(
                "更新所需可用空间不足：需要约 {} 字节，当前可用 {} 字节",
                required_bytes, available_disk_bytes
            ),
        ));
    }

    let diff = detect_program_modifications(Path::new(&env.program_root), baseline_program_hashes)?;

    Ok(UpdatePreflightReport {
        target_kind: UpdateTargetKind::SillyTavernBundle,
        current_version: env.st_version.clone(),
        current_build: env.build_number,
        target_version: validated.manifest.st_version,
        target_build: validated.manifest.build_number,
        fixed_node_version: validated.manifest.node_version,
        required_bytes,
        available_bytes: available_disk_bytes,
        requires_local_edit_confirmation: diff.has_modifications(),
        local_program_diff: diff,
        auto_checked: false,
    })
}

/// Executes a full transactional ST bundle update (Decisions A05.7–A05.10, S13):
/// 1. Ensures target environment is Stopped and local program edits were confirmed.
/// 2. Creates a verified pre-update copy of old instance (data + config + plugins + local edits).
/// 3. Extracts verified new signed bundle into an isolated new slot directory.
/// 4. Copies user data, config, extensions, and plugins into the new slot's isolated paths.
/// 5. Runs `auto_verify_fn` (files, backup, target process & homepage/login check).
/// 6. ONLY if every step succeeds: commits slot pointer and rotates auto-backup to keep
///    strictly the single previous working slot (never touching manual backups or ST chat backups).
///    On ANY failure: NEVER auto-rolls back, NEVER rotates existing auto-backup, and leaves
///    previous working slot intact for manual retry or reopen.
#[allow(clippy::too_many_arguments)]
pub fn execute_st_update_transaction<F>(
    env: &mut EnvironmentRecord,
    envelope: &SignedBundleEnvelope,
    archive_path: &Path,
    expected_target: &TargetSpec,
    keyring: &TrustedKeyRing,
    slots_root: &Path,
    available_disk_bytes: u64,
    local_edits_confirmed: bool,
    has_local_edits: bool,
    fault: Option<UpdateFaultPoint>,
    auto_verify_fn: F,
) -> UpdateTransactionResult
where
    F: FnOnce(&Path, &Path, &Path) -> Result<(), CoreError>,
{
    let prev_slot_before = env.program_root.clone();
    let fail = |stage: UpdateStage, err: CoreError| UpdateTransactionResult {
        succeeded: false,
        failed_stage: Some(stage),
        new_slot_dir: None,
        previous_working_slot: prev_slot_before.clone(),
        auto_backup_rotated: false,
        manual_recovery_options: vec![
            "retry_update".to_string(),
            "manual_reopen_previous".to_string(),
        ],
        install_report: None,
        error: Some(err),
    };

    // Stage 1: Preflight guards
    if env.state != EnvLifecycleState::Stopped {
        return fail(
            UpdateStage::Preflight,
            CoreError::new(ErrorCode::EnvNotStopped, "更新前必须先停止目标环境"),
        );
    }
    if has_local_edits && !local_edits_confirmed {
        return fail(
            UpdateStage::Preflight,
            CoreError::new(
                ErrorCode::PermissionDenied,
                "检测到本地程序文件改动，须由用户确认备份清单后才可继续更新",
            ),
        );
    }

    let validated = match verify_signed_envelope(envelope, expected_target, keyring) {
        Ok(v) => v,
        Err(e) => return fail(UpdateStage::Preflight, e),
    };

    let build_tag = format!("slot-b{}-{}", validated.manifest.build_number, env.env_id);
    let candidate_backup = slots_root.join(format!(
        "backup-before-b{}",
        validated.manifest.build_number
    ));
    let new_slot_root = slots_root.join(&build_tag);
    let new_prog_dir = new_slot_root.join("program");
    let new_data_dir = new_slot_root.join("data");

    // Stage 2: Verified backup of old working instance (data + program including local edits)
    if fault == Some(UpdateFaultPoint::FailDuringBackup) {
        return fail(
            UpdateStage::BackupOldInstance,
            CoreError::new(
                ErrorCode::IoError,
                "故障注入：更新前备份中断（原实例及旧自动备份已保留）",
            ),
        );
    }
    if candidate_backup.exists() {
        let _ = fs::remove_dir_all(&candidate_backup);
    }
    if let Err(e) =
        copy_and_verify_directory(Path::new(&env.data_root), &candidate_backup.join("data"))
    {
        let _ = fs::remove_dir_all(&candidate_backup);
        return fail(UpdateStage::BackupOldInstance, e);
    }
    if let Err(e) = copy_and_verify_directory(
        Path::new(&env.program_root),
        &candidate_backup.join("program"),
    ) {
        let _ = fs::remove_dir_all(&candidate_backup);
        return fail(UpdateStage::BackupOldInstance, e);
    }

    // Stage 3: Extract verified new bundle into fresh isolated slot
    if fault == Some(UpdateFaultPoint::FailDuringExtract) {
        let _ = fs::remove_dir_all(&new_slot_root);
        return fail(
            UpdateStage::ExtractNewBundle,
            CoreError::new(
                ErrorCode::IoError,
                "故障注入：新版整包解包中断（原实例完好）",
            ),
        );
    }
    let install_rep = match install_verified_bundle(
        envelope,
        archive_path,
        &new_prog_dir,
        expected_target,
        keyring,
        available_disk_bytes,
        &format!("upd-b{}", validated.manifest.build_number),
    ) {
        Ok(r) => r,
        Err(e) => {
            let _ = fs::remove_dir_all(&new_slot_root);
            return fail(UpdateStage::ExtractNewBundle, e);
        }
    };

    // Stage 4: Copy user data, config, third-party extensions, and server plugins into NEW isolated slot
    if fault == Some(UpdateFaultPoint::FailDuringCopyData) {
        return fail(
            UpdateStage::CopyUserData,
            CoreError::new(
                ErrorCode::IoError,
                "故障注入：用户数据拷回中断（新版不会指向旧目录，原实例完好）",
            ),
        );
    }
    if let Err(e) = copy_and_verify_directory(&candidate_backup.join("data"), &new_data_dir) {
        return fail(UpdateStage::CopyUserData, e);
    }
    let old_cfg = candidate_backup.join("program/config.yaml");
    if old_cfg.is_file() {
        if let Err(e) = fs::copy(&old_cfg, new_prog_dir.join("config.yaml")) {
            return fail(
                UpdateStage::CopyUserData,
                CoreError::new(ErrorCode::IoError, format!("拷回 config.yaml 失败: {e}")),
            );
        }
    }
    let old_ext = candidate_backup.join("program/stock/public/scripts/extensions/third-party");
    if old_ext.is_dir() {
        let dst_ext = new_prog_dir.join("stock/public/scripts/extensions/third-party");
        let _ = fs::remove_dir_all(&dst_ext);
        if let Err(e) = copy_and_verify_directory(&old_ext, &dst_ext) {
            return fail(UpdateStage::CopyUserData, e);
        }
    }
    let old_plugins = candidate_backup.join("program/stock/plugins");
    if old_plugins.is_dir() {
        let dst_plugins = new_prog_dir.join("stock/plugins");
        let _ = fs::remove_dir_all(&dst_plugins);
        if let Err(e) = copy_and_verify_directory(&old_plugins, &dst_plugins) {
            return fail(UpdateStage::CopyUserData, e);
        }
    }

    // Stage 5: Automatic verification (files + backup + target process & homepage/login check)
    if fault == Some(UpdateFaultPoint::FailDuringAutoVerify) {
        return fail(
            UpdateStage::AutoVerify,
            CoreError::new(
                ErrorCode::IoError,
                "故障注入：新版自动验证失败（未自动回切、未轮换备份，可手动重试或重开旧版）",
            ),
        );
    }
    if let Err(e) = auto_verify_fn(&new_prog_dir, &new_data_dir, &candidate_backup) {
        return fail(UpdateStage::AutoVerify, e);
    }

    // Stage 6: Commit pointer & rotate automatic backup (retain strictly ONE previous working slot)
    let older_auto_backup = env.previous_slot.clone();
    env.previous_slot = Some(candidate_backup.to_string_lossy().into_owned());
    env.current_slot = Some(new_slot_root.to_string_lossy().into_owned());
    env.program_root = new_prog_dir.to_string_lossy().into_owned();
    env.data_root = new_data_dir.to_string_lossy().into_owned();
    env.build_number = validated.manifest.build_number;

    // Rotate out the grand-previous automatic backup only (never manual backups)
    if let Some(old_bkp) = older_auto_backup {
        let p = PathBuf::from(&old_bkp);
        if p.starts_with(slots_root) && p != candidate_backup && p.exists() {
            let _ = fs::remove_dir_all(&p);
        }
    }

    UpdateTransactionResult {
        succeeded: true,
        failed_stage: None,
        new_slot_dir: Some(new_slot_root.to_string_lossy().into_owned()),
        previous_working_slot: candidate_backup.to_string_lossy().into_owned(),
        auto_backup_rotated: true,
        manual_recovery_options: Vec::new(),
        install_report: Some(install_rep),
        error: None,
    }
}
