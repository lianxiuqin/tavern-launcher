use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::error::{CoreError, ErrorCode};
use crate::path_guard::validate_host_base_dir;

pub const STATE_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnvLifecycleState {
    Created,
    Preparing,
    Stopped,
    Starting,
    Running,
    Stopping,
    Updating,
    Restoring,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailureRecord {
    pub stage: String,
    pub code: ErrorCode,
    pub message: String,
    pub retryable_actions: Vec<String>,
}

/// Process and listener snapshot. Treated strictly as runtime evidence,
/// NEVER as sole ownership proof after daemon restart or machine reboot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeEvidence {
    pub pid: u32,
    pub executable_path: String,
    pub working_dir: String,
    pub listening_addr: String,
    pub started_at_utc: String,
    #[serde(default)]
    pub process_creation_id: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvironmentRecord {
    pub env_id: String,
    pub display_name: String,
    pub app_id: String,
    pub st_version: String,
    pub build_number: u32,
    pub program_root: String,
    pub data_root: String,
    pub fixed_port: u16,
    pub local_hostname: String,
    pub lan_shared: bool,
    pub current_slot: Option<String>,
    pub previous_slot: Option<String>,
    pub state: EnvLifecycleState,
    pub task_stage: Option<String>,
    pub last_reliable_state: EnvLifecycleState,
    pub last_failure: Option<FailureRecord>,
    pub runtime_evidence: Option<RuntimeEvidence>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceRole {
    Standard,
    Admin,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceAuthorization {
    pub host_id: String,
    pub device_id: String,
    pub role: DeviceRole,
    pub allowed_env_ids: BTreeSet<String>,
    pub revoked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateDocument {
    pub schema_version: u32,
    pub host_id: String,
    pub environments: BTreeMap<String, EnvironmentRecord>,
    pub authorizations: BTreeMap<String, DeviceAuthorization>,
}

impl StateDocument {
    pub fn new(host_id: impl Into<String>) -> Self {
        Self {
            schema_version: STATE_SCHEMA_VERSION,
            host_id: host_id.into(),
            environments: BTreeMap::new(),
            authorizations: BTreeMap::new(),
        }
    }

    /// On daemon cold boot / recovery, any environment previously in an active or
    /// transitional state MUST be marked `Unknown` until process ownership is re-verified.
    pub fn mark_active_as_unknown_on_boot(&mut self) {
        for env in self.environments.values_mut() {
            match env.state {
                EnvLifecycleState::Starting
                | EnvLifecycleState::Running
                | EnvLifecycleState::Stopping
                | EnvLifecycleState::Preparing
                | EnvLifecycleState::Updating
                | EnvLifecycleState::Restoring => {
                    env.last_reliable_state = env.state;
                    env.state = EnvLifecycleState::Unknown;
                    env.task_stage = Some("awaiting_ownership_verification".to_string());
                }
                EnvLifecycleState::Created
                | EnvLifecycleState::Stopped
                | EnvLifecycleState::Unknown => {}
            }
        }
    }
}

/// Crash-safe atomic persistence for `StateDocument`.
pub struct StateStore {
    path: PathBuf,
}

impl StateStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn save_atomic(&self, doc: &StateDocument, request_id: &str) -> Result<(), CoreError> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(|e| {
                CoreError::new(ErrorCode::IoError, format!("创建状态目录失败: {e}"))
            })?;
        }
        let safe_req: String = request_id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .collect();
        let tmp_name = format!(
            "{}.tmp.{}",
            self.path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("state.json"),
            if safe_req.is_empty() {
                "atomic"
            } else {
                &safe_req
            }
        );
        let tmp_path = self.path.with_file_name(tmp_name);
        let bytes = serde_json::to_vec_pretty(doc)
            .map_err(|e| CoreError::new(ErrorCode::InvalidJson, format!("序列化状态失败: {e}")))?;

        let mut f = File::create(&tmp_path).map_err(|e| {
            CoreError::new(ErrorCode::IoError, format!("创建临时状态文件失败: {e}"))
        })?;
        f.write_all(&bytes).map_err(|e| {
            let _ = fs::remove_file(&tmp_path);
            CoreError::new(ErrorCode::IoError, format!("写入临时状态文件失败: {e}"))
        })?;
        f.sync_all().map_err(|e| {
            let _ = fs::remove_file(&tmp_path);
            CoreError::new(ErrorCode::IoError, format!("刷盘临时状态文件失败: {e}"))
        })?;
        drop(f);

        // Windows fs::rename fails if destination exists on older semantics; remove/replace safely via backup.
        let bak_path = self.path.with_extension("json.prev");
        if self.path.exists() {
            let _ = fs::copy(&self.path, &bak_path);
            fs::remove_file(&self.path).map_err(|e| {
                let _ = fs::remove_file(&tmp_path);
                CoreError::new(
                    ErrorCode::IoError,
                    format!("替换状态文件前移除旧文件失败: {e}"),
                )
            })?;
        }
        if let Err(e) = fs::rename(&tmp_path, &self.path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(CoreError::new(
                ErrorCode::IoError,
                format!("提交状态文件失败: {e}"),
            ));
        }
        Ok(())
    }

    pub fn load_for_boot(&self) -> Result<StateDocument, CoreError> {
        let raw = fs::read_to_string(&self.path).map_err(|e| {
            CoreError::new(ErrorCode::StateCorrupted, format!("读取状态文件失败: {e}"))
        })?;
        let mut doc: StateDocument = serde_json::from_str(&raw).map_err(|e| {
            CoreError::new(
                ErrorCode::StateCorrupted,
                format!("状态文件损坏或写入中断（拒绝自动接管）: {e}"),
            )
        })?;
        if doc.schema_version != STATE_SCHEMA_VERSION {
            return Err(CoreError::new(
                ErrorCode::StateCorrupted,
                format!(
                    "不支持的状态文件版本: {}（期望 {}）",
                    doc.schema_version, STATE_SCHEMA_VERSION
                ),
            ));
        }
        doc.mark_active_as_unknown_on_boot();
        Ok(doc)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum OperationKind {
    Start {
        port_externally_occupied: bool,
    },
    UpdateStage {
        stage: String,
    },
    MarkRunning {
        evidence: RuntimeEvidence,
    },
    MarkTakenOver {
        evidence: RuntimeEvidence,
    },
    MarkNeedsInspection {
        failure: FailureRecord,
    },
    MarkFailed {
        failure: FailureRecord,
    },
    Stop,
    MarkStopped,
    BeginUpdate,
    CommitSlotUpdate {
        program_root: String,
        data_root: String,
        current_slot: Option<String>,
        previous_slot: Option<String>,
        build_number: u32,
    },
    BeginRestore,
    Rename {
        new_name: String,
    },
    ChangePort {
        new_port: u16,
        port_externally_occupied: bool,
    },
    EditFiles,
    ToggleLanShare {
        enabled: bool,
    },
    RevokeDevice {
        device_id: String,
    },
    BeginGlobalExit,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationRequest {
    pub request_id: String,
    pub target_env_id: Option<String>,
    pub actor_id: String,
    pub kind: OperationKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum OperationOutcome {
    Accepted {
        request_id: String,
        env_id: Option<String>,
        new_state: Option<EnvLifecycleState>,
    },
    Reused {
        request_id: String,
        env_id: String,
        current_state: EnvLifecycleState,
    },
}

struct ArbiterInner {
    doc: StateDocument,
    global_exiting: bool,
}

/// Thread-safe operation arbiter shared by desktop daemon, local UI, and remote admin API.
/// Enforces immediate conflict rejection (no silent queueing), start reuse, directory
/// alias collision protection, stop-before-modify, and global exit barrier.
pub struct OperationArbiter {
    inner: Mutex<ArbiterInner>,
}

impl OperationArbiter {
    pub fn new(doc: StateDocument) -> Self {
        Self {
            inner: Mutex::new(ArbiterInner {
                doc,
                global_exiting: false,
            }),
        }
    }

    pub fn snapshot(&self) -> StateDocument {
        self.inner.lock().expect("arbiter lock").doc.clone()
    }

    /// Registers a new environment after checking ID uniqueness, fixed port uniqueness,
    /// and canonical/alias directory overlap against all existing environments.
    pub fn create_environment(
        &self,
        mut record: EnvironmentRecord,
    ) -> Result<EnvironmentRecord, CoreError> {
        let mut guard = self.inner.lock().expect("arbiter lock");
        if guard.global_exiting {
            return Err(CoreError::new(
                ErrorCode::GlobalShuttingDown,
                "启动器正在整体退出，拒绝新建环境",
            ));
        }
        validate_host_base_dir(&record.program_root)?;
        validate_host_base_dir(&record.data_root)?;

        if guard.doc.environments.contains_key(&record.env_id) {
            return Err(CoreError::with_field(
                ErrorCode::ConflictOperation,
                "env_id",
                format!("环境 ID 已存在: {}", record.env_id),
            ));
        }

        let new_prog = canonical_compare_key(&record.program_root);
        let new_data = canonical_compare_key(&record.data_root);

        for existing in guard.doc.environments.values() {
            if existing.fixed_port == record.fixed_port {
                return Err(CoreError::with_field(
                    ErrorCode::PortInUse,
                    "fixed_port",
                    format!(
                        "固定端口 {} 已被环境 {} 占用",
                        record.fixed_port, existing.display_name
                    ),
                ));
            }
            let ex_prog = canonical_compare_key(&existing.program_root);
            let ex_data = canonical_compare_key(&existing.data_root);
            if paths_overlap(&new_prog, &ex_prog)
                || paths_overlap(&new_data, &ex_data)
                || paths_overlap(&new_data, &ex_prog)
                || paths_overlap(&new_prog, &ex_data)
            {
                return Err(CoreError::with_field(
                    ErrorCode::DirectoryConflict,
                    "data_root",
                    format!(
                        "环境目录与现有环境 {} 重叠或指向同一路径别名",
                        existing.display_name
                    ),
                ));
            }
        }

        record.state = EnvLifecycleState::Stopped;
        record.last_reliable_state = EnvLifecycleState::Stopped;
        record.lan_shared = false;
        guard
            .doc
            .environments
            .insert(record.env_id.clone(), record.clone());
        Ok(record)
    }

    pub fn delete_environment(&self, env_id: &str) -> Result<EnvironmentRecord, CoreError> {
        let mut guard = self.inner.lock().expect("arbiter lock");
        if guard.global_exiting {
            return Err(CoreError::new(
                ErrorCode::GlobalShuttingDown,
                "启动器正在整体退出，无法删除环境",
            ));
        }
        let Some(existing) = guard.doc.environments.get(env_id) else {
            return Err(CoreError::new(
                ErrorCode::EnvironmentNotFound,
                format!("找不到环境: {env_id}"),
            ));
        };
        if existing.state != EnvLifecycleState::Stopped
            && existing.state != EnvLifecycleState::Created
        {
            return Err(CoreError::new(
                ErrorCode::EnvNotStopped,
                format!("删除环境前须先停止运行，当前状态为 {:?}", existing.state),
            ));
        }
        let removed = guard.doc.environments.remove(env_id).unwrap();
        Ok(removed)
    }

    pub fn execute(&self, req: OperationRequest) -> Result<OperationOutcome, CoreError> {
        let mut guard = self.inner.lock().expect("arbiter lock");

        match &req.kind {
            OperationKind::BeginGlobalExit => {
                guard.global_exiting = true;
                return Ok(OperationOutcome::Accepted {
                    request_id: req.request_id,
                    env_id: None,
                    new_state: None,
                });
            }
            OperationKind::RevokeDevice { device_id } => {
                if let Some(auth) = guard.doc.authorizations.get_mut(device_id) {
                    auth.revoked = true;
                    auth.allowed_env_ids.clear();
                }
                return Ok(OperationOutcome::Accepted {
                    request_id: req.request_id,
                    env_id: None,
                    new_state: None,
                });
            }
            _ => {}
        }

        let env_id = req.target_env_id.clone().ok_or_else(|| {
            CoreError::with_field(
                ErrorCode::EnvironmentNotFound,
                "target_env_id",
                "缺少目标环境 ID",
            )
        })?;

        if guard.global_exiting {
            match req.kind {
                OperationKind::Start { .. }
                | OperationKind::BeginUpdate
                | OperationKind::BeginRestore
                | OperationKind::EditFiles
                | OperationKind::Rename { .. }
                | OperationKind::ChangePort { .. } => {
                    return Err(CoreError::new(
                        ErrorCode::GlobalShuttingDown,
                        "启动器正在整体退出，拒绝新的启动、修改或远程重启请求",
                    ));
                }
                _ => {}
            }
        }

        // Pre-check port uniqueness for ChangePort before mutating target env
        if let OperationKind::ChangePort {
            new_port,
            port_externally_occupied,
        } = req.kind
        {
            if port_externally_occupied {
                return Err(CoreError::with_field(
                    ErrorCode::PortInUse,
                    "fixed_port",
                    format!("目标端口 {new_port} 被外部程序占用"),
                ));
            }
            for (other_id, other_env) in &guard.doc.environments {
                if other_id != &env_id && other_env.fixed_port == new_port {
                    return Err(CoreError::with_field(
                        ErrorCode::PortInUse,
                        "fixed_port",
                        format!(
                            "端口 {new_port} 已分配给其他环境 {}",
                            other_env.display_name
                        ),
                    ));
                }
            }
        }

        let env = guard.doc.environments.get_mut(&env_id).ok_or_else(|| {
            CoreError::new(
                ErrorCode::EnvironmentNotFound,
                format!("找不到环境: {env_id}"),
            )
        })?;

        match req.kind {
            OperationKind::Start {
                port_externally_occupied,
            } => match env.state {
                // Multiple openers share a single active startup or running instance
                EnvLifecycleState::Starting | EnvLifecycleState::Running => {
                    Ok(OperationOutcome::Reused {
                        request_id: req.request_id,
                        env_id,
                        current_state: env.state,
                    })
                }
                EnvLifecycleState::Stopped => {
                    if port_externally_occupied {
                        let fail = FailureRecord {
                            stage: "port_precheck".to_string(),
                            code: ErrorCode::PortInUse,
                            message: format!(
                                "固定端口 {} 被外部程序占用（不会自动更换端口或打开外部页面）",
                                env.fixed_port
                            ),
                            retryable_actions: vec![
                                "retry_start".to_string(),
                                "change_port".to_string(),
                            ],
                        };
                        env.last_failure = Some(fail.clone());
                        return Err(CoreError::with_field(
                            ErrorCode::PortInUse,
                            "fixed_port",
                            fail.message,
                        ));
                    }
                    env.last_reliable_state = EnvLifecycleState::Stopped;
                    env.state = EnvLifecycleState::Starting;
                    env.task_stage = Some("spawning_node".to_string());
                    env.last_failure = None;
                    Ok(OperationOutcome::Accepted {
                        request_id: req.request_id,
                        env_id: Some(env_id),
                        new_state: Some(EnvLifecycleState::Starting),
                    })
                }
                other => Err(CoreError::new(
                    ErrorCode::ConflictOperation,
                    format!(
                        "环境当前处于 {:?}（阶段: {:?}），拒绝并发启动（不排队）",
                        other, env.task_stage
                    ),
                )),
            },
            OperationKind::UpdateStage { stage } => {
                env.task_stage = Some(stage);
                Ok(OperationOutcome::Accepted {
                    request_id: req.request_id,
                    env_id: Some(env_id),
                    new_state: Some(env.state),
                })
            }
            OperationKind::MarkRunning { evidence } => {
                if env.state != EnvLifecycleState::Starting {
                    return Err(CoreError::new(
                        ErrorCode::InvalidStateTransition,
                        format!("仅 Starting 状态可切换为 Running，当前为 {:?}", env.state),
                    ));
                }
                env.state = EnvLifecycleState::Running;
                env.last_reliable_state = EnvLifecycleState::Running;
                env.task_stage = None;
                env.runtime_evidence = Some(evidence);
                Ok(OperationOutcome::Accepted {
                    request_id: req.request_id,
                    env_id: Some(env_id),
                    new_state: Some(EnvLifecycleState::Running),
                })
            }
            OperationKind::MarkTakenOver { evidence } => {
                if env.state != EnvLifecycleState::Unknown {
                    return Err(CoreError::new(
                        ErrorCode::InvalidStateTransition,
                        format!("仅 Unknown 状态可执行接管，当前为 {:?}", env.state),
                    ));
                }
                env.state = EnvLifecycleState::Running;
                env.last_reliable_state = EnvLifecycleState::Running;
                env.task_stage = None;
                env.last_failure = None;
                env.runtime_evidence = Some(evidence);
                Ok(OperationOutcome::Accepted {
                    request_id: req.request_id,
                    env_id: Some(env_id),
                    new_state: Some(EnvLifecycleState::Running),
                })
            }
            OperationKind::MarkNeedsInspection { failure } => {
                env.state = EnvLifecycleState::Unknown;
                env.task_stage = Some("needs_manual_inspection".to_string());
                env.last_failure = Some(failure);
                Ok(OperationOutcome::Accepted {
                    request_id: req.request_id,
                    env_id: Some(env_id),
                    new_state: Some(EnvLifecycleState::Unknown),
                })
            }
            OperationKind::MarkFailed { failure } => {
                env.state = EnvLifecycleState::Stopped;
                env.last_reliable_state = EnvLifecycleState::Stopped;
                env.task_stage = None;
                env.runtime_evidence = None;
                env.last_failure = Some(failure);
                Ok(OperationOutcome::Accepted {
                    request_id: req.request_id,
                    env_id: Some(env_id),
                    new_state: Some(EnvLifecycleState::Stopped),
                })
            }
            OperationKind::Stop => match env.state {
                EnvLifecycleState::Running | EnvLifecycleState::Starting => {
                    env.last_reliable_state = env.state;
                    env.state = EnvLifecycleState::Stopping;
                    env.task_stage = Some("graceful_shutdown".to_string());
                    Ok(OperationOutcome::Accepted {
                        request_id: req.request_id,
                        env_id: Some(env_id),
                        new_state: Some(EnvLifecycleState::Stopping),
                    })
                }
                EnvLifecycleState::Stopping => Ok(OperationOutcome::Reused {
                    request_id: req.request_id,
                    env_id,
                    current_state: EnvLifecycleState::Stopping,
                }),
                other => Err(CoreError::new(
                    ErrorCode::ConflictOperation,
                    format!("环境当前为 {:?}，无需或无法执行停服", other),
                )),
            },
            OperationKind::MarkStopped => {
                env.state = EnvLifecycleState::Stopped;
                env.last_reliable_state = EnvLifecycleState::Stopped;
                env.task_stage = None;
                env.runtime_evidence = None;
                Ok(OperationOutcome::Accepted {
                    request_id: req.request_id,
                    env_id: Some(env_id),
                    new_state: Some(EnvLifecycleState::Stopped),
                })
            }
            OperationKind::BeginUpdate => {
                if env.state != EnvLifecycleState::Stopped {
                    return Err(CoreError::new(
                        ErrorCode::ConflictOperation,
                        format!(
                            "更新前必须停服，当前状态 {:?}（阶段: {:?}）",
                            env.state, env.task_stage
                        ),
                    ));
                }
                env.last_reliable_state = EnvLifecycleState::Stopped;
                env.state = EnvLifecycleState::Updating;
                env.task_stage = Some("update_preflight".to_string());
                Ok(OperationOutcome::Accepted {
                    request_id: req.request_id,
                    env_id: Some(env_id),
                    new_state: Some(EnvLifecycleState::Updating),
                })
            }
            OperationKind::CommitSlotUpdate {
                program_root,
                data_root,
                current_slot,
                previous_slot,
                build_number,
            } => {
                if env.state != EnvLifecycleState::Updating
                    && env.state != EnvLifecycleState::Stopped
                {
                    return Err(CoreError::new(
                        ErrorCode::ConflictOperation,
                        format!(
                            "仅 Updating/Stopped 状态可提交更新槽位，当前 {:?}",
                            env.state
                        ),
                    ));
                }
                env.program_root = program_root;
                env.data_root = data_root;
                env.current_slot = current_slot;
                env.previous_slot = previous_slot;
                env.build_number = build_number;
                env.state = EnvLifecycleState::Stopped;
                env.last_reliable_state = EnvLifecycleState::Stopped;
                env.task_stage = None;
                env.last_failure = None;
                Ok(OperationOutcome::Accepted {
                    request_id: req.request_id,
                    env_id: Some(env_id),
                    new_state: Some(EnvLifecycleState::Stopped),
                })
            }
            OperationKind::BeginRestore => {
                if env.state != EnvLifecycleState::Stopped {
                    return Err(CoreError::new(
                        ErrorCode::ConflictOperation,
                        format!("恢复前必须停服，当前状态 {:?}", env.state),
                    ));
                }
                env.last_reliable_state = EnvLifecycleState::Stopped;
                env.state = EnvLifecycleState::Restoring;
                env.task_stage = Some("restore_preflight".to_string());
                Ok(OperationOutcome::Accepted {
                    request_id: req.request_id,
                    env_id: Some(env_id),
                    new_state: Some(EnvLifecycleState::Restoring),
                })
            }
            OperationKind::Rename { new_name } => {
                ensure_stopped(env, "重命名")?;
                if new_name.trim().is_empty() {
                    return Err(CoreError::with_field(
                        ErrorCode::PathEmpty,
                        "display_name",
                        "显示名称不能为空",
                    ));
                }
                // Stable env_id, fixed_port, local_hostname and authorizations remain untouched
                env.display_name = new_name.trim().to_string();
                Ok(OperationOutcome::Accepted {
                    request_id: req.request_id,
                    env_id: Some(env_id),
                    new_state: Some(env.state),
                })
            }
            OperationKind::ChangePort { new_port, .. } => {
                ensure_stopped(env, "修改端口")?;
                if new_port < 1024 {
                    return Err(CoreError::with_field(
                        ErrorCode::PortInUse,
                        "fixed_port",
                        "端口号必须大于等于 1024",
                    ));
                }
                env.fixed_port = new_port;
                Ok(OperationOutcome::Accepted {
                    request_id: req.request_id,
                    env_id: Some(env_id),
                    new_state: Some(env.state),
                })
            }
            OperationKind::EditFiles => {
                ensure_stopped(env, "编辑环境文件")?;
                Ok(OperationOutcome::Accepted {
                    request_id: req.request_id,
                    env_id: Some(env_id),
                    new_state: Some(env.state),
                })
            }
            OperationKind::ToggleLanShare { enabled } => {
                // LAN sharing toggle is launcher-level and takes effect immediately without stopping ST;
                // existing device allowlist is preserved when disabling.
                env.lan_shared = enabled;
                Ok(OperationOutcome::Accepted {
                    request_id: req.request_id,
                    env_id: Some(env_id),
                    new_state: Some(env.state),
                })
            }
            OperationKind::BeginGlobalExit | OperationKind::RevokeDevice { .. } => unreachable!(),
        }
    }
}

fn ensure_stopped(env: &EnvironmentRecord, action: &str) -> Result<(), CoreError> {
    if env.state != EnvLifecycleState::Stopped {
        return Err(CoreError::new(
            ErrorCode::EnvNotStopped,
            format!(
                "操作“{action}”仅允许在环境已停止时执行，当前状态为 {:?}（阶段: {:?}）",
                env.state, env.task_stage
            ),
        ));
    }
    Ok(())
}

/// Normalizes a host path to detect duplicates and symlink/junction aliases.
fn canonical_compare_key(raw: &str) -> String {
    let p = Path::new(raw);
    let resolved = fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let s = resolved.to_string_lossy().replace('\\', "/");
    // Strip Windows extended-length prefix \\?\ if present
    let stripped = s.strip_prefix("//?/").unwrap_or(&s);
    let trimmed = stripped.trim_end_matches('/');
    #[cfg(windows)]
    {
        trimmed.to_lowercase()
    }
    #[cfg(not(windows))]
    {
        trimmed.to_string()
    }
}

fn paths_overlap(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    let a_prefix = format!("{a}/");
    let b_prefix = format!("{b}/");
    a.starts_with(&b_prefix) || b.starts_with(&a_prefix)
}
