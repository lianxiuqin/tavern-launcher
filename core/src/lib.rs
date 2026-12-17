#[cfg(target_os = "android")]
pub mod android_proc;
pub mod bundle;
pub mod error;
pub mod ffi;
pub mod manifest;
pub mod path_guard;
pub mod signing;
pub mod state;

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::fs::{self, File};
    use std::io::Write;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::thread;
    use std::time::{SystemTime, UNIX_EPOCH};

    use sha2::{Digest, Sha256};
    use zip::write::SimpleFileOptions;
    use zip::ZipWriter;

    use crate::bundle::{
        check_runtime_health, compute_files_digest, hash_file_sha256, install_verified_bundle,
    };
    use crate::error::ErrorCode;
    use crate::manifest::{
        validate_manifest_json, BundleManifest, TargetArch, TargetPlatform, TargetSpec,
        FIXED_NODE_VERSION, SUPPORTED_ST_VERSION,
    };
    use crate::path_guard::{
        normalize_relative_path, validate_archive_entries, validate_host_base_dir, ArchiveEntryMeta,
    };
    use crate::signing::{
        generate_ed25519_keypair, sign_manifest_with_secret_b64, verify_signed_envelope,
        TrustedKeyRing,
    };
    use crate::state::{
        DeviceAuthorization, DeviceRole, EnvLifecycleState, EnvironmentRecord, OperationArbiter,
        OperationKind, OperationOutcome, OperationRequest, RuntimeEvidence, StateDocument,
        StateStore,
    };

    fn temp_test_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("tavern-core-test-{tag}-{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn valid_manifest_json(platform: &str, arch: &str) -> String {
        format!(
            r#"{{
                "format_version": 1,
                "app_id": "sillytavern",
                "variant": "stock",
                "st_version": "{SUPPORTED_ST_VERSION}",
                "build_number": 1,
                "platform": "{platform}",
                "arch": "{arch}",
                "node_version": "{FIXED_NODE_VERSION}",
                "entry": "stock/server.js",
                "download_size": 1024,
                "extracted_size": 4096,
                "package_bytes": 1024,
                "files_digest_sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "sha256": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                "signature_algorithm": "ed25519",
                "key_id": "test-release-key-2026"
            }}"#
        )
    }

    fn build_signed_test_bundle(
        dir: &std::path::Path,
        platform: TargetPlatform,
        arch: TargetArch,
        files: &[(&str, &[u8])],
    ) -> (
        PathBuf,
        crate::signing::SignedBundleEnvelope,
        TrustedKeyRing,
    ) {
        let zip_path = dir.join("bundle.zip");
        let f = File::create(&zip_path).unwrap();
        let mut zw = ZipWriter::new(f);
        let opts = SimpleFileOptions::default();

        let mut file_hashes = BTreeMap::new();
        let mut extracted_size = 0u64;
        for (name, data) in files {
            zw.start_file(*name, opts).unwrap();
            zw.write_all(data).unwrap();
            let mut h = Sha256::new();
            h.update(data);
            file_hashes.insert((*name).to_string(), hex::encode(h.finalize()));
            extracted_size += data.len() as u64;
        }
        zw.finish().unwrap();

        let (pkg_len, pkg_sha) = hash_file_sha256(&zip_path).unwrap();
        let files_digest = compute_files_digest(&file_hashes);
        let kp = generate_ed25519_keypair("unit-test-key");
        let mut ring = TrustedKeyRing::new();
        ring.insert_base64(&kp.key_id, &kp.public_key_base64);

        let manifest = BundleManifest {
            format_version: 1,
            app_id: "sillytavern".to_string(),
            variant: "stock".to_string(),
            st_version: SUPPORTED_ST_VERSION.to_string(),
            build_number: 1,
            platform,
            arch,
            node_version: FIXED_NODE_VERSION.to_string(),
            entry: "stock/server.js".to_string(),
            download_size: pkg_len,
            extracted_size: extracted_size.max(pkg_len),
            package_bytes: pkg_len,
            files_digest_sha256: files_digest,
            sha256: pkg_sha,
            signature_algorithm: "ed25519".to_string(),
            key_id: kp.key_id.clone(),
        };
        let env = sign_manifest_with_secret_b64(&manifest, &kp.secret_key_base64).unwrap();
        (zip_path, env, ring)
    }

    fn make_env(id: &str, name: &str, root: &std::path::Path, port: u16) -> EnvironmentRecord {
        EnvironmentRecord {
            env_id: id.to_string(),
            display_name: name.to_string(),
            app_id: "sillytavern".to_string(),
            st_version: SUPPORTED_ST_VERSION.to_string(),
            build_number: 1,
            program_root: root.join(format!("{id}/program")).to_string_lossy().into(),
            data_root: root.join(format!("{id}/data")).to_string_lossy().into(),
            fixed_port: port,
            local_hostname: format!("st-{id}.localhost"),
            lan_shared: false,
            current_slot: Some("slot-1".to_string()),
            previous_slot: None,
            state: EnvLifecycleState::Stopped,
            task_stage: None,
            last_reliable_state: EnvLifecycleState::Stopped,
            last_failure: None,
            runtime_evidence: None,
        }
    }

    #[test]
    fn accepts_valid_windows_and_android_manifests() {
        let win = validate_manifest_json(
            &valid_manifest_json("windows", "x64"),
            &TargetSpec::windows_x64(),
        )
        .expect("valid windows manifest");
        assert_eq!(win.normalized_entry, "stock/server.js");
        assert_eq!(win.canonical_payload_sha256.len(), 64);

        let and = validate_manifest_json(
            &valid_manifest_json("android", "arm64"),
            &TargetSpec::android_arm64(),
        )
        .expect("valid android manifest");
        assert_eq!(and.normalized_entry, "stock/server.js");
        assert_ne!(win.canonical_payload_sha256, and.canonical_payload_sha256);
    }

    #[test]
    fn rejects_empty_config() {
        let err = validate_manifest_json("   ", &TargetSpec::windows_x64()).unwrap_err();
        assert_eq!(err.code, ErrorCode::MissingConfig);
    }

    #[test]
    fn rejects_wrong_platform_and_node_version() {
        let err_plat = validate_manifest_json(
            &valid_manifest_json("android", "arm64"),
            &TargetSpec::windows_x64(),
        )
        .unwrap_err();
        assert_eq!(err_plat.code, ErrorCode::PlatformMismatch);

        let bad_node = valid_manifest_json("windows", "x64").replace("24.24.0", "22.11.0");
        let err_node = validate_manifest_json(&bad_node, &TargetSpec::windows_x64()).unwrap_err();
        assert_eq!(err_node.code, ErrorCode::NodeVersionMismatch);
    }

    #[test]
    fn rejects_ct_and_async_opt_in_v1() {
        let ct = valid_manifest_json("windows", "x64").replace("sillytavern", "cordis-tavern");
        assert_eq!(
            validate_manifest_json(&ct, &TargetSpec::windows_x64())
                .unwrap_err()
                .code,
            ErrorCode::UnsupportedApp
        );

        let opt = valid_manifest_json("windows", "x64").replace("\"stock\"", "\"async-opt\"");
        assert_eq!(
            validate_manifest_json(&opt, &TargetSpec::windows_x64())
                .unwrap_err()
                .code,
            ErrorCode::UnsupportedVariant
        );
    }

    #[test]
    fn supports_chinese_and_spaces_in_paths() {
        let norm = normalize_relative_path(r"我的酒馆/测试 角色\配置文件.yaml").unwrap();
        assert_eq!(norm, "我的酒馆/测试 角色/配置文件.yaml");

        let host = validate_host_base_dir(r"D:\我的应用\Tavern Launcher 数据\环境 01").unwrap();
        assert_eq!(host, r"D:\我的应用\Tavern Launcher 数据\环境 01");
    }

    #[test]
    fn rejects_path_traversal_absolute_and_reserved() {
        assert_eq!(
            normalize_relative_path("../escape.txt").unwrap_err().code,
            ErrorCode::PathTraversal
        );
        assert_eq!(
            normalize_relative_path("/etc/passwd").unwrap_err().code,
            ErrorCode::PathAbsolute
        );
        assert_eq!(
            normalize_relative_path(r"C:\Windows\System32")
                .unwrap_err()
                .code,
            ErrorCode::PathAbsolute
        );
        assert_eq!(
            normalize_relative_path("stock/CON.txt").unwrap_err().code,
            ErrorCode::PathReservedName
        );
    }

    #[test]
    fn validates_archive_collisions_symlinks_and_size() {
        let collision = vec![
            ArchiveEntryMeta {
                path: "stock/Readme.md".into(),
                size: 10,
                is_symlink: false,
                link_target: None,
            },
            ArchiveEntryMeta {
                path: "stock/readme.md".into(),
                size: 10,
                is_symlink: false,
                link_target: None,
            },
        ];
        assert_eq!(
            validate_archive_entries(&collision, 100).unwrap_err().code,
            ErrorCode::PathCaseCollision
        );

        let bad_link = vec![ArchiveEntryMeta {
            path: "stock/link".into(),
            size: 0,
            is_symlink: true,
            link_target: Some("../../outside".into()),
        }];
        assert_eq!(
            validate_archive_entries(&bad_link, 100).unwrap_err().code,
            ErrorCode::SymlinkEscape
        );

        let too_big = vec![ArchiveEntryMeta {
            path: "stock/big.bin".into(),
            size: 500,
            is_symlink: false,
            link_target: None,
        }];
        assert_eq!(
            validate_archive_entries(&too_big, 100).unwrap_err().code,
            ErrorCode::ExtractSizeExceeded
        );
    }

    // === S03 Tests: Ed25519 signing, verification, safe extraction, runtime health ===

    #[test]
    fn s03_signed_bundle_install_and_tamper_rejection() {
        let dir = temp_test_dir("s03-install");
        let (zip_path, mut env, ring) = build_signed_test_bundle(
            &dir,
            TargetPlatform::Windows,
            TargetArch::X64,
            &[
                ("stock/server.js", b"console.log('st 1.19.1');"),
                ("stock/default/config.yaml", b"port: 8000\n"),
            ],
        );

        // Positive install
        let dest_a = dir.join("inst-a");
        let rep = install_verified_bundle(
            &env,
            &zip_path,
            &dest_a,
            &TargetSpec::windows_x64(),
            &ring,
            1024 * 1024 * 1024,
            "tok-a",
        )
        .expect("valid signed install");
        assert_eq!(rep.files_extracted, 2);
        assert!(dest_a.join("stock/server.js").is_file());

        // Insufficient space rejected and leaves no staging leftover
        let dest_space = dir.join("inst-space");
        let err_space = install_verified_bundle(
            &env,
            &zip_path,
            &dest_space,
            &TargetSpec::windows_x64(),
            &ring,
            1024,
            "tok-space",
        )
        .unwrap_err();
        assert_eq!(err_space.code, ErrorCode::InsufficientSpace);
        assert!(!dest_space.exists());

        // Unknown key rejected
        let empty_ring = TrustedKeyRing::new();
        assert_eq!(
            verify_signed_envelope(&env, &TargetSpec::windows_x64(), &empty_ring)
                .unwrap_err()
                .code,
            ErrorCode::UnknownKeyId
        );

        // Tampered manifest field breaks Ed25519 signature
        env.manifest.build_number = 99;
        assert_eq!(
            verify_signed_envelope(&env, &TargetSpec::windows_x64(), &ring)
                .unwrap_err()
                .code,
            ErrorCode::SignatureInvalid
        );

        // Tampered archive bytes rejected
        env.manifest.build_number = 1;
        let mut raw = fs::read(&zip_path).unwrap();
        raw[0] ^= 0xff;
        let corrupt_zip = dir.join("corrupt.zip");
        fs::write(&corrupt_zip, &raw).unwrap();
        let dest_corrupt = dir.join("inst-corrupt");
        let err_corrupt = install_verified_bundle(
            &env,
            &corrupt_zip,
            &dest_corrupt,
            &TargetSpec::windows_x64(),
            &ring,
            1024 * 1024 * 1024,
            "tok-corrupt",
        )
        .unwrap_err();
        assert_eq!(err_corrupt.code, ErrorCode::ArchiveCorrupted);
        assert!(!dest_corrupt.exists());
        assert!(dest_a.join("stock/server.js").is_file());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn s03_runtime_health_reports_missing_and_corrupted_without_fallback() {
        let dir = temp_test_dir("s03-runtime");
        let fake_node = dir.join("node.exe");
        assert_eq!(
            check_runtime_health(&fake_node, "0000").unwrap_err().code,
            ErrorCode::RuntimeDamaged
        );

        fs::write(&fake_node, b"fake-node-binary").unwrap();
        let (_, sha) = hash_file_sha256(&fake_node).unwrap();
        let ok = check_runtime_health(&fake_node, &sha).unwrap();
        assert!(ok.healthy);
        assert!(ok.management_available);

        fs::write(&fake_node, b"corrupted-binary").unwrap();
        assert_eq!(
            check_runtime_health(&fake_node, &sha).unwrap_err().code,
            ErrorCode::RuntimeDamaged
        );

        let _ = fs::remove_dir_all(&dir);
    }

    // === S04 Tests: State machine, atomic persistence, concurrency & conflict rejection ===

    #[test]
    fn s04_concurrent_dual_start_reuses_single_instance() {
        let dir = temp_test_dir("s04-concurrent");
        let mut doc = StateDocument::new("host-01");
        let env = make_env("env-a", "环境甲", &dir, 28201);
        doc.environments.insert(env.env_id.clone(), env);

        let arbiter = Arc::new(OperationArbiter::new(doc));
        let mut handles = Vec::new();
        for i in 0..8 {
            let a = Arc::clone(&arbiter);
            handles.push(thread::spawn(move || {
                a.execute(OperationRequest {
                    request_id: format!("req-{i}"),
                    target_env_id: Some("env-a".to_string()),
                    actor_id: format!("client-{i}"),
                    kind: OperationKind::Start {
                        port_externally_occupied: false,
                    },
                })
            }));
        }

        let mut accepted = 0usize;
        let mut reused = 0usize;
        for h in handles {
            match h.join().unwrap().unwrap() {
                OperationOutcome::Accepted { .. } => accepted += 1,
                OperationOutcome::Reused { .. } => reused += 1,
            }
        }
        assert_eq!(accepted, 1, "exactly one opener spawns the instance");
        assert_eq!(reused, 7, "all other concurrent openers reuse the startup");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn s04_conflicts_directory_overlap_rename_port_and_global_exit() {
        let dir = temp_test_dir("s04-conflicts");
        let arbiter = OperationArbiter::new(StateDocument::new("host-01"));

        // Create env-a
        let env_a = make_env("env-a", "甲", &dir, 28301);
        fs::create_dir_all(&env_a.program_root).unwrap();
        fs::create_dir_all(&env_a.data_root).unwrap();
        arbiter.create_environment(env_a.clone()).unwrap();

        // Duplicate/overlapping directory rejected
        let mut env_dup = make_env("env-dup", "重复目录", &dir, 28302);
        env_dup.data_root = env_a.data_root.clone();
        assert_eq!(
            arbiter.create_environment(env_dup).unwrap_err().code,
            ErrorCode::DirectoryConflict
        );

        // Parent/child overlap rejected
        let mut env_child = make_env("env-child", "子目录重叠", &dir, 28303);
        env_child.data_root = format!("{}/nested", env_a.data_root);
        assert_eq!(
            arbiter.create_environment(env_child).unwrap_err().code,
            ErrorCode::DirectoryConflict
        );

        // External port occupancy rejected without changing fixed port
        let err_port = arbiter
            .execute(OperationRequest {
                request_id: "r-port".into(),
                target_env_id: Some("env-a".into()),
                actor_id: "desktop".into(),
                kind: OperationKind::Start {
                    port_externally_occupied: true,
                },
            })
            .unwrap_err();
        assert_eq!(err_port.code, ErrorCode::PortInUse);
        assert_eq!(arbiter.snapshot().environments["env-a"].fixed_port, 28301);

        // Start -> Starting -> conflict with BeginUpdate and EditFiles immediately rejected
        arbiter
            .execute(OperationRequest {
                request_id: "r-start".into(),
                target_env_id: Some("env-a".into()),
                actor_id: "desktop".into(),
                kind: OperationKind::Start {
                    port_externally_occupied: false,
                },
            })
            .unwrap();
        assert_eq!(
            arbiter
                .execute(OperationRequest {
                    request_id: "r-upd".into(),
                    target_env_id: Some("env-a".into()),
                    actor_id: "admin-phone".into(),
                    kind: OperationKind::BeginUpdate,
                })
                .unwrap_err()
                .code,
            ErrorCode::ConflictOperation
        );
        assert_eq!(
            arbiter
                .execute(OperationRequest {
                    request_id: "r-edit".into(),
                    target_env_id: Some("env-a".into()),
                    actor_id: "desktop".into(),
                    kind: OperationKind::EditFiles,
                })
                .unwrap_err()
                .code,
            ErrorCode::EnvNotStopped
        );

        // MarkRunning -> Stop -> Stopping -> EditFiles rejected -> MarkStopped -> Rename keeps stable ID/port/hostname
        arbiter
            .execute(OperationRequest {
                request_id: "r-run".into(),
                target_env_id: Some("env-a".into()),
                actor_id: "daemon".into(),
                kind: OperationKind::MarkRunning {
                    evidence: RuntimeEvidence {
                        pid: 4242,
                        executable_path: "node.exe".into(),
                        working_dir: env_a.program_root.clone(),
                        listening_addr: "127.0.0.1:28301".into(),
                        started_at_utc: "2026-12-17T08:00:00Z".into(),
                        process_creation_id: Some(123456789),
                    },
                },
            })
            .unwrap();
        // LAN share toggle allowed while running
        arbiter
            .execute(OperationRequest {
                request_id: "r-share".into(),
                target_env_id: Some("env-a".into()),
                actor_id: "desktop".into(),
                kind: OperationKind::ToggleLanShare { enabled: true },
            })
            .unwrap();
        assert!(arbiter.snapshot().environments["env-a"].lan_shared);

        arbiter
            .execute(OperationRequest {
                request_id: "r-stop".into(),
                target_env_id: Some("env-a".into()),
                actor_id: "desktop".into(),
                kind: OperationKind::Stop,
            })
            .unwrap();
        assert_eq!(
            arbiter
                .execute(OperationRequest {
                    request_id: "r-ren-busy".into(),
                    target_env_id: Some("env-a".into()),
                    actor_id: "desktop".into(),
                    kind: OperationKind::Rename {
                        new_name: "新名字".into(),
                    },
                })
                .unwrap_err()
                .code,
            ErrorCode::EnvNotStopped
        );
        arbiter
            .execute(OperationRequest {
                request_id: "r-stopped".into(),
                target_env_id: Some("env-a".into()),
                actor_id: "daemon".into(),
                kind: OperationKind::MarkStopped,
            })
            .unwrap();
        arbiter
            .execute(OperationRequest {
                request_id: "r-ren-ok".into(),
                target_env_id: Some("env-a".into()),
                actor_id: "desktop".into(),
                kind: OperationKind::Rename {
                    new_name: "酒馆甲-改名".into(),
                },
            })
            .unwrap();
        let snap = arbiter.snapshot();
        assert_eq!(snap.environments["env-a"].display_name, "酒馆甲-改名");
        assert_eq!(snap.environments["env-a"].fixed_port, 28301);
        assert_eq!(
            snap.environments["env-a"].local_hostname,
            "st-env-a.localhost"
        );

        // Global exit blocks remote restart immediately
        arbiter
            .execute(OperationRequest {
                request_id: "r-exit".into(),
                target_env_id: None,
                actor_id: "desktop".into(),
                kind: OperationKind::BeginGlobalExit,
            })
            .unwrap();
        assert_eq!(
            arbiter
                .execute(OperationRequest {
                    request_id: "r-remote-start".into(),
                    target_env_id: Some("env-a".into()),
                    actor_id: "admin-phone".into(),
                    kind: OperationKind::Start {
                        port_externally_occupied: false,
                    },
                })
                .unwrap_err()
                .code,
            ErrorCode::GlobalShuttingDown
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn s04_reboot_marks_active_unknown_and_detects_corrupted_state() {
        let dir = temp_test_dir("s04-boot");
        let state_path = dir.join("state.json");
        let store = StateStore::new(&state_path);

        let mut doc = StateDocument::new("host-01");
        let mut env_run = make_env("env-run", "运行中实例", &dir, 28401);
        env_run.state = EnvLifecycleState::Running;
        env_run.runtime_evidence = Some(RuntimeEvidence {
            pid: 9999,
            executable_path: "node.exe".into(),
            working_dir: env_run.program_root.clone(),
            listening_addr: "127.0.0.1:28401".into(),
            started_at_utc: "2026-12-17T08:00:00Z".into(),
            process_creation_id: Some(987654321),
        });
        let env_stop = make_env("env-stop", "已停止实例", &dir, 28402);
        doc.environments.insert(env_run.env_id.clone(), env_run);
        doc.environments.insert(env_stop.env_id.clone(), env_stop);
        let mut allowed = BTreeSet::new();
        allowed.insert("env-run".to_string());
        doc.authorizations.insert(
            "dev-1".to_string(),
            DeviceAuthorization {
                host_id: "host-01".into(),
                device_id: "dev-1".into(),
                role: DeviceRole::Standard,
                allowed_env_ids: allowed,
                revoked: false,
            },
        );

        store.save_atomic(&doc, "save-1").unwrap();
        let loaded = store.load_for_boot().unwrap();
        assert_eq!(
            loaded.environments["env-run"].state,
            EnvLifecycleState::Unknown
        );
        assert_eq!(
            loaded.environments["env-run"].last_reliable_state,
            EnvLifecycleState::Running
        );
        assert_eq!(
            loaded.environments["env-stop"].state,
            EnvLifecycleState::Stopped
        );

        // Truncated/corrupted state file refuses silent takeover
        fs::write(&state_path, "{ truncated json ").unwrap();
        assert_eq!(
            store.load_for_boot().unwrap_err().code,
            ErrorCode::StateCorrupted
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
