#[cfg(not(windows))]
fn main() {
    eprintln!("tavern-daemon is Windows-only");
    std::process::exit(1);
}

#[cfg(windows)]
mod ipc;
#[cfg(windows)]
mod lan_gateway;
#[cfg(windows)]
mod win_proc;

#[cfg(windows)]
mod app {
    use std::collections::{BTreeMap, BTreeSet, HashMap};
    use std::env;
    use std::fs;
    use std::net::{TcpListener, TcpStream};
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, ExitCode};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use rand_core::{OsRng, RngCore};
    use serde::{Deserialize, Serialize};
    use sha2::{Digest, Sha256};

    use tavern_core::backup::{export_manual_backup, restore_backup, BackupExportOptions};
    use tavern_core::error::{ApiResponse, CoreError, ErrorCode};
    use tavern_core::files_diag::{
        build_delete_warning, safe_write_managed_file, DiagnosticEntry, DiagnosticRingBuffer,
        DEFAULT_DIAGNOSTIC_MAX_ENTRIES,
    };
    use tavern_core::manifest::{
        TargetArch, TargetPlatform, TargetSpec, FIXED_NODE_VERSION, SUPPORTED_ST_VERSION,
    };
    use tavern_core::pairing::{
        ChallengeResponse, HostIdentity, PairingClaim, PairingManager, PendingPairingStatus,
        RemoteAction, PAIRING_PROTOCOL_VERSION,
    };
    use tavern_core::signing::{SignedBundleEnvelope, TrustedKeyRing};
    use tavern_core::state::{
        DeviceRole, EnvLifecycleState, EnvironmentRecord, FailureRecord, OperationArbiter,
        OperationKind, OperationOutcome, OperationRequest, RuntimeEvidence, StateDocument,
        StateStore,
    };
    use tavern_core::tunnel::{EncryptedStream, TUNNEL_MAGIC};
    use tavern_core::update::{
        evaluate_st_update_preflight, execute_st_update_transaction, UpdateFaultPoint,
    };

    use crate::ipc::{
        constant_time_eq, read_http_request, write_http_response, HttpRequest, HttpResponse,
    };
    use crate::lan_gateway::{
        proxy_to_local_st, read_lan_http_request, write_lan_http_response, LanTransport,
    };
    use crate::win_proc::{
        inspect_process, is_loopback_port_free, list_lan_ipv4_candidates, probe_http_get,
        send_ctrl_c_helper, spawn_hidden_console_node, tcp_listener_owner_pid, verified_force_kill,
        ForceKillResult, SingleInstanceGuard,
    };

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const DEFAULT_LAN_PORT: u16 = 29741;

    #[derive(Debug, Clone)]
    struct ManagedChild {
        pid: u32,
        creation_time_100ns: u64,
        exe_path: String,
        port: u16,
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    struct FaultEvent {
        fault_id: String,
        unix_ts: u64,
        env_id: String,
        display_name: String,
        pid: u32,
        exit_code: Option<u32>,
        kind: String,
        message: String,
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    struct TakeoverReport {
        taken_over: Vec<String>,
        marked_stopped: Vec<String>,
        needs_inspection: Vec<String>,
    }

    #[derive(Debug, Serialize, Deserialize)]
    struct DaemonEndpoint {
        pid: u32,
        addr: String,
        token: String,
        host_id: String,
        profile_dir: String,
        started_at_unix: u64,
    }

    struct DaemonCtx {
        node_exe: PathBuf,
        self_exe: PathBuf,
        endpoint_path: PathBuf,
        faults_path: PathBuf,
        pairing_path: PathBuf,
        token: String,
        arbiter: OperationArbiter,
        store: StateStore,
        pairing: Mutex<PairingManager>,
        lan_addr: Mutex<Option<String>>,
        children: Mutex<HashMap<String, ManagedChild>>,
        faults: Mutex<Vec<FaultEvent>>,
        diagnostics: Mutex<DiagnosticRingBuffer>,
        takeover: Mutex<TakeoverReport>,
        exit_requested: AtomicBool,
    }

    impl DaemonCtx {
        fn log_diag(
            &self,
            env_id: Option<&str>,
            stage: &str,
            error_code: Option<ErrorCode>,
            message: impl Into<String>,
        ) {
            self.diagnostics.lock().unwrap().push(DiagnosticEntry {
                utc: now_unix().to_string(),
                launcher_version: env!("CARGO_PKG_VERSION").to_string(),
                env_id: env_id.map(str::to_string),
                stage: stage.to_string(),
                error_code,
                message: message.into(),
            });
        }
        fn persist(&self, req_id: &str) {
            let snap = self.arbiter.snapshot();
            let _ = self.store.save_atomic(&snap, req_id);
        }

        fn persist_pairing(&self) {
            let json = {
                let pm = self.pairing.lock().unwrap();
                serde_json::to_string_pretty(&*pm).ok()
            };
            if let Some(json) = json {
                let tmp = self.pairing_path.with_extension("json.tmp");
                if fs::write(&tmp, &json).is_ok() && fs::rename(&tmp, &self.pairing_path).is_err() {
                    let _ = fs::remove_file(&self.pairing_path);
                    let _ = fs::rename(&tmp, &self.pairing_path);
                }
            }
        }

        fn record_fault(&self, ev: FaultEvent) {
            let mut list = self.faults.lock().unwrap();
            list.push(ev);
            if list.len() > 200 {
                let drop_n = list.len() - 200;
                list.drain(0..drop_n);
            }
            if let Ok(json) = serde_json::to_string_pretty(&*list) {
                let _ = fs::write(&self.faults_path, json);
            }
        }

        fn send_graceful_ctrl_c(&self, pid: u32) -> Result<(), String> {
            let status = Command::new(&self.self_exe)
                .arg("--send-ctrl-c")
                .arg(pid.to_string())
                .creation_flags(CREATE_NO_WINDOW)
                .status()
                .map_err(|e| format!("无法启动 Ctrl+C 助手: {e}"))?;
            if !status.success() {
                return Err(format!("Ctrl+C 助手退出码: {:?}", status.code()));
            }
            Ok(())
        }
    }

    #[derive(Deserialize)]
    struct CreateEnvReq {
        env_id: String,
        display_name: String,
        program_root: String,
        data_root: String,
        fixed_port: u16,
        #[serde(default)]
        build_number: Option<u32>,
    }

    #[derive(Deserialize)]
    struct StartEnvReq {
        #[serde(default)]
        request_id: Option<String>,
        #[serde(default)]
        actor_id: Option<String>,
        #[serde(default)]
        config_path: Option<String>,
        #[serde(default)]
        startup_timeout_secs: Option<u64>,
    }

    #[derive(Deserialize)]
    struct StopEnvReq {
        #[serde(default)]
        request_id: Option<String>,
        #[serde(default)]
        actor_id: Option<String>,
        #[serde(default)]
        timeout_secs: Option<u64>,
    }

    #[derive(Deserialize)]
    struct ForceKillReq {
        #[serde(default)]
        request_id: Option<String>,
        #[serde(default)]
        override_pid: Option<u32>,
    }

    #[derive(Deserialize)]
    struct RenameReq {
        display_name: String,
        #[serde(default)]
        request_id: Option<String>,
    }

    #[derive(Deserialize)]
    struct ChangePortReq {
        fixed_port: u16,
        #[serde(default)]
        request_id: Option<String>,
    }

    #[derive(Deserialize)]
    struct ToggleShareReq {
        enabled: bool,
        #[serde(default)]
        request_id: Option<String>,
    }

    #[derive(Deserialize)]
    struct ShutdownReq {
        #[serde(default)]
        request_id: Option<String>,
        #[serde(default)]
        timeout_secs: Option<u64>,
        #[serde(default)]
        confirmed: Option<bool>,
    }

    #[derive(Deserialize)]
    struct LanListenReq {
        #[serde(default)]
        bind: Option<String>,
    }

    #[derive(Deserialize)]
    struct CreateInviteReq {
        #[serde(default)]
        ttl_secs: Option<u64>,
        #[serde(default)]
        lan_addr: Option<String>,
    }

    #[derive(Deserialize)]
    struct ConfirmPairingReq {
        claim: PairingClaim,
        #[serde(default)]
        grant_admin: bool,
        #[serde(default)]
        allowed_env_ids: Vec<String>,
    }

    #[derive(Deserialize)]
    struct ApprovePendingReq {
        #[serde(default)]
        grant_admin: bool,
        #[serde(default)]
        allowed_env_ids: Vec<String>,
    }

    #[derive(Deserialize)]
    struct SetDeviceRoleReq {
        role: DeviceRole,
    }

    #[derive(Deserialize)]
    struct PairingStatusReq {
        device_id: String,
        #[serde(default)]
        machine_fingerprint: String,
    }

    #[derive(Deserialize)]
    struct DeviceEnvReq {
        env_id: String,
    }

    #[derive(Deserialize)]
    struct ChallengeReq {
        device_id: String,
    }

    #[derive(Deserialize)]
    struct WriteFileReq {
        relative_path: String,
        content: String,
        #[serde(default)]
        disclaimer_acknowledged: bool,
    }

    #[derive(Deserialize)]
    struct DiagExportReq {
        out_path: String,
    }

    #[derive(Deserialize)]
    struct DiagRecordReq {
        #[serde(default)]
        env_id: Option<String>,
        stage: String,
        message: String,
    }

    #[derive(Deserialize)]
    struct BackupExportReq {
        out_file: String,
        #[serde(default)]
        include_secrets: bool,
        #[serde(default)]
        redact_text_configs: bool,
        #[serde(default)]
        passphrase: Option<String>,
        #[serde(default)]
        source_platform: Option<TargetPlatform>,
    }

    #[derive(Deserialize)]
    struct BackupRestoreReq {
        backup_file: String,
        #[serde(default)]
        target_platform: Option<TargetPlatform>,
        #[serde(default)]
        passphrase: Option<String>,
        #[serde(default)]
        overwrite_confirmed: bool,
        #[serde(default)]
        available_disk_bytes: Option<u64>,
    }

    #[derive(Deserialize)]
    struct UpdatePreflightReq {
        envelope: SignedBundleEnvelope,
        key_id: String,
        public_key_base64: String,
        #[serde(default)]
        baseline_hashes: BTreeMap<String, String>,
        #[serde(default)]
        available_disk_bytes: Option<u64>,
    }

    #[derive(Deserialize)]
    struct UpdateExecuteReq {
        envelope: SignedBundleEnvelope,
        archive_path: String,
        key_id: String,
        public_key_base64: String,
        slots_root: String,
        #[serde(default)]
        available_disk_bytes: Option<u64>,
        #[serde(default)]
        local_edits_confirmed: bool,
        #[serde(default)]
        has_local_edits: bool,
        #[serde(default)]
        fault: Option<String>,
    }

    fn now_unix() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }

    fn random_hex(bytes_len: usize) -> String {
        let mut buf = vec![0u8; bytes_len];
        OsRng.fill_bytes(&mut buf);
        hex::encode(buf)
    }

    fn json_ok<T: Serialize>(data: T) -> HttpResponse {
        HttpResponse::json(
            200,
            "OK",
            serde_json::to_string(&ApiResponse::success(data)).unwrap(),
        )
    }

    fn json_err(status: u16, reason: &'static str, err: CoreError) -> HttpResponse {
        HttpResponse::json(
            status,
            reason,
            serde_json::to_string(&ApiResponse::<()>::failure(err)).unwrap(),
        )
    }

    fn install_cache(ctx: &DaemonCtx) -> PathBuf {
        ctx.endpoint_path.with_file_name("st-cache")
    }

    fn install_bundle(
        ctx: &Arc<DaemonCtx>,
        id: &str,
        body: &str,
    ) -> Result<serde_json::Value, CoreError> {
        use tavern_core::install::{Install, InstallOptions};
        let opts: InstallOptions = serde_json::from_str(body)
            .map_err(|_| CoreError::new(ErrorCode::InvalidJson, "安装参数错误"))?;
        let offline = opts
            .file
            .map(|path| {
                if !path.is_absolute()
                    || !path
                        .to_string_lossy()
                        .to_ascii_lowercase()
                        .ends_with(".zip")
                    || !path.is_file()
                {
                    return Err(CoreError::new(
                        ErrorCode::InvalidEntryPath,
                        "请选择本机 ZIP 文件。",
                    ));
                }
                fs::File::open(path)
                    .map_err(|_| CoreError::new(ErrorCode::IoError, "无法打开所选整包。"))
            })
            .transpose()?;
        let env = ctx
            .arbiter
            .snapshot()
            .environments
            .remove(id)
            .ok_or_else(|| CoreError::new(ErrorCode::EnvironmentNotFound, "找不到环境"))?;
        let ticket = OperationRequest {
            request_id: format!("install-{}", random_hex(6)),
            target_env_id: Some(id.to_string()),
            actor_id: "desktop".into(),
            kind: OperationKind::BeginUpdate,
        };
        ctx.arbiter.execute(ticket)?;
        let finish = |ctx: &DaemonCtx, id: &str| {
            let req_id = format!("install-finish-{}", random_hex(6));
            let _ = ctx.arbiter.execute(OperationRequest {
                request_id: req_id.clone(),
                target_env_id: Some(id.into()),
                actor_id: "desktop".into(),
                kind: OperationKind::MarkStopped,
            });
            ctx.persist(&req_id);
        };
        let worker = Arc::clone(ctx);
        let id_copy = id.to_string();
        let result = Install {
            env_id: id.into(),
            root: env.program_root.into(),
            cache: install_cache(ctx),
            target: TargetSpec::windows_x64(),
            urls: opts.urls,
            source: opts.source,
            mirror: opts.mirror,
            offline,
        }
        .start(move || finish(&worker, &id_copy));
        if result.is_err() {
            finish(ctx, id);
        }
        result
    }

    fn handle_start(ctx: &Arc<DaemonCtx>, env_id: &str, body: &str) -> HttpResponse {
        let req_data: StartEnvReq = serde_json::from_str(body).unwrap_or(StartEnvReq {
            request_id: None,
            actor_id: None,
            config_path: None,
            startup_timeout_secs: None,
        });
        let req_id = req_data
            .request_id
            .unwrap_or_else(|| format!("start-{}", random_hex(6)));
        let actor_id = req_data.actor_id.unwrap_or_else(|| "desktop".to_string());

        let snap = ctx.arbiter.snapshot();
        let Some(env_rec) = snap.environments.get(env_id).cloned() else {
            return json_err(
                404,
                "Not Found",
                CoreError::new(
                    ErrorCode::EnvironmentNotFound,
                    format!("找不到环境: {env_id}"),
                ),
            );
        };

        // Precheck external port occupancy ONLY when stopped
        let port_occupied = if env_rec.state == EnvLifecycleState::Stopped {
            !is_loopback_port_free(env_rec.fixed_port)
                || tcp_listener_owner_pid(env_rec.fixed_port).is_some()
        } else {
            false
        };

        let outcome = match ctx.arbiter.execute(OperationRequest {
            request_id: req_id.clone(),
            target_env_id: Some(env_id.to_string()),
            actor_id,
            kind: OperationKind::Start {
                port_externally_occupied: port_occupied,
            },
        }) {
            Ok(o) => o,
            Err(e) => {
                ctx.persist(&req_id);
                return json_err(409, "Conflict", e);
            }
        };

        if let OperationOutcome::Reused { current_state, .. } = outcome {
            let pid = ctx.children.lock().unwrap().get(env_id).map(|c| c.pid);
            return json_ok(serde_json::json!({
                "outcome": "reused",
                "env_id": env_id,
                "state": current_state,
                "pid": pid,
                "origin": format!("http://{}:{}", env_rec.local_hostname, env_rec.fixed_port),
            }));
        }

        ctx.persist(&req_id);

        // Prepare paths
        let stock_dir = PathBuf::from(&env_rec.program_root).join("stock");
        let work_dir = if stock_dir.join("server.js").is_file() {
            stock_dir
        } else {
            PathBuf::from(&env_rec.program_root)
        };
        let data_dir = PathBuf::from(&env_rec.data_root);
        let _ = fs::create_dir_all(&data_dir);

        let config_path = req_data
            .config_path
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(&env_rec.program_root).join("config.yaml"));
        if !config_path.is_file() {
            let default_cfg = work_dir.join("default/config.yaml");
            if let Ok(raw) = fs::read_to_string(&default_cfg) {
                let sanitized = raw
                    .replace("autoUpdate: true", "autoUpdate: false")
                    .replace("autoDownload: true", "autoDownload: false")
                    .replace(
                        "enableServerPluginsAutoUpdate: true",
                        "enableServerPluginsAutoUpdate: false",
                    );
                let _ = fs::write(&config_path, sanitized);
            }
        }

        let log_path = PathBuf::from(&env_rec.program_root).join("server.log");
        let argv = vec![
            "server.js".to_string(),
            "--listen=false".to_string(),
            "--browserLaunchEnabled=false".to_string(),
            "--configPath".to_string(),
            config_path.to_string_lossy().into_owned(),
            "--dataRoot".to_string(),
            data_dir.to_string_lossy().into_owned(),
            "--port".to_string(),
            env_rec.fixed_port.to_string(),
        ];

        let spawned = match spawn_hidden_console_node(&ctx.node_exe, &work_dir, &argv, &log_path) {
            Ok(s) => s,
            Err(msg) => {
                let fail = FailureRecord {
                    stage: "spawning_node".to_string(),
                    code: ErrorCode::IoError,
                    message: msg.clone(),
                    retryable_actions: vec!["retry_start".to_string()],
                };
                let _ = ctx.arbiter.execute(OperationRequest {
                    request_id: format!("{req_id}-fail"),
                    target_env_id: Some(env_id.to_string()),
                    actor_id: "daemon".to_string(),
                    kind: OperationKind::MarkFailed { failure: fail },
                });
                ctx.persist(&req_id);
                return json_err(
                    500,
                    "Internal Server Error",
                    CoreError::new(ErrorCode::IoError, msg),
                );
            }
        };

        let pid = spawned.pid;
        let creation_time = spawned.creation_time_100ns;
        let exe_path = spawned.exe_path.clone();

        ctx.children.lock().unwrap().insert(
            env_id.to_string(),
            ManagedChild {
                pid,
                creation_time_100ns: creation_time,
                exe_path: exe_path.clone(),
                port: env_rec.fixed_port,
            },
        );

        let _ = ctx.arbiter.execute(OperationRequest {
            request_id: format!("{req_id}-stage1"),
            target_env_id: Some(env_id.to_string()),
            actor_id: "daemon".to_string(),
            kind: OperationKind::UpdateStage {
                stage: "compiling_or_starting".to_string(),
            },
        });

        let timeout = Duration::from_secs(req_data.startup_timeout_secs.unwrap_or(150));
        let begin = Instant::now();
        let mut http_ready = false;
        let mut page_verified = false;
        let mut last_err = String::new();

        while begin.elapsed() < timeout {
            // Check process still alive
            match inspect_process(pid) {
                Some(info) if info.alive => {}
                other => {
                    last_err = format!(
                        "Node 进程提前退出 (pid={pid}, exit={:?})",
                        other.and_then(|i| i.exit_code)
                    );
                    break;
                }
            }

            if tcp_listener_owner_pid(env_rec.fixed_port) == Some(pid) {
                if !http_ready {
                    if let Ok((status, ver_body)) = probe_http_get(
                        env_rec.fixed_port,
                        &env_rec.local_hostname,
                        "/version",
                        Duration::from_secs(2),
                    ) {
                        if status == 200 && ver_body.contains(SUPPORTED_ST_VERSION) {
                            http_ready = true;
                            let _ = ctx.arbiter.execute(OperationRequest {
                                request_id: format!("{req_id}-stage2"),
                                target_env_id: Some(env_id.to_string()),
                                actor_id: "daemon".to_string(),
                                kind: OperationKind::UpdateStage {
                                    stage: "http_ready".to_string(),
                                },
                            });
                        } else if status == 401 || status == 403 {
                            // User-accounts mode protects /version behind requireLoginMiddleware;
                            // verify ST's /login?noauto=1 page directly (noauto prevents single-user 302).
                            if let Ok((200, login_body)) = probe_http_get(
                                env_rec.fixed_port,
                                &env_rec.local_hostname,
                                "/login?noauto=1",
                                Duration::from_secs(3),
                            ) {
                                if login_body.contains("SillyTavern")
                                    && (login_body.contains("login")
                                        || login_body.contains("Login"))
                                {
                                    http_ready = true;
                                    page_verified = true;
                                    let _ = ctx.arbiter.execute(OperationRequest {
                                        request_id: format!("{req_id}-stage2"),
                                        target_env_id: Some(env_id.to_string()),
                                        actor_id: "daemon".to_string(),
                                        kind: OperationKind::UpdateStage {
                                            stage: "http_ready_login_page".to_string(),
                                        },
                                    });
                                    break;
                                }
                            }
                        }
                    }
                }
                if http_ready && !page_verified {
                    if let Ok((status, home_body)) = probe_http_get(
                        env_rec.fixed_port,
                        &env_rec.local_hostname,
                        "/",
                        Duration::from_secs(3),
                    ) {
                        if (status == 200 || status == 302)
                            && (home_body.contains("SillyTavern")
                                || home_body.contains("login")
                                || home_body.contains("send_textarea"))
                        {
                            page_verified = true;
                            break;
                        }
                    }
                }
            }
            thread::sleep(Duration::from_millis(250));
        }

        if !page_verified {
            // Clean up half-started process if still alive
            let _ = verified_force_kill(pid, creation_time, &exe_path);
            ctx.children.lock().unwrap().remove(env_id);
            let msg = if last_err.is_empty() {
                format!(
                    "启动超时 ({}s)，未通过进程归属与页面就绪校验",
                    timeout.as_secs()
                )
            } else {
                last_err
            };
            let fail = FailureRecord {
                stage: if http_ready {
                    "verifying_page".to_string()
                } else {
                    "compiling_or_starting".to_string()
                },
                code: ErrorCode::IoError,
                message: msg.clone(),
                retryable_actions: vec!["retry_start".to_string(), "view_log".to_string()],
            };
            let _ = ctx.arbiter.execute(OperationRequest {
                request_id: format!("{req_id}-timeout"),
                target_env_id: Some(env_id.to_string()),
                actor_id: "daemon".to_string(),
                kind: OperationKind::MarkFailed { failure: fail },
            });
            ctx.persist(&req_id);
            return json_err(
                500,
                "Internal Server Error",
                CoreError::new(ErrorCode::IoError, msg),
            );
        }

        let elapsed_ms = begin.elapsed().as_millis() as u64;
        let evidence = RuntimeEvidence {
            pid,
            executable_path: exe_path,
            working_dir: work_dir.to_string_lossy().into_owned(),
            listening_addr: format!("127.0.0.1:{}", env_rec.fixed_port),
            started_at_utc: now_unix().to_string(),
            process_creation_id: Some(creation_time),
        };
        let _ = ctx.arbiter.execute(OperationRequest {
            request_id: format!("{req_id}-running"),
            target_env_id: Some(env_id.to_string()),
            actor_id: "daemon".to_string(),
            kind: OperationKind::MarkRunning { evidence },
        });
        ctx.persist(&req_id);

        json_ok(serde_json::json!({
            "outcome": "accepted",
            "env_id": env_id,
            "pid": pid,
            "port": env_rec.fixed_port,
            "local_hostname": env_rec.local_hostname,
            "origin": format!("http://{}:{}", env_rec.local_hostname, env_rec.fixed_port),
            "ready_ms": elapsed_ms,
        }))
    }

    fn stop_single_env(
        ctx: &Arc<DaemonCtx>,
        env_id: &str,
        req_id: &str,
        actor_id: &str,
        timeout_secs: u64,
    ) -> Result<serde_json::Value, CoreError> {
        let _ = ctx.arbiter.execute(OperationRequest {
            request_id: req_id.to_string(),
            target_env_id: Some(env_id.to_string()),
            actor_id: actor_id.to_string(),
            kind: OperationKind::Stop,
        })?;
        ctx.persist(req_id);

        let child = ctx.children.lock().unwrap().get(env_id).cloned();
        let Some(c) = child else {
            let _ = ctx.arbiter.execute(OperationRequest {
                request_id: format!("{req_id}-done"),
                target_env_id: Some(env_id.to_string()),
                actor_id: "daemon".to_string(),
                kind: OperationKind::MarkStopped,
            });
            ctx.persist(req_id);
            return Ok(
                serde_json::json!({ "env_id": env_id, "stopped": true, "timed_out": false }),
            );
        };

        // Check if already exited before sending Ctrl+C
        if let Some(info) = inspect_process(c.pid) {
            if info.alive && info.creation_time_100ns == c.creation_time_100ns {
                let _ = ctx.send_graceful_ctrl_c(c.pid);
            }
        }

        let begin = Instant::now();
        let timeout = Duration::from_secs(timeout_secs);
        let mut exited = false;
        let mut exit_code = None;
        while begin.elapsed() <= timeout {
            match inspect_process(c.pid) {
                Some(info) if info.alive && info.creation_time_100ns == c.creation_time_100ns => {
                    thread::sleep(Duration::from_millis(150));
                }
                other => {
                    exit_code = other.and_then(|i| i.exit_code);
                    if tcp_listener_owner_pid(c.port).is_none() {
                        exited = true;
                        break;
                    }
                    thread::sleep(Duration::from_millis(150));
                }
            }
        }

        if exited {
            ctx.children.lock().unwrap().remove(env_id);
            let _ = ctx.arbiter.execute(OperationRequest {
                request_id: format!("{req_id}-done"),
                target_env_id: Some(env_id.to_string()),
                actor_id: "daemon".to_string(),
                kind: OperationKind::MarkStopped,
            });
            ctx.persist(req_id);
            Ok(serde_json::json!({
                "env_id": env_id,
                "pid": c.pid,
                "stopped": true,
                "timed_out": false,
                "exit_code": exit_code,
                "port_released": tcp_listener_owner_pid(c.port).is_none(),
                "waited_ms": begin.elapsed().as_millis() as u64,
            }))
        } else {
            // Timeout does NOT auto-force-kill! Mark waiting so user decides.
            let _ = ctx.arbiter.execute(OperationRequest {
                request_id: format!("{req_id}-wait"),
                target_env_id: Some(env_id.to_string()),
                actor_id: "daemon".to_string(),
                kind: OperationKind::UpdateStage {
                    stage: "stop_timeout_waiting".to_string(),
                },
            });
            ctx.persist(req_id);
            Ok(serde_json::json!({
                "env_id": env_id,
                "pid": c.pid,
                "stopped": false,
                "timed_out": true,
                "waited_ms": begin.elapsed().as_millis() as u64,
                "message": "停服超时，默认继续等待；可由用户手动确认强制结束剩余受管环境",
            }))
        }
    }

    fn handle_force_kill(ctx: &Arc<DaemonCtx>, env_id: &str, body: &str) -> HttpResponse {
        let req_data: ForceKillReq = serde_json::from_str(body).unwrap_or(ForceKillReq {
            request_id: None,
            override_pid: None,
        });
        let req_id = req_data
            .request_id
            .unwrap_or_else(|| format!("kill-{}", random_hex(6)));

        let child = ctx.children.lock().unwrap().get(env_id).cloned();
        let Some(c) = child else {
            return json_ok(serde_json::json!({
                "env_id": env_id,
                "result": "already_exited",
                "killed": false,
            }));
        };
        let target_pid = req_data.override_pid.unwrap_or(c.pid);

        match verified_force_kill(target_pid, c.creation_time_100ns, &c.exe_path) {
            Ok(ForceKillResult::Killed) => {
                ctx.children.lock().unwrap().remove(env_id);
                let _ = ctx.arbiter.execute(OperationRequest {
                    request_id: format!("{req_id}-killed"),
                    target_env_id: Some(env_id.to_string()),
                    actor_id: "desktop".to_string(),
                    kind: OperationKind::MarkStopped,
                });
                ctx.persist(&req_id);
                json_ok(serde_json::json!({
                    "env_id": env_id,
                    "pid": target_pid,
                    "result": "killed",
                    "killed": true,
                }))
            }
            Ok(ForceKillResult::AlreadyExited) => {
                ctx.children.lock().unwrap().remove(env_id);
                let _ = ctx.arbiter.execute(OperationRequest {
                    request_id: format!("{req_id}-exited"),
                    target_env_id: Some(env_id.to_string()),
                    actor_id: "desktop".to_string(),
                    kind: OperationKind::MarkStopped,
                });
                ctx.persist(&req_id);
                json_ok(serde_json::json!({
                    "env_id": env_id,
                    "pid": target_pid,
                    "result": "already_exited",
                    "killed": false,
                }))
            }
            Ok(ForceKillResult::OwnershipMismatch(reason)) => json_err(
                409,
                "Conflict",
                CoreError::new(ErrorCode::ConflictOperation, reason),
            ),
            Err(e) => json_err(
                500,
                "Internal Server Error",
                CoreError::new(ErrorCode::IoError, e),
            ),
        }
    }

    fn handle_shutdown(ctx: &Arc<DaemonCtx>, body: &str) -> HttpResponse {
        let req_data: ShutdownReq = serde_json::from_str(body).unwrap_or(ShutdownReq {
            request_id: None,
            timeout_secs: None,
            confirmed: None,
        });
        let req_id = req_data
            .request_id
            .unwrap_or_else(|| format!("exit-{}", random_hex(6)));
        let timeout_secs = req_data.timeout_secs.unwrap_or(30);

        let _ = ctx.arbiter.execute(OperationRequest {
            request_id: req_id.clone(),
            target_env_id: None,
            actor_id: "desktop".to_string(),
            kind: OperationKind::BeginGlobalExit,
        });

        let active_ids: Vec<String> = ctx.children.lock().unwrap().keys().cloned().collect();
        let mut results = Vec::new();
        let mut remaining = Vec::new();
        for id in active_ids {
            match stop_single_env(ctx, &id, &format!("{req_id}-{id}"), "desktop", timeout_secs) {
                Ok(v) => {
                    if v.get("timed_out").and_then(|b| b.as_bool()) == Some(true) {
                        remaining.push(id);
                    }
                    results.push(v);
                }
                Err(e) => {
                    results.push(serde_json::json!({ "env_id": id, "error": e.message }));
                }
            }
        }

        if remaining.is_empty() {
            ctx.persist(&req_id);
            ctx.exit_requested.store(true, Ordering::SeqCst);
            json_ok(serde_json::json!({
                "exiting": true,
                "timed_out": false,
                "stopped_instances": results,
            }))
        } else {
            json_ok(serde_json::json!({
                "exiting": false,
                "timed_out": true,
                "remaining": remaining,
                "results": results,
            }))
        }
    }

    fn dispatch(ctx: &Arc<DaemonCtx>, req: HttpRequest) -> HttpResponse {
        // Block any cross-origin browser request (ST pages / extensions cannot invoke daemon API)
        if req.headers.contains_key("origin") {
            return json_err(
                403,
                "Forbidden",
                CoreError::new(
                    ErrorCode::ConflictOperation,
                    "拒绝来自网页或扩展的跨源管理请求",
                ),
            );
        }

        let supplied = req
            .headers
            .get("x-tavern-control-token")
            .map(String::as_str)
            .unwrap_or("");
        if !constant_time_eq(supplied, &ctx.token) {
            return json_err(
                401,
                "Unauthorized",
                CoreError::new(ErrorCode::SignatureInvalid, "缺少或无效的后台控制令牌"),
            );
        }

        let segs: Vec<&str> = req
            .path
            .trim_matches('/')
            .split('/')
            .filter(|s| !s.is_empty())
            .collect();

        match (req.method.as_str(), segs.as_slice()) {
            ("GET", ["api", "v1", "health"]) => json_ok(serde_json::json!({
                "pid": std::process::id(),
                "core_version": env!("CARGO_PKG_VERSION"),
                "active_children": ctx.children.lock().unwrap().len(),
                "takeover": *ctx.takeover.lock().unwrap(),
            })),
            ("GET", ["api", "v1", "faults"]) => json_ok(serde_json::json!({
                "faults": *ctx.faults.lock().unwrap(),
                "takeover": *ctx.takeover.lock().unwrap(),
            })),
            ("GET", ["api", "v1", "installer"]) => {
                match tavern_core::install::status(&install_cache(ctx), &TargetSpec::windows_x64())
                {
                    Ok(info) => json_ok(info),
                    Err(err) => json_err(500, "Internal Server Error", err),
                }
            }
            ("POST", ["api", "v1", "environments", id, "install"]) => {
                match install_bundle(ctx, id, req.body.trim_start_matches('\u{feff}')) {
                    Ok(info) => json_ok(info),
                    Err(err) => json_err(409, "Conflict", err),
                }
            }
            ("GET", ["api", "v1", "environments"]) => {
                let mut data = serde_json::json!(ctx.arbiter.snapshot());
                if let Some(items) = data["environments"].as_object_mut() {
                    for env in items.values_mut() {
                        let root = PathBuf::from(env["program_root"].as_str().unwrap_or_default());
                        env["installed"] = serde_json::json!(
                            root.join("stock/server.js").is_file()
                                || root.join("server.js").is_file()
                        );
                    }
                }
                json_ok(data)
            }
            ("POST", ["api", "v1", "environments"]) => {
                let mut parsed: CreateEnvReq =
                    match serde_json::from_str(req.body.trim_start_matches('\u{feff}')) {
                        Ok(v) => v,
                        Err(e) => {
                            return json_err(
                                400,
                                "Bad Request",
                                CoreError::new(ErrorCode::InvalidJson, e.to_string()),
                            )
                        }
                    };
                if parsed.data_root.is_empty() && parsed.program_root.is_empty() {
                    let id = &parsed.env_id;
                    if id.is_empty()
                        || id.len() > 60
                        || !id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
                    {
                        return json_err(
                            400,
                            "Bad Request",
                            CoreError::new(ErrorCode::PathInvalidChar, "环境 ID 无效"),
                        );
                    }
                    let base_dir = ctx.endpoint_path.with_file_name("environments").join(id);
                    parsed.data_root = base_dir.join("data").to_string_lossy().into_owned();
                    parsed.program_root = base_dir.join("program").to_string_lossy().into_owned();
                }
                let rec = EnvironmentRecord {
                    env_id: parsed.env_id.clone(),
                    display_name: parsed.display_name,
                    app_id: "sillytavern".to_string(),
                    st_version: SUPPORTED_ST_VERSION.to_string(),
                    build_number: parsed.build_number.unwrap_or(1),
                    program_root: parsed.program_root,
                    data_root: parsed.data_root,
                    fixed_port: parsed.fixed_port,
                    local_hostname: format!("st-{}.localhost", parsed.env_id),
                    lan_shared: false,
                    current_slot: Some("slot-1".to_string()),
                    previous_slot: None,
                    state: EnvLifecycleState::Stopped,
                    task_stage: None,
                    last_reliable_state: EnvLifecycleState::Stopped,
                    last_failure: None,
                    runtime_evidence: None,
                };
                match ctx.arbiter.create_environment(rec) {
                    Ok(created) => {
                        ctx.persist(&format!("create-{}", created.env_id));
                        json_ok(created)
                    }
                    Err(e) => json_err(409, "Conflict", e),
                }
            }
            ("POST", ["api", "v1", "environments", env_id, "start"]) => {
                handle_start(ctx, env_id, req.body.trim_start_matches('\u{feff}'))
            }
            ("POST", ["api", "v1", "environments", env_id, "stop"]) => {
                let parsed: StopEnvReq = serde_json::from_str(
                    req.body.trim_start_matches('\u{feff}'),
                )
                .unwrap_or(StopEnvReq {
                    request_id: None,
                    actor_id: None,
                    timeout_secs: None,
                });
                let req_id = parsed
                    .request_id
                    .unwrap_or_else(|| format!("stop-{}", random_hex(6)));
                let actor = parsed.actor_id.unwrap_or_else(|| "desktop".to_string());
                match stop_single_env(
                    ctx,
                    env_id,
                    &req_id,
                    &actor,
                    parsed.timeout_secs.unwrap_or(30),
                ) {
                    Ok(val) => json_ok(val),
                    Err(e) => json_err(409, "Conflict", e),
                }
            }
            ("POST", ["api", "v1", "environments", env_id, "delete"]) => {
                match ctx.arbiter.delete_environment(env_id) {
                    Ok(removed) => {
                        // Conservative delete: remove managed program directory only; preserve user data_root!
                        let prog = PathBuf::from(&removed.program_root);
                        if prog.is_dir() {
                            let _ = fs::remove_dir_all(&prog);
                        }
                        ctx.persist(&format!("del-{env_id}"));
                        json_ok(serde_json::json!({
                            "env_id": env_id,
                            "deleted": true,
                            "data_root_preserved": removed.data_root,
                        }))
                    }
                    Err(e) => json_err(409, "Conflict", e),
                }
            }
            ("POST", ["api", "v1", "environments", env_id, "force-kill"]) => {
                handle_force_kill(ctx, env_id, req.body.trim_start_matches('\u{feff}'))
            }
            ("POST", ["api", "v1", "environments", env_id, "rename"]) => {
                let parsed: RenameReq =
                    match serde_json::from_str(req.body.trim_start_matches('\u{feff}')) {
                        Ok(v) => v,
                        Err(e) => {
                            return json_err(
                                400,
                                "Bad Request",
                                CoreError::new(ErrorCode::InvalidJson, e.to_string()),
                            )
                        }
                    };
                let req_id = parsed
                    .request_id
                    .unwrap_or_else(|| format!("ren-{}", random_hex(6)));
                match ctx.arbiter.execute(OperationRequest {
                    request_id: req_id.clone(),
                    target_env_id: Some((*env_id).to_string()),
                    actor_id: "desktop".to_string(),
                    kind: OperationKind::Rename {
                        new_name: parsed.display_name,
                    },
                }) {
                    Ok(o) => {
                        ctx.persist(&req_id);
                        json_ok(o)
                    }
                    Err(e) => json_err(409, "Conflict", e),
                }
            }
            ("POST", ["api", "v1", "environments", env_id, "change-port"]) => {
                let parsed: ChangePortReq =
                    match serde_json::from_str(req.body.trim_start_matches('\u{feff}')) {
                        Ok(v) => v,
                        Err(e) => {
                            return json_err(
                                400,
                                "Bad Request",
                                CoreError::new(ErrorCode::InvalidJson, e.to_string()),
                            )
                        }
                    };
                let req_id = parsed
                    .request_id
                    .unwrap_or_else(|| format!("port-{}", random_hex(6)));
                let occupied = !is_loopback_port_free(parsed.fixed_port);
                match ctx.arbiter.execute(OperationRequest {
                    request_id: req_id.clone(),
                    target_env_id: Some((*env_id).to_string()),
                    actor_id: "desktop".to_string(),
                    kind: OperationKind::ChangePort {
                        new_port: parsed.fixed_port,
                        port_externally_occupied: occupied,
                    },
                }) {
                    Ok(o) => {
                        ctx.persist(&req_id);
                        json_ok(o)
                    }
                    Err(e) => json_err(409, "Conflict", e),
                }
            }
            ("POST", ["api", "v1", "environments", env_id, "toggle-lan-share"]) => {
                let parsed: ToggleShareReq =
                    match serde_json::from_str(req.body.trim_start_matches('\u{feff}')) {
                        Ok(v) => v,
                        Err(e) => {
                            return json_err(
                                400,
                                "Bad Request",
                                CoreError::new(ErrorCode::InvalidJson, e.to_string()),
                            )
                        }
                    };
                let req_id = parsed
                    .request_id
                    .unwrap_or_else(|| format!("share-{}", random_hex(6)));
                match ctx.arbiter.execute(OperationRequest {
                    request_id: req_id.clone(),
                    target_env_id: Some((*env_id).to_string()),
                    actor_id: "desktop".to_string(),
                    kind: OperationKind::ToggleLanShare {
                        enabled: parsed.enabled,
                    },
                }) {
                    Ok(o) => {
                        ctx.persist(&req_id);
                        json_ok(o)
                    }
                    Err(e) => json_err(409, "Conflict", e),
                }
            }
            ("GET", ["api", "v1", "environments", env_id, "share-restore-preview"]) => {
                let pm = ctx.pairing.lock().unwrap();
                let will_restore = pm.preview_restored_devices_for_env(env_id);
                json_ok(serde_json::json!({
                    "env_id": env_id,
                    "will_restore_devices": will_restore,
                }))
            }
            ("POST", ["api", "v1", "lan", "listen"]) => {
                let parsed: LanListenReq =
                    serde_json::from_str(req.body.trim_start_matches('\u{feff}'))
                        .unwrap_or(LanListenReq { bind: None });
                let result = match parsed.bind {
                    Some(b) => ensure_lan_listener(ctx, &b),
                    None => ensure_lan_listener_default(ctx),
                };
                match result {
                    Ok(addr) => json_ok(serde_json::json!({ "lan_addr": addr })),
                    Err(e) => json_err(
                        500,
                        "Internal Server Error",
                        CoreError::new(ErrorCode::IoError, e),
                    ),
                }
            }
            ("POST", ["api", "v1", "pairing", "invite"]) => {
                let parsed: CreateInviteReq = serde_json::from_str(
                    req.body.trim_start_matches('\u{feff}'),
                )
                .unwrap_or(CreateInviteReq {
                    ttl_secs: None,
                    lan_addr: None,
                });
                let need_listen = ctx.lan_addr.lock().unwrap().is_none();
                if need_listen {
                    if let Err(e) = ensure_lan_listener_default(ctx) {
                        return json_err(
                            500,
                            "Internal Server Error",
                            CoreError::new(ErrorCode::IoError, e),
                        );
                    }
                }
                let bound_addr = ctx
                    .lan_addr
                    .lock()
                    .unwrap()
                    .clone()
                    .unwrap_or_else(|| format!("127.0.0.1:{DEFAULT_LAN_PORT}"));
                let port = bound_addr
                    .rsplit(':')
                    .next()
                    .and_then(|p| p.parse::<u16>().ok())
                    .unwrap_or(DEFAULT_LAN_PORT);
                let discovered = list_lan_ipv4_candidates(port);
                let lan_addr = parsed
                    .lan_addr
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| {
                        if bound_addr.starts_with("0.0.0.0:") {
                            discovered.first().map(|c| c.addr.clone())
                        } else {
                            Some(bound_addr.clone())
                        }
                    })
                    .unwrap_or(bound_addr);
                let mut candidate_addrs: Vec<String> = vec![lan_addr.clone()];
                for item in &discovered {
                    if !candidate_addrs.iter().any(|a| a == &item.addr) {
                        candidate_addrs.push(item.addr.clone());
                    }
                }
                let ttl = parsed.ttl_secs.unwrap_or(180);
                let invite = ctx
                    .pairing
                    .lock()
                    .unwrap()
                    .create_invitation_with_candidates(lan_addr, candidate_addrs, now_unix(), ttl);
                ctx.persist_pairing();
                json_ok(invite)
            }
            ("POST", ["api", "v1", "pairing", "pending", request_id, "approve"]) => {
                let parsed: ApprovePendingReq = serde_json::from_str(
                    req.body.trim_start_matches('\u{feff}'),
                )
                .unwrap_or(ApprovePendingReq {
                    grant_admin: false,
                    allowed_env_ids: Vec::new(),
                });
                let allowed: BTreeSet<String> = parsed.allowed_env_ids.into_iter().collect();
                let res = ctx.pairing.lock().unwrap().approve_pending_request(
                    request_id,
                    parsed.grant_admin,
                    allowed,
                    now_unix(),
                );
                match res {
                    Ok(dev) => {
                        ctx.persist_pairing();
                        json_ok(dev)
                    }
                    Err(e) => json_err(400, "Bad Request", e),
                }
            }
            ("POST", ["api", "v1", "pairing", "pending", request_id, "reject"]) => {
                let res = ctx
                    .pairing
                    .lock()
                    .unwrap()
                    .reject_pending_request(request_id);
                match res {
                    Ok(()) => {
                        ctx.persist_pairing();
                        json_ok(serde_json::json!({ "request_id": request_id, "rejected": true }))
                    }
                    Err(e) => json_err(400, "Bad Request", e),
                }
            }
            ("POST", ["api", "v1", "pairing", "confirm"]) => {
                let parsed: ConfirmPairingReq =
                    match serde_json::from_str(req.body.trim_start_matches('\u{feff}')) {
                        Ok(v) => v,
                        Err(e) => {
                            return json_err(
                                400,
                                "Bad Request",
                                CoreError::new(ErrorCode::InvalidJson, e.to_string()),
                            )
                        }
                    };
                let allowed: BTreeSet<String> = parsed.allowed_env_ids.into_iter().collect();
                let res = ctx.pairing.lock().unwrap().confirm_pairing(
                    &parsed.claim,
                    parsed.grant_admin,
                    allowed,
                    now_unix(),
                );
                match res {
                    Ok(dev) => {
                        ctx.persist_pairing();
                        json_ok(dev)
                    }
                    Err(e) => json_err(403, "Forbidden", e),
                }
            }
            ("GET", ["api", "v1", "pairing", "devices"]) => {
                let pm = ctx.pairing.lock().unwrap();
                let lan_addr = ctx.lan_addr.lock().unwrap().clone();
                let lan_port = lan_addr
                    .as_deref()
                    .and_then(|a| a.rsplit(':').next())
                    .and_then(|p| p.parse::<u16>().ok());
                let lan_candidates = list_lan_ipv4_candidates(lan_port.unwrap_or(DEFAULT_LAN_PORT));
                let pending: Vec<_> = pm
                    .pending_requests
                    .values()
                    .filter(|r| r.status == PendingPairingStatus::Pending)
                    .cloned()
                    .collect();
                json_ok(serde_json::json!({
                    "host": {
                        "host_id": pm.host.host_id,
                        "host_name": pm.host.host_name,
                        "public_key_base64": pm.host.public_key_base64,
                        "fingerprint": pm.host.fingerprint,
                    },
                    "lan_addr": lan_addr,
                    "lan_port": lan_port,
                    "lan_candidates": lan_candidates,
                    "devices": pm.devices,
                    "pending_requests": pending,
                    "active_sessions": pm.sessions.len(),
                }))
            }
            ("POST", ["api", "v1", "pairing", "devices", device_id, "role"]) => {
                let parsed: SetDeviceRoleReq =
                    match serde_json::from_str(req.body.trim_start_matches('\u{feff}')) {
                        Ok(v) => v,
                        Err(e) => {
                            return json_err(
                                400,
                                "Bad Request",
                                CoreError::new(ErrorCode::InvalidJson, e.to_string()),
                            )
                        }
                    };
                let res = ctx
                    .pairing
                    .lock()
                    .unwrap()
                    .set_device_role(device_id, parsed.role);
                match res {
                    Ok(dev) => {
                        ctx.persist_pairing();
                        json_ok(dev)
                    }
                    Err(e) => json_err(400, "Bad Request", e),
                }
            }
            ("POST", ["api", "v1", "pairing", "devices", device_id, "grant-env"]) => {
                let parsed: DeviceEnvReq =
                    match serde_json::from_str(req.body.trim_start_matches('\u{feff}')) {
                        Ok(v) => v,
                        Err(e) => {
                            return json_err(
                                400,
                                "Bad Request",
                                CoreError::new(ErrorCode::InvalidJson, e.to_string()),
                            )
                        }
                    };
                let res = ctx
                    .pairing
                    .lock()
                    .unwrap()
                    .grant_env_access(device_id, &parsed.env_id);
                match res {
                    Ok(()) => {
                        ctx.persist_pairing();
                        json_ok(serde_json::json!({
                            "device_id": device_id,
                            "env_id": parsed.env_id,
                            "granted": true,
                        }))
                    }
                    Err(e) => json_err(400, "Bad Request", e),
                }
            }
            ("POST", ["api", "v1", "pairing", "devices", device_id, "revoke-env"]) => {
                let parsed: DeviceEnvReq =
                    match serde_json::from_str(req.body.trim_start_matches('\u{feff}')) {
                        Ok(v) => v,
                        Err(e) => {
                            return json_err(
                                400,
                                "Bad Request",
                                CoreError::new(ErrorCode::InvalidJson, e.to_string()),
                            )
                        }
                    };
                let res = ctx
                    .pairing
                    .lock()
                    .unwrap()
                    .revoke_env_access(device_id, &parsed.env_id);
                match res {
                    Ok(()) => {
                        ctx.persist_pairing();
                        json_ok(serde_json::json!({
                            "device_id": device_id,
                            "env_id": parsed.env_id,
                            "revoked": true,
                        }))
                    }
                    Err(e) => json_err(400, "Bad Request", e),
                }
            }
            ("POST", ["api", "v1", "pairing", "devices", device_id, "unpair"]) => {
                let res = ctx.pairing.lock().unwrap().unpair_device(device_id);
                match res {
                    Ok(dropped) => {
                        ctx.persist_pairing();
                        json_ok(serde_json::json!({
                            "device_id": device_id,
                            "unpaired": true,
                            "dropped_sessions": dropped,
                        }))
                    }
                    Err(e) => json_err(400, "Bad Request", e),
                }
            }
            ("POST", ["api", "v1", "environments", env_id, "files", "write"]) => {
                let parsed: WriteFileReq =
                    match serde_json::from_str(req.body.trim_start_matches('\u{feff}')) {
                        Ok(v) => v,
                        Err(e) => {
                            return json_err(
                                400,
                                "Bad Request",
                                CoreError::new(ErrorCode::InvalidJson, e.to_string()),
                            )
                        }
                    };
                let snap = ctx.arbiter.snapshot();
                let Some(env_rec) = snap.environments.get(*env_id) else {
                    return json_err(
                        404,
                        "Not Found",
                        CoreError::new(ErrorCode::EnvironmentNotFound, "环境不存在"),
                    );
                };
                match safe_write_managed_file(
                    env_rec,
                    Path::new(&env_rec.data_root),
                    &parsed.relative_path,
                    parsed.content.as_bytes(),
                    parsed.disclaimer_acknowledged,
                ) {
                    Ok(item) => {
                        ctx.log_diag(
                            Some(env_id),
                            "files_write",
                            None,
                            format!("已安全写入受管文件: {}", item.relative_path),
                        );
                        json_ok(item)
                    }
                    Err(e) => {
                        ctx.log_diag(Some(env_id), "files_write", Some(e.code), e.message.clone());
                        json_err(400, "Bad Request", e)
                    }
                }
            }
            ("GET", ["api", "v1", "environments", env_id, "delete-preview"]) => {
                let snap = ctx.arbiter.snapshot();
                let Some(env_rec) = snap.environments.get(*env_id) else {
                    return json_err(
                        404,
                        "Not Found",
                        CoreError::new(ErrorCode::EnvironmentNotFound, "环境不存在"),
                    );
                };
                let preview = build_delete_warning(
                    &env_rec.display_name,
                    &[
                        PathBuf::from(&env_rec.program_root),
                        PathBuf::from(&env_rec.data_root),
                    ],
                );
                json_ok(preview)
            }
            ("GET", ["api", "v1", "diagnostics", "preview"]) => {
                let bundle = ctx.diagnostics.lock().unwrap().preview_redacted_export();
                json_ok(bundle)
            }
            ("POST", ["api", "v1", "diagnostics", "record"]) => {
                let parsed: DiagRecordReq =
                    match serde_json::from_str(req.body.trim_start_matches('\u{feff}')) {
                        Ok(v) => v,
                        Err(e) => {
                            return json_err(
                                400,
                                "Bad Request",
                                CoreError::new(ErrorCode::InvalidJson, e.to_string()),
                            )
                        }
                    };
                ctx.log_diag(
                    parsed.env_id.as_deref(),
                    &parsed.stage,
                    None,
                    parsed.message,
                );
                json_ok(serde_json::json!({ "recorded": true, "redacted": true }))
            }
            ("POST", ["api", "v1", "diagnostics", "export"]) => {
                let parsed: DiagExportReq =
                    match serde_json::from_str(req.body.trim_start_matches('\u{feff}')) {
                        Ok(v) => v,
                        Err(e) => {
                            return json_err(
                                400,
                                "Bad Request",
                                CoreError::new(ErrorCode::InvalidJson, e.to_string()),
                            )
                        }
                    };
                match ctx
                    .diagnostics
                    .lock()
                    .unwrap()
                    .export_to_file(Path::new(&parsed.out_path))
                {
                    Ok(bundle) => json_ok(bundle),
                    Err(e) => json_err(500, "Internal Server Error", e),
                }
            }
            ("POST", ["api", "v1", "environments", env_id, "backup", "export"]) => {
                let parsed: BackupExportReq =
                    match serde_json::from_str(req.body.trim_start_matches('\u{feff}')) {
                        Ok(v) => v,
                        Err(e) => {
                            return json_err(
                                400,
                                "Bad Request",
                                CoreError::new(ErrorCode::InvalidJson, e.to_string()),
                            )
                        }
                    };
                let snap = ctx.arbiter.snapshot();
                let Some(env_rec) = snap.environments.get(*env_id) else {
                    return json_err(
                        404,
                        "Not Found",
                        CoreError::new(ErrorCode::EnvironmentNotFound, "环境不存在"),
                    );
                };
                let opts = BackupExportOptions {
                    include_secrets: parsed.include_secrets,
                    redact_text_configs: parsed.redact_text_configs,
                    passphrase: parsed.passphrase,
                };
                match export_manual_backup(
                    env_rec,
                    parsed.source_platform.unwrap_or(TargetPlatform::Windows),
                    Path::new(&parsed.out_file),
                    &opts,
                ) {
                    Ok(mf) => json_ok(mf),
                    Err(e) => json_err(400, "Bad Request", e),
                }
            }
            ("POST", ["api", "v1", "environments", env_id, "backup", "restore"]) => {
                let parsed: BackupRestoreReq =
                    match serde_json::from_str(req.body.trim_start_matches('\u{feff}')) {
                        Ok(v) => v,
                        Err(e) => {
                            return json_err(
                                400,
                                "Bad Request",
                                CoreError::new(ErrorCode::InvalidJson, e.to_string()),
                            )
                        }
                    };
                let snap = ctx.arbiter.snapshot();
                let Some(env_rec) = snap.environments.get(*env_id) else {
                    return json_err(
                        404,
                        "Not Found",
                        CoreError::new(ErrorCode::EnvironmentNotFound, "环境不存在"),
                    );
                };
                match restore_backup(
                    env_rec,
                    parsed.target_platform.unwrap_or(TargetPlatform::Windows),
                    Path::new(&parsed.backup_file),
                    parsed.passphrase.as_deref(),
                    parsed.overwrite_confirmed,
                    parsed
                        .available_disk_bytes
                        .unwrap_or(10 * 1024 * 1024 * 1024),
                ) {
                    Ok(rep) => json_ok(rep),
                    Err(e) => json_err(400, "Bad Request", e),
                }
            }
            ("POST", ["api", "v1", "environments", env_id, "update", "preflight"]) => {
                let parsed: UpdatePreflightReq =
                    match serde_json::from_str(req.body.trim_start_matches('\u{feff}')) {
                        Ok(v) => v,
                        Err(e) => {
                            return json_err(
                                400,
                                "Bad Request",
                                CoreError::new(ErrorCode::InvalidJson, e.to_string()),
                            )
                        }
                    };
                let snap = ctx.arbiter.snapshot();
                let Some(env_rec) = snap.environments.get(*env_id) else {
                    return json_err(
                        404,
                        "Not Found",
                        CoreError::new(ErrorCode::EnvironmentNotFound, "环境不存在"),
                    );
                };
                let mut ring = TrustedKeyRing::new();
                ring.insert_base64(&parsed.key_id, &parsed.public_key_base64);
                let expected = TargetSpec {
                    platform: TargetPlatform::Windows,
                    arch: TargetArch::X64,
                    node_version: FIXED_NODE_VERSION.to_string(),
                };
                match evaluate_st_update_preflight(
                    env_rec,
                    &parsed.envelope,
                    &expected,
                    &ring,
                    &parsed.baseline_hashes,
                    parsed
                        .available_disk_bytes
                        .unwrap_or(10 * 1024 * 1024 * 1024),
                ) {
                    Ok(rep) => json_ok(rep),
                    Err(e) => json_err(400, "Bad Request", e),
                }
            }
            ("POST", ["api", "v1", "environments", env_id, "update", "execute"]) => {
                let parsed: UpdateExecuteReq =
                    match serde_json::from_str(req.body.trim_start_matches('\u{feff}')) {
                        Ok(v) => v,
                        Err(e) => {
                            return json_err(
                                400,
                                "Bad Request",
                                CoreError::new(ErrorCode::InvalidJson, e.to_string()),
                            )
                        }
                    };
                let snap = ctx.arbiter.snapshot();
                let Some(mut env_rec) = snap.environments.get(*env_id).cloned() else {
                    return json_err(
                        404,
                        "Not Found",
                        CoreError::new(ErrorCode::EnvironmentNotFound, "环境不存在"),
                    );
                };
                let mut ring = TrustedKeyRing::new();
                ring.insert_base64(&parsed.key_id, &parsed.public_key_base64);
                let expected = TargetSpec {
                    platform: TargetPlatform::Windows,
                    arch: TargetArch::X64,
                    node_version: FIXED_NODE_VERSION.to_string(),
                };
                let fault = match parsed.fault.as_deref() {
                    Some("backup") => Some(UpdateFaultPoint::FailDuringBackup),
                    Some("extract") => Some(UpdateFaultPoint::FailDuringExtract),
                    Some("copy_data") => Some(UpdateFaultPoint::FailDuringCopyData),
                    Some("auto_verify") => Some(UpdateFaultPoint::FailDuringAutoVerify),
                    _ => None,
                };
                let res = execute_st_update_transaction(
                    &mut env_rec,
                    &parsed.envelope,
                    Path::new(&parsed.archive_path),
                    &expected,
                    &ring,
                    Path::new(&parsed.slots_root),
                    parsed
                        .available_disk_bytes
                        .unwrap_or(10 * 1024 * 1024 * 1024),
                    parsed.local_edits_confirmed,
                    parsed.has_local_edits,
                    fault,
                    |new_prog, new_data, bkp_dir| {
                        let srv = new_prog.join("stock/server.js");
                        let srv_alt = new_prog.join("server.js");
                        if !srv.is_file() && !srv_alt.is_file() {
                            return Err(CoreError::new(
                                ErrorCode::MissingConfig,
                                "新版整包缺少 server.js",
                            ));
                        }
                        if !new_data.is_dir() || !bkp_dir.is_dir() {
                            return Err(CoreError::new(
                                ErrorCode::IoError,
                                "新版数据目录或更新前备份目录不完整",
                            ));
                        }
                        Ok(())
                    },
                );
                if res.succeeded {
                    let req_id = format!("upd-commit-{}", random_hex(6));
                    let _ = ctx.arbiter.execute(OperationRequest {
                        request_id: req_id.clone(),
                        target_env_id: Some((*env_id).to_string()),
                        actor_id: "desktop".to_string(),
                        kind: OperationKind::CommitSlotUpdate {
                            program_root: env_rec.program_root,
                            data_root: env_rec.data_root,
                            current_slot: env_rec.current_slot,
                            previous_slot: env_rec.previous_slot,
                            build_number: env_rec.build_number,
                        },
                    });
                    ctx.persist(&req_id);
                    json_ok(res)
                } else {
                    // Never auto-rollback or mutate state pointer on failure!
                    json_ok(res)
                }
            }
            ("POST", ["api", "v1", "shutdown"]) => {
                handle_shutdown(ctx, req.body.trim_start_matches('\u{feff}'))
            }
            _ => json_err(
                404,
                "Not Found",
                CoreError::new(
                    ErrorCode::EnvironmentNotFound,
                    format!("未知接口: {}", req.path),
                ),
            ),
        }
    }

    fn ensure_lan_listener_default(ctx: &Arc<DaemonCtx>) -> Result<String, String> {
        ensure_lan_listener(ctx, &format!("0.0.0.0:{DEFAULT_LAN_PORT}"))
            .or_else(|_| ensure_lan_listener(ctx, "0.0.0.0:0"))
    }

    fn ensure_lan_listener(ctx: &Arc<DaemonCtx>, bind_addr: &str) -> Result<String, String> {
        let mut guard = ctx.lan_addr.lock().unwrap();
        if let Some(existing) = guard.as_ref() {
            return Ok(existing.clone());
        }
        let listener = TcpListener::bind(bind_addr)
            .map_err(|e| format!("无法绑定局域网网关地址 {bind_addr}: {e}"))?;
        let actual = listener
            .local_addr()
            .map_err(|e| e.to_string())?
            .to_string();
        let _ = listener.set_nonblocking(true);
        *guard = Some(actual.clone());
        drop(guard);

        let lan_ctx = Arc::clone(ctx);
        thread::spawn(move || {
            while !lan_ctx.exit_requested.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let c = Arc::clone(&lan_ctx);
                        thread::spawn(move || {
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_nodelay(true);
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(20)));
                            handle_lan_connection(&c, stream);
                        });
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(30));
                    }
                    Err(_) => break,
                }
            }
        });
        Ok(actual)
    }

    fn handle_lan_connection(ctx: &Arc<DaemonCtx>, stream: TcpStream) {
        let mut peek = [0u8; 8];
        let mut peeked = stream.peek(&mut peek).unwrap_or(0);
        if peeked > 0 && peeked < 8 && TUNNEL_MAGIC.starts_with(&peek[..peeked]) {
            for _ in 0..20 {
                thread::sleep(Duration::from_millis(10));
                peeked = stream.peek(&mut peek).unwrap_or(0);
                if peeked >= 8 || !TUNNEL_MAGIC.starts_with(&peek[..peeked]) {
                    break;
                }
            }
        }
        let mut transport = if peeked == 8 && &peek == TUNNEL_MAGIC {
            let host = ctx.pairing.lock().unwrap().host.clone();
            match EncryptedStream::server_handshake(stream, &host) {
                Ok(tun) => LanTransport::Encrypted(tun),
                Err(_) => return,
            }
        } else {
            LanTransport::Plain(stream)
        };

        let Ok(req) = read_lan_http_request(&mut transport) else {
            return;
        };

        // S10 Decision #26/#27: Ordinary browsers / web pages cannot pair or enter LAN gateway.
        if req.header_map.contains_key("origin") {
            write_lan_http_response(
                &mut transport,
                &json_err(
                    403,
                    "Forbidden",
                    CoreError::new(
                        ErrorCode::PermissionDenied,
                        "普通浏览器跨源请求被拒绝，仅允许已配对 Android APK 访问",
                    ),
                ),
            );
            return;
        }
        let client_tag = req
            .header_map
            .get("x-tavern-client")
            .map(String::as_str)
            .unwrap_or("");
        if client_tag != "android-apk" {
            write_lan_http_response(
                &mut transport,
                &json_err(
                    403,
                    "Forbidden",
                    CoreError::new(
                        ErrorCode::PermissionDenied,
                        "首版仅允许 Tavern Launcher Android APK 通过软件配对接入，拒绝普通浏览器访问",
                    ),
                ),
            );
            return;
        }

        let segs: Vec<&str> = req
            .path
            .trim_matches('/')
            .split('/')
            .filter(|s| !s.is_empty())
            .collect();

        // Live streaming reverse proxy: /lan/v1/tavern/<env_id>[/<rest...>]
        if segs.len() >= 4 && segs[0] == "lan" && segs[1] == "v1" && segs[2] == "tavern" {
            let env_id = segs[3].to_string();
            let session_token = req
                .header_map
                .get("x-tavern-session")
                .cloned()
                .unwrap_or_default();
            let snap = ctx.arbiter.snapshot();
            let Some(env_rec) = snap.environments.get(&env_id).cloned() else {
                write_lan_http_response(
                    &mut transport,
                    &json_err(
                        404,
                        "Not Found",
                        CoreError::new(ErrorCode::EnvironmentNotFound, "目标环境不存在"),
                    ),
                );
                return;
            };
            {
                let pm = ctx.pairing.lock().unwrap();
                if let Err(e) = pm.authorize(
                    &session_token,
                    RemoteAction::EnterTavern,
                    Some(&env_id),
                    env_rec.lan_shared,
                    now_unix(),
                ) {
                    write_lan_http_response(&mut transport, &json_err(403, "Forbidden", e));
                    return;
                }
            }
            if env_rec.state != EnvLifecycleState::Running {
                write_lan_http_response(
                    &mut transport,
                    &json_err(
                        503,
                        "Service Unavailable",
                        CoreError::new(ErrorCode::EnvNotStopped, "目标酒馆环境当前未运行"),
                    ),
                );
                return;
            }
            let prefix = format!("/lan/v1/tavern/{env_id}");
            let rest = req
                .raw_target
                .strip_prefix(&prefix)
                .map(|s| if s.is_empty() { "/" } else { s })
                .unwrap_or("/");
            let ctx_check = Arc::clone(ctx);
            let env_check = env_id.clone();
            let tok_check = session_token.clone();
            if let Err(e) = proxy_to_local_st(
                transport,
                &req,
                env_rec.fixed_port,
                &env_rec.local_hostname,
                rest,
                move || {
                    let shared = ctx_check
                        .arbiter
                        .snapshot()
                        .environments
                        .get(&env_check)
                        .map(|r| r.lan_shared)
                        .unwrap_or(false);
                    ctx_check
                        .pairing
                        .lock()
                        .unwrap()
                        .authorize(
                            &tok_check,
                            RemoteAction::EnterTavern,
                            Some(&env_check),
                            shared,
                            now_unix(),
                        )
                        .is_ok()
                },
            ) {
                let _ = e;
            }
            return;
        }

        let body_text = req.body_text();
        let body_trimmed = body_text.trim_start_matches('\u{feff}');
        let resp = match (req.method.as_str(), segs.as_slice()) {
            ("GET", ["lan", "v1", "host-identity"]) => {
                let pm = ctx.pairing.lock().unwrap();
                json_ok(serde_json::json!({
                    "protocol_version": PAIRING_PROTOCOL_VERSION,
                    "host_id": pm.host.host_id,
                    "host_name": pm.host.host_name,
                    "public_key_base64": pm.host.public_key_base64,
                    "fingerprint": pm.host.fingerprint,
                }))
            }
            ("POST", ["lan", "v1", "pairing", "request"]) => {
                let parsed: PairingClaim = match serde_json::from_str(body_trimmed) {
                    Ok(v) => v,
                    Err(e) => {
                        write_lan_http_response(
                            &mut transport,
                            &json_err(
                                400,
                                "Bad Request",
                                CoreError::new(ErrorCode::InvalidJson, e.to_string()),
                            ),
                        );
                        return;
                    }
                };
                let submit_res = ctx
                    .pairing
                    .lock()
                    .unwrap()
                    .submit_pairing_request(parsed, now_unix());
                match submit_res {
                    Ok(pending) => {
                        ctx.persist_pairing();
                        json_ok(pending)
                    }
                    Err(e) => json_err(403, "Forbidden", e),
                }
            }
            ("POST", ["lan", "v1", "pairing", "status"]) => {
                let parsed: PairingStatusReq = match serde_json::from_str(body_trimmed) {
                    Ok(v) => v,
                    Err(e) => {
                        write_lan_http_response(
                            &mut transport,
                            &json_err(
                                400,
                                "Bad Request",
                                CoreError::new(ErrorCode::InvalidJson, e.to_string()),
                            ),
                        );
                        return;
                    }
                };
                let pm = ctx.pairing.lock().unwrap();
                let st =
                    pm.pairing_status_for_device(&parsed.device_id, &parsed.machine_fingerprint);
                json_ok(serde_json::json!({
                    "host_id": pm.host.host_id,
                    "host_name": pm.host.host_name,
                    "status": st.status,
                    "role": st.role,
                    "request_id": st.request_id,
                }))
            }
            ("POST", ["lan", "v1", "auth", "challenge"]) => {
                let parsed: ChallengeReq = match serde_json::from_str(body_trimmed) {
                    Ok(v) => v,
                    Err(e) => {
                        write_lan_http_response(
                            &mut transport,
                            &json_err(
                                400,
                                "Bad Request",
                                CoreError::new(ErrorCode::InvalidJson, e.to_string()),
                            ),
                        );
                        return;
                    }
                };
                match ctx
                    .pairing
                    .lock()
                    .unwrap()
                    .issue_challenge(&parsed.device_id, now_unix(), 60)
                {
                    Ok(ch) => json_ok(ch),
                    Err(e) => json_err(403, "Forbidden", e),
                }
            }
            ("POST", ["lan", "v1", "auth", "verify"]) => {
                let parsed: ChallengeResponse = match serde_json::from_str(body_trimmed) {
                    Ok(v) => v,
                    Err(e) => {
                        write_lan_http_response(
                            &mut transport,
                            &json_err(
                                400,
                                "Bad Request",
                                CoreError::new(ErrorCode::InvalidJson, e.to_string()),
                            ),
                        );
                        return;
                    }
                };
                let ver_res =
                    ctx.pairing
                        .lock()
                        .unwrap()
                        .verify_challenge(&parsed, now_unix(), 3600);
                match ver_res {
                    Ok(sess) => {
                        ctx.persist_pairing();
                        json_ok(sess)
                    }
                    Err(e) => json_err(403, "Forbidden", e),
                }
            }
            ("GET", ["lan", "v1", "environments"]) => {
                let tok = req
                    .header_map
                    .get("x-tavern-session")
                    .map(String::as_str)
                    .unwrap_or("");
                let pm = ctx.pairing.lock().unwrap();
                let Some(sess) = pm.sessions.get(tok) else {
                    write_lan_http_response(
                        &mut transport,
                        &json_err(
                            401,
                            "Unauthorized",
                            CoreError::new(ErrorCode::DeviceNotPaired, "缺少或无效的远程会话"),
                        ),
                    );
                    return;
                };
                if now_unix() > sess.expires_at_unix {
                    write_lan_http_response(
                        &mut transport,
                        &json_err(
                            401,
                            "Unauthorized",
                            CoreError::new(ErrorCode::ChallengeExpired, "会话已过期"),
                        ),
                    );
                    return;
                }
                let Some(dev) = pm.devices.get(&sess.device_id) else {
                    write_lan_http_response(
                        &mut transport,
                        &json_err(
                            403,
                            "Forbidden",
                            CoreError::new(ErrorCode::DeviceNotPaired, "设备记录不存在"),
                        ),
                    );
                    return;
                };
                if dev.revoked {
                    write_lan_http_response(
                        &mut transport,
                        &json_err(
                            403,
                            "Forbidden",
                            CoreError::new(ErrorCode::DeviceRevoked, "设备已被撤销授权"),
                        ),
                    );
                    return;
                }
                let snap = ctx.arbiter.snapshot();
                let mut visible = serde_json::Map::new();
                for (id, rec) in snap.environments {
                    let can_see = match dev.role {
                        DeviceRole::Admin => true,
                        DeviceRole::Standard => rec.lan_shared && dev.allowed_env_ids.contains(&id),
                    };
                    if can_see {
                        let installed = Path::new(&rec.program_root)
                            .join("stock/server.js")
                            .is_file()
                            || Path::new(&rec.program_root).join("server.js").is_file();
                        let mut val = serde_json::to_value(&rec).unwrap();
                        if let Some(obj) = val.as_object_mut() {
                            obj.insert("installed".to_string(), serde_json::json!(installed));
                        }
                        visible.insert(id, val);
                    }
                }
                json_ok(serde_json::json!({
                    "host_id": pm.host.host_id,
                    "host_name": pm.host.host_name,
                    "role": dev.role,
                    "environments": visible,
                }))
            }
            ("POST", ["lan", "v1", "admin", "environments", env_id, "start"]) => {
                let tok = req
                    .header_map
                    .get("x-tavern-session")
                    .map(String::as_str)
                    .unwrap_or("");
                let auth = ctx
                    .pairing
                    .lock()
                    .unwrap()
                    .authorize(
                        tok,
                        RemoteAction::StartStopEnvironment,
                        Some(env_id),
                        true,
                        now_unix(),
                    )
                    .map(|d| d.device_id.clone());
                match auth {
                    Ok(dev_id) => {
                        let mut v: serde_json::Value = serde_json::from_str(body_trimmed)
                            .unwrap_or_else(|_| serde_json::json!({}));
                        if let Some(obj) = v.as_object_mut() {
                            obj.insert(
                                "actor_id".to_string(),
                                serde_json::json!(format!("remote-admin:{dev_id}")),
                            );
                        }
                        handle_start(ctx, env_id, &v.to_string())
                    }
                    Err(e) => json_err(403, "Forbidden", e),
                }
            }
            ("POST", ["lan", "v1", "admin", "environments", env_id, "stop"]) => {
                let tok = req
                    .header_map
                    .get("x-tavern-session")
                    .map(String::as_str)
                    .unwrap_or("");
                let auth = ctx
                    .pairing
                    .lock()
                    .unwrap()
                    .authorize(
                        tok,
                        RemoteAction::StartStopEnvironment,
                        Some(env_id),
                        true,
                        now_unix(),
                    )
                    .map(|d| d.device_id.clone());
                match auth {
                    Ok(dev_id) => match stop_single_env(
                        ctx,
                        env_id,
                        &format!("rstop-{}", random_hex(6)),
                        &format!("remote-admin:{dev_id}"),
                        30,
                    ) {
                        Ok(val) => json_ok(val),
                        Err(e) => json_err(409, "Conflict", e),
                    },
                    Err(e) => json_err(403, "Forbidden", e),
                }
            }
            ("POST", ["lan", "v1", "admin", "environments", env_id, "toggle-lan-share"]) => {
                let tok = req
                    .header_map
                    .get("x-tavern-session")
                    .map(String::as_str)
                    .unwrap_or("");
                let auth = ctx
                    .pairing
                    .lock()
                    .unwrap()
                    .authorize(
                        tok,
                        RemoteAction::EditEnvironmentConfig,
                        Some(env_id),
                        true,
                        now_unix(),
                    )
                    .map(|d| d.device_id.clone());
                match auth {
                    Ok(dev_id) => {
                        let parsed: ToggleShareReq = match serde_json::from_str(body_trimmed) {
                            Ok(v) => v,
                            Err(e) => {
                                write_lan_http_response(
                                    &mut transport,
                                    &json_err(
                                        400,
                                        "Bad Request",
                                        CoreError::new(ErrorCode::InvalidJson, e.to_string()),
                                    ),
                                );
                                return;
                            }
                        };
                        let req_id = format!("rshare-{}", random_hex(6));
                        match ctx.arbiter.execute(OperationRequest {
                            request_id: req_id.clone(),
                            target_env_id: Some((*env_id).to_string()),
                            actor_id: format!("remote-admin:{dev_id}"),
                            kind: OperationKind::ToggleLanShare {
                                enabled: parsed.enabled,
                            },
                        }) {
                            Ok(o) => {
                                ctx.persist(&req_id);
                                json_ok(o)
                            }
                            Err(e) => json_err(409, "Conflict", e),
                        }
                    }
                    Err(e) => json_err(403, "Forbidden", e),
                }
            }
            ("GET", ["lan", "v1", "admin", "faults"]) => {
                let tok = req
                    .header_map
                    .get("x-tavern-session")
                    .map(String::as_str)
                    .unwrap_or("");
                let auth = ctx
                    .pairing
                    .lock()
                    .unwrap()
                    .authorize(tok, RemoteAction::ViewAdminLogs, None, true, now_unix())
                    .map(|_| ());
                match auth {
                    Ok(()) => json_ok(serde_json::json!({
                        "faults": *ctx.faults.lock().unwrap(),
                        "takeover": *ctx.takeover.lock().unwrap(),
                    })),
                    Err(e) => json_err(403, "Forbidden", e),
                }
            }
            ("POST", ["lan", "v1", "admin", "shutdown"]) => {
                let tok = req
                    .header_map
                    .get("x-tavern-session")
                    .map(String::as_str)
                    .unwrap_or("");
                let auth = ctx
                    .pairing
                    .lock()
                    .unwrap()
                    .authorize(tok, RemoteAction::GlobalExit, None, true, now_unix())
                    .map(|_| ());
                match auth {
                    Ok(()) => {
                        let parsed: ShutdownReq =
                            serde_json::from_str(body_trimmed).unwrap_or(ShutdownReq {
                                request_id: None,
                                timeout_secs: None,
                                confirmed: None,
                            });
                        if parsed.confirmed != Some(true) {
                            json_err(
                                400,
                                "Bad Request",
                                CoreError::new(
                                    ErrorCode::PermissionDenied,
                                    "整体退出属于高影响管理操作，须在发起端明确确认一次（confirmed=true）",
                                ),
                            )
                        } else {
                            handle_shutdown(ctx, body_trimmed)
                        }
                    }
                    Err(e) => json_err(403, "Forbidden", e),
                }
            }
            _ => json_err(
                404,
                "Not Found",
                CoreError::new(
                    ErrorCode::EnvironmentNotFound,
                    format!("未知局域网接口: {}", req.path),
                ),
            ),
        };
        write_lan_http_response(&mut transport, &resp);
    }

    pub fn run() -> ExitCode {
        let args: Vec<String> = env::args().collect();

        // Internal helper mode: send Ctrl+C to a specific hidden-console child PID
        if args.len() == 3 && args[1] == "--send-ctrl-c" {
            let pid: u32 = match args[2].parse() {
                Ok(p) => p,
                Err(_) => return ExitCode::from(2),
            };
            return match send_ctrl_c_helper(pid) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("{e}");
                    ExitCode::from(1)
                }
            };
        }

        let mut profile_dir: Option<PathBuf> = None;
        let mut node_exe: Option<PathBuf> = None;
        let mut bind_port: u16 = 0;
        let mut host_id = format!("host-{}", random_hex(4));
        let mut host_name = env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows-PC".to_string());
        let mut lan_bind: Option<String> = None;

        let mut i = 1;
        while i < args.len() {
            match args[i].as_str() {
                "--profile-dir" if i + 1 < args.len() => {
                    profile_dir = Some(PathBuf::from(&args[i + 1]));
                    i += 2;
                }
                "--node-exe" if i + 1 < args.len() => {
                    node_exe = Some(PathBuf::from(&args[i + 1]));
                    i += 2;
                }
                "--port" if i + 1 < args.len() => {
                    bind_port = args[i + 1].parse().unwrap_or(0);
                    i += 2;
                }
                "--host-id" if i + 1 < args.len() => {
                    host_id = args[i + 1].clone();
                    i += 2;
                }
                "--host-name" if i + 1 < args.len() => {
                    host_name = args[i + 1].clone();
                    i += 2;
                }
                "--lan-bind" if i + 1 < args.len() => {
                    lan_bind = Some(args[i + 1].clone());
                    i += 2;
                }
                _ => i += 1,
            }
        }

        let Some(profile_dir) = profile_dir else {
            eprintln!("Usage: tavern-daemon --profile-dir <dir> --node-exe <path> [--port <port>] [--host-id <id>]");
            return ExitCode::from(2);
        };
        let Some(node_exe) = node_exe else {
            eprintln!("Missing --node-exe <path>");
            return ExitCode::from(2);
        };
        if let Err(e) = fs::create_dir_all(&profile_dir) {
            eprintln!("Failed to create profile dir: {e}");
            return ExitCode::from(1);
        }

        // Enforce single daemon per profile directory via Win32 named mutex
        let mut h = Sha256::new();
        h.update(
            fs::canonicalize(&profile_dir)
                .unwrap_or_else(|_| profile_dir.clone())
                .to_string_lossy()
                .to_lowercase()
                .as_bytes(),
        );
        let mutex_name = format!(
            "Local\\TavernLauncherDaemon_{}",
            &hex::encode(h.finalize())[..16]
        );
        let _guard = match SingleInstanceGuard::acquire(&mutex_name) {
            Ok(Some(g)) => g,
            Ok(None) => {
                println!(
                    "{}",
                    serde_json::json!({
                        "ok": false,
                        "code": "ALREADY_RUNNING",
                        "message": "同一配置目录的管理后台已在运行，请直接连接已有后台"
                    })
                );
                return ExitCode::from(3);
            }
            Err(e) => {
                eprintln!("Mutex error: {e}");
                return ExitCode::from(1);
            }
        };

        let state_path = profile_dir.join("state.json");
        let store = StateStore::new(&state_path);
        let doc = if state_path.is_file() {
            match store.load_for_boot() {
                Ok(d) => d,
                Err(e) => {
                    eprintln!(
                        "State file load failed (refusing silent takeover): {}",
                        e.message
                    );
                    return ExitCode::from(4);
                }
            }
        } else {
            let fresh = StateDocument::new(&host_id);
            let _ = store.save_atomic(&fresh, "init");
            fresh
        };

        let listener = match TcpListener::bind(("127.0.0.1", bind_port)) {
            Ok(l) => l,
            Err(e) => {
                eprintln!("Failed to bind daemon loopback port: {e}");
                return ExitCode::from(1);
            }
        };
        let local_addr = listener.local_addr().unwrap();
        let token = random_hex(32);
        let endpoint_path = profile_dir.join("daemon-endpoint.json");
        let endpoint = DaemonEndpoint {
            pid: std::process::id(),
            addr: local_addr.to_string(),
            token: token.clone(),
            host_id: doc.host_id.clone(),
            profile_dir: profile_dir.to_string_lossy().into_owned(),
            started_at_unix: now_unix(),
        };
        let _ = fs::write(
            &endpoint_path,
            serde_json::to_string_pretty(&endpoint).unwrap(),
        );

        let self_exe = env::current_exe().unwrap_or_else(|_| PathBuf::from("tavern-daemon.exe"));
        let faults_path = profile_dir.join("faults.json");
        let existing_faults: Vec<FaultEvent> = fs::read_to_string(&faults_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();

        let pairing_path = profile_dir.join("pairing.json");
        let pairing_mgr: PairingManager = fs::read_to_string(&pairing_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_else(|| {
                let mgr = PairingManager::new(HostIdentity::generate(&host_name));
                if let Ok(j) = serde_json::to_string_pretty(&mgr) {
                    let _ = fs::write(&pairing_path, j);
                }
                mgr
            });

        let ctx = Arc::new(DaemonCtx {
            node_exe,
            self_exe,
            endpoint_path: endpoint_path.clone(),
            faults_path,
            pairing_path,
            token,
            arbiter: OperationArbiter::new(doc),
            store,
            pairing: Mutex::new(pairing_mgr),
            lan_addr: Mutex::new(None),
            children: Mutex::new(HashMap::new()),
            faults: Mutex::new(existing_faults),
            diagnostics: Mutex::new(DiagnosticRingBuffer::new(DEFAULT_DIAGNOSTIC_MAX_ENTRIES)),
            takeover: Mutex::new(TakeoverReport {
                taken_over: Vec::new(),
                marked_stopped: Vec::new(),
                needs_inspection: Vec::new(),
            }),
            exit_requested: AtomicBool::new(false),
        });

        if let Some(bind) = lan_bind {
            if let Err(e) = ensure_lan_listener(&ctx, &bind) {
                eprintln!("Warning: LAN listener failed to bind: {e}");
            }
        } else {
            let has_paired_or_pending = {
                let pm = ctx.pairing.lock().unwrap();
                pm.devices.values().any(|d| !d.revoked)
                    || pm
                        .pending_requests
                        .values()
                        .any(|r| r.status == PendingPairingStatus::Pending)
            };
            if has_paired_or_pending {
                if let Err(e) = ensure_lan_listener_default(&ctx) {
                    eprintln!("Warning: auto LAN listener failed to bind: {e}");
                }
            }
        }

        // S12: Reconcile Unknown environments individually on manual daemon recovery.
        // Never trust PID or port alone: verify PID alive + creation_time + exe_path + listener owner + HTTP.
        reconcile_on_boot(&ctx);

        // S12: Background unexpected-exit watchdog (records fault & stops env without auto-restart).
        let watchdog_ctx = Arc::clone(&ctx);
        thread::spawn(move || {
            while !watchdog_ctx.exit_requested.load(Ordering::SeqCst) {
                thread::sleep(Duration::from_millis(400));
                let snap = watchdog_ctx.arbiter.snapshot();
                let tracked: Vec<(String, ManagedChild)> = watchdog_ctx
                    .children
                    .lock()
                    .unwrap()
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect();

                for (env_id, child) in tracked {
                    let Some(rec) = snap.environments.get(&env_id) else {
                        continue;
                    };
                    // Only flag unexpected exits for already-Running environments
                    // (startup failures and user-initiated Stopping/Stopped are NOT unexpected exits).
                    if rec.state != EnvLifecycleState::Running {
                        continue;
                    }
                    let alive_and_ours = match inspect_process(child.pid) {
                        Some(info) => {
                            info.alive && info.creation_time_100ns == child.creation_time_100ns
                        }
                        None => false,
                    };
                    if !alive_and_ours {
                        let exit_code = inspect_process(child.pid).and_then(|i| i.exit_code);
                        watchdog_ctx.children.lock().unwrap().remove(&env_id);
                        let msg = format!(
                            "已就绪的酒馆进程意外退出（pid={}，exit={:?}），已保持停止等待管理员决定是否重启",
                            child.pid, exit_code
                        );
                        let _ = watchdog_ctx.arbiter.execute(OperationRequest {
                            request_id: format!("fault-{env_id}-{}", now_unix()),
                            target_env_id: Some(env_id.clone()),
                            actor_id: "watchdog".to_string(),
                            kind: OperationKind::MarkFailed {
                                failure: FailureRecord {
                                    stage: "running_unexpected_exit".to_string(),
                                    code: ErrorCode::IoError,
                                    message: msg.clone(),
                                    retryable_actions: vec![
                                        "restart_env".to_string(),
                                        "view_log".to_string(),
                                    ],
                                },
                            },
                        });
                        watchdog_ctx.persist(&format!("fault-{env_id}"));
                        watchdog_ctx.record_fault(FaultEvent {
                            fault_id: format!("flt-{}", random_hex(6)),
                            unix_ts: now_unix(),
                            env_id,
                            display_name: rec.display_name.clone(),
                            pid: child.pid,
                            exit_code,
                            kind: "unexpected_exit".to_string(),
                            message: msg,
                        });
                    }
                }
            }
        });

        let _ = listener.set_nonblocking(true);
        println!(
            "{}",
            serde_json::json!({
                "ok": true,
                "pid": std::process::id(),
                "addr": local_addr.to_string(),
                "endpoint": Path::new(&endpoint_path).to_string_lossy(),
            })
        );

        while !ctx.exit_requested.load(Ordering::SeqCst) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let c = Arc::clone(&ctx);
                    thread::spawn(move || {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
                        if let Ok(req) = read_http_request(&mut stream) {
                            let resp = dispatch(&c, req);
                            write_http_response(&mut stream, &resp);
                        }
                    });
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(30));
                }
                Err(_) => break,
            }
        }

        // Wait briefly so final HTTP shutdown response flushes cleanly
        thread::sleep(Duration::from_millis(150));
        let _ = fs::remove_file(&ctx.endpoint_path);
        ExitCode::SUCCESS
    }

    fn verify_st_http_ready(port: u16, host: &str) -> bool {
        if let Ok((status, body)) = probe_http_get(port, host, "/version", Duration::from_secs(2)) {
            if status == 200 && body.contains(SUPPORTED_ST_VERSION) {
                return true;
            }
            if status == 401 || status == 403 {
                if let Ok((200, login_body)) =
                    probe_http_get(port, host, "/login?noauto=1", Duration::from_secs(2))
                {
                    if login_body.contains("SillyTavern") {
                        return true;
                    }
                }
            }
        }
        false
    }

    fn reconcile_on_boot(ctx: &Arc<DaemonCtx>) {
        let snap = ctx.arbiter.snapshot();
        let mut report = TakeoverReport {
            taken_over: Vec::new(),
            marked_stopped: Vec::new(),
            needs_inspection: Vec::new(),
        };

        for (env_id, rec) in &snap.environments {
            if rec.state != EnvLifecycleState::Unknown {
                continue;
            }
            let owner_pid = tcp_listener_owner_pid(rec.fixed_port);
            let verified_takeover = rec.runtime_evidence.as_ref().and_then(|ev| {
                let info = inspect_process(ev.pid)?;
                let creation_ok = ev
                    .process_creation_id
                    .map(|cid| info.creation_time_100ns == cid)
                    .unwrap_or(false);
                let exe_ok = info.exe_path.to_lowercase() == ev.executable_path.to_lowercase();
                let port_ok = owner_pid == Some(ev.pid);
                if info.alive
                    && creation_ok
                    && exe_ok
                    && port_ok
                    && verify_st_http_ready(rec.fixed_port, &rec.local_hostname)
                {
                    Some((ev.clone(), info))
                } else {
                    None
                }
            });

            if let Some((ev, info)) = verified_takeover {
                ctx.children.lock().unwrap().insert(
                    env_id.clone(),
                    ManagedChild {
                        pid: ev.pid,
                        creation_time_100ns: info.creation_time_100ns,
                        exe_path: info.exe_path,
                        port: rec.fixed_port,
                    },
                );
                let _ = ctx.arbiter.execute(OperationRequest {
                    request_id: format!("takeover-{env_id}"),
                    target_env_id: Some(env_id.clone()),
                    actor_id: "daemon-recovery".to_string(),
                    kind: OperationKind::MarkTakenOver { evidence: ev },
                });
                report.taken_over.push(env_id.clone());
            } else if owner_pid.is_none() {
                // Previous process exited cleanly or died while daemon was down; keep Stopped.
                let _ = ctx.arbiter.execute(OperationRequest {
                    request_id: format!("boot-stop-{env_id}"),
                    target_env_id: Some(env_id.clone()),
                    actor_id: "daemon-recovery".to_string(),
                    kind: OperationKind::MarkStopped,
                });
                report.marked_stopped.push(env_id.clone());
            } else {
                // Port is occupied by an unverified/external process: mark Unknown + needs_manual_inspection.
                // NEVER take over, NEVER kill, NEVER duplicate-start!
                let _ = ctx.arbiter.execute(OperationRequest {
                    request_id: format!("inspect-{env_id}"),
                    target_env_id: Some(env_id.clone()),
                    actor_id: "daemon-recovery".to_string(),
                    kind: OperationKind::MarkNeedsInspection {
                        failure: FailureRecord {
                            stage: "boot_takeover_verification".to_string(),
                            code: ErrorCode::PortInUse,
                            message: format!(
                                "端口 {} 已被归属不明进程（PID={:?}）占用，拒绝接管、拒绝终止且不重复启动，请人工检查",
                                rec.fixed_port, owner_pid
                            ),
                            retryable_actions: vec!["inspect_port".to_string(), "change_port".to_string()],
                        },
                    },
                });
                report.needs_inspection.push(env_id.clone());
            }
        }

        ctx.persist("boot-reconcile");
        *ctx.takeover.lock().unwrap() = report;
    }
}

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    app::run()
}
