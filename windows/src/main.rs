use std::env;
use std::fs;
use std::path::Path;
use std::process::ExitCode;

use tavern_core::bundle::{check_runtime_health, install_verified_bundle};
use tavern_core::error::{ApiResponse, CoreError, ErrorCode};
use tavern_core::ffi::{
    check_base_dir_dispatch, check_relative_path_dispatch, core_version_json,
    validate_manifest_dispatch,
};
use tavern_core::manifest::{BundleManifest, TargetSpec};
use tavern_core::signing::{
    generate_ed25519_keypair, sign_manifest_with_secret_b64, KeyPairExport, SignedBundleEnvelope,
    TrustedKeyRing,
};

fn read_json_file<T: serde::de::DeserializeOwned>(path: &str) -> Result<T, CoreError> {
    let raw = fs::read_to_string(path)
        .map_err(|e| CoreError::new(ErrorCode::MissingConfig, e.to_string()))?;
    let cleaned = raw.trim_start_matches('\u{feff}');
    serde_json::from_str(cleaned).map_err(|e| CoreError::new(ErrorCode::InvalidJson, e.to_string()))
}

fn emit_json<T: serde::Serialize>(resp: &ApiResponse<T>) -> ExitCode {
    println!("{}", serde_json::to_string(resp).unwrap());
    if resp.ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

fn parse_target(platform: &str, arch: &str) -> Result<TargetSpec, CoreError> {
    match (platform, arch) {
        ("windows", "x64") => Ok(TargetSpec::windows_x64()),
        ("android", "arm64") => Ok(TargetSpec::android_arm64()),
        _ => Err(CoreError::new(
            ErrorCode::PlatformMismatch,
            format!("不支持的目标平台组合: {platform}/{arch}"),
        )),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        eprintln!("Usage:");
        eprintln!("  tavern-cli version");
        eprintln!("  tavern-cli validate-manifest <path> <platform> <arch>");
        eprintln!("  tavern-cli check-path <relative-path>");
        eprintln!("  tavern-cli check-base-dir <dir-path>");
        eprintln!("  tavern-cli keygen <key-id> <out-keypair.json>");
        eprintln!("  tavern-cli sign-manifest <manifest.json> <keypair.json> <out-signed.json>");
        eprintln!("  tavern-cli verify-and-install <signed.json> <bundle.zip> <dest-dir> <platform> <arch> <keyring.json> <avail-bytes> <staging-token>");
        eprintln!("  tavern-cli check-runtime <binary-path> <expected-sha256>");
        return ExitCode::from(2);
    }

    match args[1].as_str() {
        "version" => {
            println!("{}", core_version_json());
            ExitCode::SUCCESS
        }
        "validate-manifest" => {
            if args.len() < 5 {
                let err = CoreError::new(
                    ErrorCode::MissingConfig,
                    "缺少参数: validate-manifest <path> <platform> <arch>",
                );
                return emit_json(&ApiResponse::<()>::failure(err));
            }
            let path = &args[2];
            let platform = &args[3];
            let arch = &args[4];
            let content = match fs::read_to_string(path) {
                Ok(c) => c,
                Err(_) => {
                    let err = CoreError::new(
                        ErrorCode::MissingConfig,
                        format!("无法读取清单或配置文件: {path}"),
                    );
                    return emit_json(&ApiResponse::<()>::failure(err));
                }
            };
            let out = validate_manifest_dispatch(&content, platform, arch);
            println!("{out}");
            if out.contains("\"ok\":true") {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        "check-path" => {
            let raw = args.get(2).map(String::as_str).unwrap_or("");
            let out = check_relative_path_dispatch(raw);
            println!("{out}");
            if out.contains("\"ok\":true") {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        "check-base-dir" => {
            let raw = args.get(2).map(String::as_str).unwrap_or("");
            let out = check_base_dir_dispatch(raw);
            println!("{out}");
            if out.contains("\"ok\":true") {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        "keygen" => {
            if args.len() < 4 {
                return emit_json(&ApiResponse::<()>::failure(CoreError::new(
                    ErrorCode::MissingConfig,
                    "缺少参数: keygen <key-id> <out-keypair.json>",
                )));
            }
            let kp = generate_ed25519_keypair(&args[2]);
            let json = serde_json::to_string_pretty(&kp).unwrap();
            if let Err(e) = fs::write(&args[3], json) {
                return emit_json(&ApiResponse::<()>::failure(CoreError::new(
                    ErrorCode::IoError,
                    format!("写入测试密钥文件失败: {e}"),
                )));
            }
            emit_json(&ApiResponse::success(serde_json::json!({
                "key_id": kp.key_id,
                "public_key_base64": kp.public_key_base64
            })))
        }
        "sign-manifest" => {
            if args.len() < 5 {
                return emit_json(&ApiResponse::<()>::failure(CoreError::new(
                    ErrorCode::MissingConfig,
                    "缺少参数: sign-manifest <manifest.json> <keypair.json> <out-signed.json>",
                )));
            }
            let manifest: BundleManifest = match read_json_file(&args[2]) {
                Ok(m) => m,
                Err(e) => return emit_json(&ApiResponse::<()>::failure(e)),
            };
            let kp: KeyPairExport = match read_json_file(&args[3]) {
                Ok(k) => k,
                Err(e) => return emit_json(&ApiResponse::<()>::failure(e)),
            };
            match sign_manifest_with_secret_b64(&manifest, &kp.secret_key_base64) {
                Ok(env) => {
                    let pretty = serde_json::to_string_pretty(&env).unwrap();
                    if let Err(e) = fs::write(&args[4], pretty) {
                        return emit_json(&ApiResponse::<()>::failure(CoreError::new(
                            ErrorCode::IoError,
                            format!("写入签名清单失败: {e}"),
                        )));
                    }
                    emit_json(&ApiResponse::success(env))
                }
                Err(e) => emit_json(&ApiResponse::<()>::failure(e)),
            }
        }
        "verify-and-install" => {
            if args.len() < 10 {
                return emit_json(&ApiResponse::<()>::failure(CoreError::new(
                    ErrorCode::MissingConfig,
                    "缺少参数: verify-and-install <signed.json> <bundle.zip> <dest-dir> <platform> <arch> <keyring.json> <avail-bytes> <staging-token>",
                )));
            }
            let envelope: SignedBundleEnvelope = match read_json_file(&args[2]) {
                Ok(v) => v,
                Err(e) => return emit_json(&ApiResponse::<()>::failure(e)),
            };
            let target = match parse_target(&args[5], &args[6]) {
                Ok(t) => t,
                Err(e) => return emit_json(&ApiResponse::<()>::failure(e)),
            };
            let keyring: TrustedKeyRing = match read_json_file(&args[7]) {
                Ok(k) => k,
                Err(e) => return emit_json(&ApiResponse::<()>::failure(e)),
            };
            let avail_bytes: u64 = match args[8].parse() {
                Ok(n) => n,
                Err(_) => {
                    return emit_json(&ApiResponse::<()>::failure(CoreError::new(
                        ErrorCode::InvalidSize,
                        "可用空间字节数必须为非负整数",
                    )))
                }
            };
            match install_verified_bundle(
                &envelope,
                Path::new(&args[3]),
                Path::new(&args[4]),
                &target,
                &keyring,
                avail_bytes,
                &args[9],
            ) {
                Ok(rep) => emit_json(&ApiResponse::success(rep)),
                Err(e) => emit_json(&ApiResponse::<()>::failure(e)),
            }
        }
        "check-runtime" => {
            if args.len() < 4 {
                return emit_json(&ApiResponse::<()>::failure(CoreError::new(
                    ErrorCode::MissingConfig,
                    "缺少参数: check-runtime <binary-path> <expected-sha256>",
                )));
            }
            match check_runtime_health(Path::new(&args[2]), &args[3]) {
                Ok(rep) => emit_json(&ApiResponse::success(rep)),
                Err(e) => emit_json(&ApiResponse::<()>::failure(e)),
            }
        }
        #[cfg(target_os = "android")]
        "verify-android-proc" => {
            if args.len() < 3 {
                return emit_json(&ApiResponse::<()>::failure(CoreError::new(
                    ErrorCode::MissingConfig,
                    "缺少参数: verify-android-proc <work-dir>",
                )));
            }
            let wd = &args[2];
            let log_path = format!("{wd}/proc-test.log");
            let spawned = match tavern_core::android_proc::spawn_protected_node(
                "/system/bin/sleep",
                wd,
                &["30".to_string()],
                &[],
                &log_path,
            ) {
                Ok(s) => s,
                Err(e) => return emit_json(&ApiResponse::<()>::failure(e)),
            };
            let owned_right = tavern_core::android_proc::is_process_owned(spawned.pid, wd);
            let owned_wrong = tavern_core::android_proc::is_process_owned(spawned.pid, "/");
            let wrong_sig =
                tavern_core::android_proc::signal_owned_process(spawned.pid, "/", false)
                    .unwrap_or(true);
            let right_sig = tavern_core::android_proc::signal_owned_process(spawned.pid, wd, false)
                .unwrap_or(false);
            let ok =
                spawned.pdeathsig_armed && owned_right && !owned_wrong && !wrong_sig && right_sig;
            let payload = serde_json::json!({
                "pid": spawned.pid,
                "pdeathsig_armed": spawned.pdeathsig_armed,
                "owned_right_dir": owned_right,
                "owned_wrong_dir": owned_wrong,
                "wrong_dir_signal_refused": !wrong_sig,
                "right_dir_sigterm_sent": right_sig,
            });
            if ok {
                emit_json(&ApiResponse::success(payload))
            } else {
                emit_json(&ApiResponse::<()>::failure(CoreError::new(
                    ErrorCode::IoError,
                    format!("Android proc check failed: {payload}"),
                )))
            }
        }
        "gen-device-key" => {
            let name = args.get(2).map(String::as_str).unwrap_or("Android-Device");
            let id = tavern_core::pairing::HostIdentity::generate(name);
            emit_json(&ApiResponse::success(serde_json::json!({
                "device_id": format!("dev-{}", id.fingerprint),
                "device_name": name,
                "public_key_base64": id.public_key_base64,
                "secret_key_base64": id.secret_key_base64,
                "fingerprint": id.fingerprint,
            })))
        }
        "sign-pair-claim" => {
            if args.len() < 6 {
                return emit_json(&ApiResponse::<()>::failure(CoreError::new(
                    ErrorCode::MissingConfig,
                    "缺少参数: sign-pair-claim <invite-json> <device-id> <device-name> <secret-b64>",
                )));
            }
            let raw = match fs::read_to_string(&args[2]) {
                Ok(s) => s,
                Err(e) => {
                    return emit_json(&ApiResponse::<()>::failure(CoreError::new(
                        ErrorCode::IoError,
                        e.to_string(),
                    )))
                }
            };
            let invite: tavern_core::pairing::PairingInvitation =
                match serde_json::from_str(raw.trim_start_matches('\u{feff}')) {
                    Ok(v) => v,
                    Err(e) => {
                        return emit_json(&ApiResponse::<()>::failure(CoreError::new(
                            ErrorCode::InvalidJson,
                            e.to_string(),
                        )))
                    }
                };
            match tavern_core::pairing::create_pairing_claim(&invite, &args[3], &args[4], &args[5])
            {
                Ok(claim) => emit_json(&ApiResponse::success(claim)),
                Err(e) => emit_json(&ApiResponse::<()>::failure(e)),
            }
        }
        "sign-auth-challenge" => {
            if args.len() < 4 {
                return emit_json(&ApiResponse::<()>::failure(CoreError::new(
                    ErrorCode::MissingConfig,
                    "缺少参数: sign-auth-challenge <challenge-json> <secret-b64>",
                )));
            }
            let raw = match fs::read_to_string(&args[2]) {
                Ok(s) => s,
                Err(e) => {
                    return emit_json(&ApiResponse::<()>::failure(CoreError::new(
                        ErrorCode::IoError,
                        e.to_string(),
                    )))
                }
            };
            let ch: tavern_core::pairing::AuthChallenge =
                match serde_json::from_str(raw.trim_start_matches('\u{feff}')) {
                    Ok(v) => v,
                    Err(e) => {
                        return emit_json(&ApiResponse::<()>::failure(CoreError::new(
                            ErrorCode::InvalidJson,
                            e.to_string(),
                        )))
                    }
                };
            match tavern_core::pairing::sign_auth_challenge(&ch, &args[3]) {
                Ok(resp) => emit_json(&ApiResponse::success(resp)),
                Err(e) => emit_json(&ApiResponse::<()>::failure(e)),
            }
        }
        other => {
            eprintln!("Unknown subcommand: {other}");
            ExitCode::from(2)
        }
    }
}
