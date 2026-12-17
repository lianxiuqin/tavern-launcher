pub mod error;
pub mod ffi;
pub mod manifest;
pub mod path_guard;

#[cfg(test)]
mod tests {
    use crate::error::ErrorCode;
    use crate::manifest::{
        validate_manifest_json, TargetSpec, FIXED_NODE_VERSION, SUPPORTED_ST_VERSION,
    };
    use crate::path_guard::{
        normalize_relative_path, validate_archive_entries, validate_host_base_dir, ArchiveEntryMeta,
    };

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
}
