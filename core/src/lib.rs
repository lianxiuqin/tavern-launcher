#[cfg(target_os = "android")]
pub mod android_proc;
pub mod backup;
pub mod bundle;
pub mod error;
pub mod ffi;
pub mod files_diag;
pub mod install;
pub mod manifest;
pub mod pairing;
pub mod path_guard;
pub mod remote_proxy;
pub mod signing;
pub mod state;
pub mod tunnel;
pub mod update;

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

    // === S08 Tests: Restricted file management, program diff, migration, redacted diagnostics ===

    #[test]
    fn s08_file_guards_program_diff_migration_and_redacted_diagnostics() {
        use crate::files_diag::{
            build_delete_warning, copy_and_verify_directory, detect_program_modifications,
            safe_write_managed_file, DiagnosticEntry, DiagnosticRingBuffer,
        };

        let dir = temp_test_dir("s08-files");
        let mut env = make_env("env-s08", "文件测试", &dir, 28701);
        let prog = PathBuf::from(&env.program_root);
        fs::create_dir_all(&prog).unwrap();

        // Must fail without disclaimer
        assert_eq!(
            safe_write_managed_file(&env, &prog, "config.yaml", b"port: 28701", false)
                .unwrap_err()
                .code,
            ErrorCode::PermissionDenied
        );

        // Must fail while Running / Starting / Stopping
        for busy in [
            EnvLifecycleState::Starting,
            EnvLifecycleState::Running,
            EnvLifecycleState::Stopping,
        ] {
            env.state = busy;
            assert_eq!(
                safe_write_managed_file(&env, &prog, "config.yaml", b"port: 28701", true)
                    .unwrap_err()
                    .code,
                ErrorCode::EnvNotStopped
            );
        }

        // Stopped + disclaimer acknowledged -> succeeds
        env.state = EnvLifecycleState::Stopped;
        let item = safe_write_managed_file(&env, &prog, "config.yaml", b"port: 28701\n", true)
            .expect("write while stopped");
        assert_eq!(item.relative_path, "config.yaml");

        // Traversal blocked even when stopped
        assert_eq!(
            safe_write_managed_file(&env, &prog, "../outside.txt", b"bad", true)
                .unwrap_err()
                .code,
            ErrorCode::PathTraversal
        );

        // Program modification detection
        let mut baseline = BTreeMap::new();
        baseline.insert("config.yaml".to_string(), item.sha256.clone());
        baseline.insert("removed.js".to_string(), "00".repeat(32));
        fs::write(prog.join("config.yaml"), b"port: 28701\n# edited\n").unwrap();
        fs::write(prog.join("added.js"), b"// local tweak").unwrap();
        let diff = detect_program_modifications(&prog, &baseline).unwrap();
        assert_eq!(diff.added, vec!["added.js"]);
        assert_eq!(diff.modified, vec!["config.yaml"]);
        assert_eq!(diff.deleted, vec!["removed.js"]);

        // Safe directory migration preserves original & copies verified files
        let migrated = dir.join("migrated-program");
        let count = copy_and_verify_directory(&prog, &migrated).unwrap();
        assert_eq!(count, 2);
        assert!(prog.join("config.yaml").is_file());
        assert!(migrated.join("config.yaml").is_file());

        // Delete warning reminds backup
        let warn = build_delete_warning("文件测试", std::slice::from_ref(&prog));
        assert!(warn.backup_reminder.contains("备份"));
        assert!(warn.preserves_unlisted_user_data);

        // Bounded ring buffer + synthetic secret scrubbing + manual export
        let mut ring = DiagnosticRingBuffer::new(3);
        for i in 0..5 {
            ring.push(DiagnosticEntry {
                utc: format!("2026-12-17T08:00:0{i}Z"),
                launcher_version: "0.1.0-dev".into(),
                env_id: Some("env-s08".into()),
                stage: "test".into(),
                error_code: None,
                message: format!(
                    "msg-{i} key=SYNTHETIC_SECRET_99999 token=sk-abc123456 path=C:\\Users\\alice\\data"
                ),
            });
        }
        let diag_file = dir.join("diag.json");
        let exported = ring.export_to_file(&diag_file).unwrap();
        assert_eq!(exported.entry_count, 3);
        assert!(!exported.auto_upload);
        let raw_diag = fs::read_to_string(&diag_file).unwrap();
        assert!(!raw_diag.contains("SYNTHETIC_SECRET_99999"));
        assert!(!raw_diag.contains("sk-abc123456"));
        assert!(!raw_diag.contains("alice"));
        assert!(raw_diag.contains("<USER>"));

        let _ = fs::remove_dir_all(&dir);
    }

    // === S09 Tests: Cross-platform backup & restore, AEAD encryption, secret exclusion ===

    #[test]
    fn s09_cross_platform_backup_restore_encryption_and_secret_rules() {
        use crate::backup::{export_manual_backup, restore_backup, BackupExportOptions};

        let dir = temp_test_dir("s09-backup");
        let src_env = make_env("src", "源环境", &dir, 28801);
        let src_data = PathBuf::from(&src_env.data_root);
        let src_prog = PathBuf::from(&src_env.program_root);
        fs::create_dir_all(src_data.join("default-user/chats/Hero")).unwrap();
        fs::create_dir_all(src_prog.join("stock/public/scripts/extensions/third-party/my-ext"))
            .unwrap();
        fs::create_dir_all(src_prog.join("stock/plugins")).unwrap();

        let chat_bytes = b"{\"name\":\"Hero\"}\n{\"mes\":\"hello cross platform\"}\n";
        fs::write(
            src_data.join("default-user/chats/Hero/c1.jsonl"),
            chat_bytes,
        )
        .unwrap();
        fs::write(
            src_data.join("secrets.json"),
            b"{\"api_key\":\"sk-live-secret\"}",
        )
        .unwrap();
        fs::write(
            src_data.join("device-keypair.json"),
            b"{\"secret_key\":\"NEVER\"}",
        )
        .unwrap();
        fs::write(
            src_prog.join("config.yaml"),
            b"port: 28801\n# path C:\\Users\\bob\\st\n",
        )
        .unwrap();
        fs::write(
            src_prog.join("stock/public/scripts/extensions/third-party/my-ext/index.js"),
            b"console.log('ext');",
        )
        .unwrap();
        fs::write(src_prog.join("stock/plugins/native.dll"), b"MZ-win-binary").unwrap();
        fs::write(
            src_prog.join("stock/plugins/helper.js"),
            b"export const ok = 1;",
        )
        .unwrap();

        // 1. Default encrypted export (excludes secrets & pairing keys & native .dll; redacts text)
        let bkp_enc = dir.join("win-to-android.tlbkp");
        let mf = export_manual_backup(
            &src_env,
            TargetPlatform::Windows,
            &bkp_enc,
            &BackupExportOptions {
                include_secrets: false,
                redact_text_configs: true,
                passphrase: Some("Correct-Horse-42".into()),
            },
        )
        .unwrap();
        assert!(mf.encrypted);
        assert!(!mf.include_secrets);
        assert!(mf
            .excluded_items
            .iter()
            .any(|e| e.relative_path.contains("secrets.json")));
        assert!(mf
            .excluded_items
            .iter()
            .any(|e| e.relative_path.contains("device-keypair.json")));
        assert!(mf
            .excluded_items
            .iter()
            .any(|e| e.relative_path.contains("native.dll")));

        // 2. Restore Windows -> Android: test negative guards first
        let mut dst_env = make_env("dst-and", "手机环境", &dir, 28802);
        fs::create_dir_all(&dst_env.data_root).unwrap();
        fs::write(PathBuf::from(&dst_env.data_root).join("old.txt"), b"old").unwrap();

        // Running target rejected
        dst_env.state = EnvLifecycleState::Running;
        assert_eq!(
            restore_backup(
                &dst_env,
                TargetPlatform::Android,
                &bkp_enc,
                Some("Correct-Horse-42"),
                true,
                100_000_000
            )
            .unwrap_err()
            .code,
            ErrorCode::EnvNotStopped
        );
        dst_env.state = EnvLifecycleState::Stopped;

        // Missing overwrite confirmation rejected
        assert_eq!(
            restore_backup(
                &dst_env,
                TargetPlatform::Android,
                &bkp_enc,
                Some("Correct-Horse-42"),
                false,
                100_000_000
            )
            .unwrap_err()
            .code,
            ErrorCode::PermissionDenied
        );

        // Wrong passphrase & missing passphrase rejected
        assert_eq!(
            restore_backup(
                &dst_env,
                TargetPlatform::Android,
                &bkp_enc,
                Some("Wrong-Pass"),
                true,
                100_000_000
            )
            .unwrap_err()
            .code,
            ErrorCode::SignatureInvalid
        );
        assert_eq!(
            restore_backup(
                &dst_env,
                TargetPlatform::Android,
                &bkp_enc,
                None,
                true,
                100_000_000
            )
            .unwrap_err()
            .code,
            ErrorCode::SignatureInvalid
        );

        // Insufficient space rejected
        assert_eq!(
            restore_backup(
                &dst_env,
                TargetPlatform::Android,
                &bkp_enc,
                Some("Correct-Horse-42"),
                true,
                1024
            )
            .unwrap_err()
            .code,
            ErrorCode::InsufficientSpace
        );

        // 3. Valid Windows -> Android restore succeeds, preserves old copy, verifies chat & plugin & redaction
        let rep = restore_backup(
            &dst_env,
            TargetPlatform::Android,
            &bkp_enc,
            Some("Correct-Horse-42"),
            true,
            100_000_000,
        )
        .unwrap();
        assert_eq!(rep.source_platform, TargetPlatform::Windows);
        assert_eq!(rep.target_platform, TargetPlatform::Android);
        assert!(rep.verified_hashes_matched);
        assert!(rep.previous_backup_preserved_at.is_some());
        assert_eq!(
            fs::read(PathBuf::from(&dst_env.data_root).join("default-user/chats/Hero/c1.jsonl"))
                .unwrap(),
            chat_bytes
        );
        assert!(!PathBuf::from(&dst_env.data_root)
            .join("secrets.json")
            .exists());
        assert!(!PathBuf::from(&dst_env.data_root)
            .join("device-keypair.json")
            .exists());
        assert!(PathBuf::from(&dst_env.program_root)
            .join("stock/public/scripts/extensions/third-party/my-ext/index.js")
            .is_file());
        assert!(PathBuf::from(&dst_env.program_root)
            .join("stock/plugins/helper.js")
            .is_file());
        assert!(!PathBuf::from(&dst_env.program_root)
            .join("stock/plugins/native.dll")
            .exists());
        let restored_cfg =
            fs::read_to_string(PathBuf::from(&dst_env.program_root).join("config.yaml")).unwrap();
        assert!(!restored_cfg.contains("bob"));

        // 4. Reverse direction Android -> Windows with opt-in secrets (still excludes pairing key!)
        let bkp_plain = dir.join("android-to-win.tlbkp");
        let mf_with_sec = export_manual_backup(
            &src_env,
            TargetPlatform::Android,
            &bkp_plain,
            &BackupExportOptions {
                include_secrets: true,
                redact_text_configs: false,
                passphrase: None,
            },
        )
        .unwrap();
        assert!(mf_with_sec.include_secrets);
        assert!(mf_with_sec
            .entries
            .iter()
            .any(|e| e.archive_path.contains("secrets.json")));
        assert!(mf_with_sec
            .excluded_items
            .iter()
            .any(|e| e.relative_path.contains("device-keypair.json")));

        let dst_win = make_env("dst-win", "恢复桌面", &dir, 28803);
        let rep_rev = restore_backup(
            &dst_win,
            TargetPlatform::Windows,
            &bkp_plain,
            None,
            true,
            100_000_000,
        )
        .unwrap();
        assert_eq!(rep_rev.source_platform, TargetPlatform::Android);
        assert_eq!(rep_rev.target_platform, TargetPlatform::Windows);
        assert!(PathBuf::from(&dst_win.data_root)
            .join("secrets.json")
            .is_file());

        let _ = fs::remove_dir_all(&dir);
    }

    // === S10 & S11 Tests: Pairing, Challenge-Response, Multi-Host Identity, Permissions & Revocation ===

    #[test]
    fn s10_s11_pairing_challenge_permissions_share_toggle_and_revocation() {
        use crate::pairing::{
            create_pairing_claim, sign_auth_challenge, verify_host_identity_pin, HostIdentity,
            PairingManager, RemoteAction, SavedDesktopHost,
        };

        // Two PCs with identical display name have distinct cryptographic identities
        let host_a = HostIdentity::generate("我的电脑");
        let host_b = HostIdentity::generate("我的电脑");
        assert_ne!(host_a.host_id, host_b.host_id);
        assert_ne!(host_a.public_key_base64, host_b.public_key_base64);

        let saved_a = SavedDesktopHost {
            host_id: host_a.host_id.clone(),
            host_name: host_a.host_name.clone(),
            pinned_public_key_base64: host_a.public_key_base64.clone(),
            last_known_addr: "192.168.1.10:29000".into(),
        };
        assert!(
            verify_host_identity_pin(&saved_a, &host_a.host_id, &host_a.public_key_base64).is_ok()
        );
        assert_eq!(
            verify_host_identity_pin(&saved_a, &host_b.host_id, &host_b.public_key_base64)
                .unwrap_err()
                .code,
            ErrorCode::HostIdentityChanged
        );

        let mut mgr = PairingManager::new(host_a);
        let now = 1_700_000_000u64;

        // Expired invite rejected
        let exp_inv = mgr.create_invitation("192.168.1.10:29000", now, 60);
        let std_kp = generate_ed25519_keypair("phone-std");
        let exp_claim =
            create_pairing_claim(&exp_inv, "phone-std", "普通手机", &std_kp.secret_key_base64)
                .unwrap();
        assert_eq!(
            mgr.confirm_pairing(&exp_claim, false, BTreeSet::new(), now + 120)
                .unwrap_err()
                .code,
            ErrorCode::PairingInviteExpired
        );

        // Pair Standard phone (grant_admin=false by default) with initial access to env-a
        let inv1 = mgr.create_invitation("192.168.1.10:29000", now, 120);
        let claim1 =
            create_pairing_claim(&inv1, "phone-std", "普通手机", &std_kp.secret_key_base64)
                .unwrap();
        let mut init_envs = BTreeSet::new();
        init_envs.insert("env-a".to_string());
        mgr.confirm_pairing(&claim1, false, init_envs, now + 5)
            .unwrap();

        // Re-using the same one-time invite fails
        assert_eq!(
            mgr.confirm_pairing(&claim1, false, BTreeSet::new(), now + 10)
                .unwrap_err()
                .code,
            ErrorCode::PairingInviteUsed
        );

        // Pair Admin phone
        let inv2 = mgr.create_invitation("192.168.1.10:29000", now, 120);
        let adm_kp = generate_ed25519_keypair("phone-admin");
        let claim2 =
            create_pairing_claim(&inv2, "phone-admin", "管理手机", &adm_kp.secret_key_base64)
                .unwrap();
        mgr.confirm_pairing(&claim2, true, BTreeSet::new(), now + 10)
            .unwrap();

        // Challenge-response auth for both devices + replay rejection
        let ch_std = mgr.issue_challenge("phone-std", now + 20, 60).unwrap();
        let resp_std = sign_auth_challenge(&ch_std, &std_kp.secret_key_base64).unwrap();
        let sess_std = mgr.verify_challenge(&resp_std, now + 25, 3600).unwrap();
        assert_eq!(
            mgr.verify_challenge(&resp_std, now + 26, 3600)
                .unwrap_err()
                .code,
            ErrorCode::ChallengeReused
        );

        let ch_adm = mgr.issue_challenge("phone-admin", now + 20, 60).unwrap();
        let resp_adm = sign_auth_challenge(&ch_adm, &adm_kp.secret_key_base64).unwrap();
        let sess_adm = mgr.verify_challenge(&resp_adm, now + 25, 3600).unwrap();

        // Standard device permission matrix
        assert!(mgr
            .authorize(
                &sess_std.session_token,
                RemoteAction::EnterTavern,
                Some("env-a"),
                true,
                now + 30
            )
            .is_ok());
        assert_eq!(
            mgr.authorize(
                &sess_std.session_token,
                RemoteAction::EnterTavern,
                Some("env-b"),
                true,
                now + 30
            )
            .unwrap_err()
            .code,
            ErrorCode::PermissionDenied
        );
        assert_eq!(
            mgr.authorize(
                &sess_std.session_token,
                RemoteAction::StartStopEnvironment,
                Some("env-a"),
                true,
                now + 30
            )
            .unwrap_err()
            .code,
            ErrorCode::PermissionDenied
        );

        // Grant env-b without re-pairing, then revoke env-a immediately (env-b stays active)
        mgr.grant_env_access("phone-std", "env-b").unwrap();
        assert!(mgr
            .authorize(
                &sess_std.session_token,
                RemoteAction::EnterTavern,
                Some("env-b"),
                true,
                now + 31
            )
            .is_ok());
        mgr.revoke_env_access("phone-std", "env-a").unwrap();
        assert_eq!(
            mgr.authorize(
                &sess_std.session_token,
                RemoteAction::EnterTavern,
                Some("env-a"),
                true,
                now + 32
            )
            .unwrap_err()
            .code,
            ErrorCode::PermissionDenied
        );
        assert!(mgr
            .authorize(
                &sess_std.session_token,
                RemoteAction::EnterTavern,
                Some("env-b"),
                true,
                now + 32
            )
            .is_ok());

        // Disabling LAN share blocks remote access immediately while retaining allowlist for restore preview
        assert_eq!(
            mgr.authorize(
                &sess_std.session_token,
                RemoteAction::EnterTavern,
                Some("env-b"),
                false,
                now + 33
            )
            .unwrap_err()
            .code,
            ErrorCode::LanSharingDisabled
        );
        let preview = mgr.preview_restored_devices_for_env("env-b");
        assert!(preview.iter().any(|s| s.contains("普通手机")));
        assert!(preview.iter().any(|s| s.contains("管理手机")));

        // Admin manages even unshared environments & high-impact actions require initiator confirmation
        assert!(mgr
            .authorize(
                &sess_adm.session_token,
                RemoteAction::StartStopEnvironment,
                Some("env-c"),
                false,
                now + 35
            )
            .is_ok());
        assert!(RemoteAction::DeleteEnvironment.requires_initiator_confirmation());
        assert!(RemoteAction::OverwriteRestore.requires_initiator_confirmation());
        assert!(RemoteAction::GrantAdminRole.requires_initiator_confirmation());
        assert!(RemoteAction::GlobalExit.requires_initiator_confirmation());
        assert!(!RemoteAction::ViewEnvironment.requires_initiator_confirmation());

        // Unpairing/revoking standard phone drops its sessions immediately without affecting admin
        let dropped = mgr.unpair_device("phone-std").unwrap();
        assert_eq!(dropped, 1);
        assert_eq!(
            mgr.authorize(
                &sess_std.session_token,
                RemoteAction::EnterTavern,
                Some("env-b"),
                true,
                now + 40
            )
            .unwrap_err()
            .code,
            ErrorCode::DeviceNotPaired
        );
        assert_eq!(
            mgr.issue_challenge("phone-std", now + 40, 60)
                .unwrap_err()
                .code,
            ErrorCode::DeviceRevoked
        );
        assert!(mgr
            .authorize(
                &sess_adm.session_token,
                RemoteAction::ViewAdminLogs,
                None,
                false,
                now + 40
            )
            .is_ok());

        // Admin can connect to unshared ST environments directly (v0.1.0-dev.7 policy)
        assert!(mgr
            .authorize(
                &sess_adm.session_token,
                RemoteAction::EnterTavern,
                Some("env-c"),
                false,
                now + 40
            )
            .is_ok());
    }

    #[test]
    fn two_step_pairing_and_machine_fingerprint_binding() {
        use crate::pairing::{
            compute_machine_fingerprint, create_pairing_claim_with_fingerprint,
            sign_auth_challenge_with_fingerprint, HostIdentity, PairingManager,
        };

        let host = HostIdentity::generate("Desktop-PC");
        let mut mgr = PairingManager::new(host);
        let now = 1_700_000_000u64;
        let inv = mgr.create_invitation_with_candidates(
            "192.168.137.1:29001",
            vec!["192.168.137.1:29001".into(), "192.168.1.20:29001".into()],
            now,
            180,
        );
        let kp = generate_ed25519_keypair("phone-fp");
        let fp_orig =
            compute_machine_fingerprint("aid-1", "BrandX", "ModelY", "devZ", "qcom", "salt-1");
        let fp_cloned =
            compute_machine_fingerprint("aid-2", "BrandX", "ModelY", "devZ", "qcom", "salt-1");
        assert_ne!(fp_orig, fp_cloned);

        let claim = create_pairing_claim_with_fingerprint(
            &inv,
            "phone-fp",
            "My Android",
            &fp_orig,
            &kp.secret_key_base64,
        )
        .unwrap();

        // Step 1: phone submits request -> pending
        let pending = mgr.submit_pairing_request(claim, now + 5).unwrap();
        assert_eq!(
            mgr.pairing_status_for_device("phone-fp", &fp_orig).status,
            "pending"
        );

        // Step 2: desktop approves as Standard for env-a
        let mut envs = BTreeSet::new();
        envs.insert("env-a".to_string());
        mgr.approve_pending_request(&pending.request_id, false, envs, now + 10)
            .unwrap();
        let st = mgr.pairing_status_for_device("phone-fp", &fp_orig);
        assert_eq!(st.status, "paired");
        assert_eq!(st.role, Some(DeviceRole::Standard));

        // Cloned device with stolen private key but different machine fingerprint is rejected!
        let ch = mgr.issue_challenge("phone-fp", now + 20, 60).unwrap();
        let bad_resp =
            sign_auth_challenge_with_fingerprint(&ch, &fp_cloned, &kp.secret_key_base64).unwrap();
        assert_eq!(
            mgr.verify_challenge(&bad_resp, now + 21, 3600)
                .unwrap_err()
                .code,
            ErrorCode::SignatureInvalid
        );

        // Original device with matching machine fingerprint succeeds
        let ch2 = mgr.issue_challenge("phone-fp", now + 22, 60).unwrap();
        let ok_resp =
            sign_auth_challenge_with_fingerprint(&ch2, &fp_orig, &kp.secret_key_base64).unwrap();
        assert!(mgr.verify_challenge(&ok_resp, now + 23, 3600).is_ok());
    }

    // === S13 Tests: Transactional ST bundle update, fault injection, backup rotation ===

    #[test]
    fn s13_update_transaction_fault_injection_and_single_auto_backup_rotation() {
        use crate::update::{
            evaluate_st_update_preflight, execute_st_update_transaction, UpdateFaultPoint,
            UpdateStage,
        };

        let dir = temp_test_dir("s13-update");
        let slots = dir.join("slots");
        fs::create_dir_all(&slots).unwrap();

        let mut env = make_env("env-u1", "更新演练", &dir, 28901);
        let prog1 = PathBuf::from(&env.program_root);
        let data1 = PathBuf::from(&env.data_root);
        fs::create_dir_all(prog1.join("stock/public/scripts/extensions/third-party/ext1")).unwrap();
        fs::create_dir_all(data1.join("chats")).unwrap();
        fs::write(
            prog1.join("stock/server.js"),
            b"// locally edited server.js",
        )
        .unwrap();
        fs::write(prog1.join("config.yaml"), b"port: 28901\n").unwrap();
        fs::write(
            prog1.join("stock/public/scripts/extensions/third-party/ext1/a.js"),
            b"ext-v1",
        )
        .unwrap();
        fs::write(data1.join("chats/c1.jsonl"), b"{\"mes\":\"keep-me\"}\n").unwrap();

        let b2_dir = dir.join("pkg-b2");
        fs::create_dir_all(&b2_dir).unwrap();
        let (zip_b2, mut env_b2, _ring_b2) = build_signed_test_bundle(
            &b2_dir,
            TargetPlatform::Windows,
            TargetArch::X64,
            &[("stock/server.js", b"// clean build 2 server.js")],
        );
        let kp2 = generate_ed25519_keypair("s13-key");
        let mut ring2 = TrustedKeyRing::new();
        ring2.insert_base64(&kp2.key_id, &kp2.public_key_base64);
        env_b2.manifest.build_number = 2;
        env_b2.manifest.key_id = kp2.key_id.clone();
        let signed_b2 =
            sign_manifest_with_secret_b64(&env_b2.manifest, &kp2.secret_key_base64).unwrap();

        let mut baseline = BTreeMap::new();
        baseline.insert("stock/server.js".to_string(), "11".repeat(32));
        let pre = evaluate_st_update_preflight(
            &env,
            &signed_b2,
            &TargetSpec::windows_x64(),
            &ring2,
            &baseline,
            1_000_000_000,
        )
        .unwrap();
        assert!(!pre.auto_checked);
        assert!(pre.requires_local_edit_confirmation);
        assert!(pre
            .local_program_diff
            .modified
            .contains(&"stock/server.js".to_string()));

        // 1. Fault injection at AutoVerify: must NOT rotate backup or switch pointers
        let orig_prog = env.program_root.clone();
        let res_fail = execute_st_update_transaction(
            &mut env,
            &signed_b2,
            &zip_b2,
            &TargetSpec::windows_x64(),
            &ring2,
            &slots,
            1_000_000_000,
            true,
            true,
            Some(UpdateFaultPoint::FailDuringAutoVerify),
            |_, _, _| Ok(()),
        );
        assert!(!res_fail.succeeded);
        assert_eq!(res_fail.failed_stage, Some(UpdateStage::AutoVerify));
        assert!(!res_fail.auto_backup_rotated);
        assert_eq!(env.program_root, orig_prog);
        assert_eq!(env.build_number, 1);
        assert!(res_fail
            .manual_recovery_options
            .contains(&"manual_reopen_previous".to_string()));

        let _ = fs::remove_dir_all(slots.join("slot-b2-env-u1"));

        // 2. Successful update to build #2
        let res_ok2 = execute_st_update_transaction(
            &mut env,
            &signed_b2,
            &zip_b2,
            &TargetSpec::windows_x64(),
            &ring2,
            &slots,
            1_000_000_000,
            true,
            true,
            None,
            |new_prog, new_data, bkp| {
                assert!(new_prog.join("stock/server.js").is_file());
                assert!(new_data.join("chats/c1.jsonl").is_file());
                assert!(bkp.join("data/chats/c1.jsonl").is_file());
                Ok(())
            },
        );
        assert!(res_ok2.succeeded);
        assert!(res_ok2.auto_backup_rotated);
        assert_eq!(env.build_number, 2);
        assert_eq!(
            fs::read(PathBuf::from(&env.program_root).join("stock/server.js")).unwrap(),
            b"// clean build 2 server.js"
        );
        assert_eq!(
            fs::read(PathBuf::from(&env.data_root).join("chats/c1.jsonl")).unwrap(),
            b"{\"mes\":\"keep-me\"}\n"
        );
        let bkp_b1 = PathBuf::from(env.previous_slot.as_ref().unwrap());
        assert!(bkp_b1.join("program/stock/server.js").is_file());

        // 3. Consecutive update to build #3 rotates out grand-previous backup-before-b2
        let mut m3 = env_b2.manifest.clone();
        m3.build_number = 3;
        let signed_b3 = sign_manifest_with_secret_b64(&m3, &kp2.secret_key_base64).unwrap();
        let res_ok3 = execute_st_update_transaction(
            &mut env,
            &signed_b3,
            &zip_b2,
            &TargetSpec::windows_x64(),
            &ring2,
            &slots,
            1_000_000_000,
            true,
            false,
            None,
            |_, _, _| Ok(()),
        );
        assert!(res_ok3.succeeded);
        assert_eq!(env.build_number, 3);
        assert!(
            !bkp_b1.exists(),
            "grand-previous auto-backup must be rotated out"
        );
        assert!(PathBuf::from(env.previous_slot.as_ref().unwrap()).exists());

        let _ = fs::remove_dir_all(&dir);
    }
}
