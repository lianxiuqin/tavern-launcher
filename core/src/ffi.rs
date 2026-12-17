use std::ffi::{CStr, CString};
use std::os::raw::c_char;

use crate::error::{ApiResponse, CoreError, ErrorCode};
use crate::manifest::{
    validate_manifest_json, TargetArch, TargetPlatform, TargetSpec, FIXED_NODE_VERSION,
};
use crate::path_guard::{normalize_relative_path, validate_host_base_dir};

pub fn core_version_json() -> String {
    serde_json::json!({
        "core_version": env!("CARGO_PKG_VERSION"),
        "fixed_node_version": FIXED_NODE_VERSION,
        "supported_st_version": crate::manifest::SUPPORTED_ST_VERSION,
    })
    .to_string()
}

pub fn validate_manifest_dispatch(
    manifest_json: &str,
    platform_str: &str,
    arch_str: &str,
) -> String {
    let target = match (platform_str, arch_str) {
        ("windows", "x64") => TargetSpec::windows_x64(),
        ("android", "arm64") => TargetSpec::android_arm64(),
        _ => {
            let err = CoreError::new(
                ErrorCode::PlatformMismatch,
                format!("不支持的目标平台组合: {platform_str}/{arch_str}"),
            );
            return serde_json::to_string(&ApiResponse::<()>::failure(err))
                .unwrap_or_else(|_| r#"{"ok":false}"#.to_string());
        }
    };

    match validate_manifest_json(manifest_json, &target) {
        Ok(validated) => serde_json::to_string(&ApiResponse::success(validated))
            .unwrap_or_else(|_| r#"{"ok":false}"#.to_string()),
        Err(err) => serde_json::to_string(&ApiResponse::<()>::failure(err))
            .unwrap_or_else(|_| r#"{"ok":false}"#.to_string()),
    }
}

pub fn check_relative_path_dispatch(raw_path: &str) -> String {
    match normalize_relative_path(raw_path) {
        Ok(norm) => serde_json::to_string(&ApiResponse::success(norm))
            .unwrap_or_else(|_| r#"{"ok":false}"#.to_string()),
        Err(err) => serde_json::to_string(&ApiResponse::<()>::failure(err))
            .unwrap_or_else(|_| r#"{"ok":false}"#.to_string()),
    }
}

pub fn check_base_dir_dispatch(raw_dir: &str) -> String {
    match validate_host_base_dir(raw_dir) {
        Ok(clean) => serde_json::to_string(&ApiResponse::success(clean))
            .unwrap_or_else(|_| r#"{"ok":false}"#.to_string()),
        Err(err) => serde_json::to_string(&ApiResponse::<()>::failure(err))
            .unwrap_or_else(|_| r#"{"ok":false}"#.to_string()),
    }
}

fn to_c_string(s: String) -> *mut c_char {
    CString::new(s)
        .unwrap_or_else(|_| CString::new(r#"{"ok":false}"#).expect("static literal"))
        .into_raw()
}

unsafe fn from_c_str(ptr: *const c_char) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    CStr::from_ptr(ptr).to_str().ok().map(|s| s.to_string())
}

#[no_mangle]
pub extern "C" fn tavern_core_version() -> *mut c_char {
    to_c_string(core_version_json())
}

/// Validates a manifest JSON string for the given platform ("windows"|"android") and arch ("x64"|"arm64").
/// Caller must free the returned string with `tavern_free_string`.
///
/// # Safety
/// Every non-null input pointer must point to a valid NUL-terminated UTF-8 C string.
#[no_mangle]
pub unsafe extern "C" fn tavern_validate_manifest_json(
    manifest_json: *const c_char,
    platform: *const c_char,
    arch: *const c_char,
) -> *mut c_char {
    let m = from_c_str(manifest_json).unwrap_or_default();
    let p = from_c_str(platform).unwrap_or_default();
    let a = from_c_str(arch).unwrap_or_default();
    to_c_string(validate_manifest_dispatch(&m, &p, &a))
}

/// Validates and normalizes a relative path. Caller must free the returned string with `tavern_free_string`.
///
/// # Safety
/// `raw_path`, if non-null, must point to a valid NUL-terminated UTF-8 C string.
#[no_mangle]
pub unsafe extern "C" fn tavern_check_relative_path(raw_path: *const c_char) -> *mut c_char {
    let p = from_c_str(raw_path).unwrap_or_default();
    to_c_string(check_relative_path_dispatch(&p))
}

/// Validates a host base directory path. Caller must free the returned string with `tavern_free_string`.
///
/// # Safety
/// `raw_dir`, if non-null, must point to a valid NUL-terminated UTF-8 C string.
#[no_mangle]
pub unsafe extern "C" fn tavern_check_base_dir(raw_dir: *const c_char) -> *mut c_char {
    let d = from_c_str(raw_dir).unwrap_or_default();
    to_c_string(check_base_dir_dispatch(&d))
}

/// Frees a C string previously returned by this library.
///
/// # Safety
/// `ptr` must either be null or a pointer returned by a `tavern_*` function in this library and not previously freed.
#[no_mangle]
pub unsafe extern "C" fn tavern_free_string(ptr: *mut c_char) {
    if !ptr.is_null() {
        drop(CString::from_raw(ptr));
    }
}

// Keep unused imports silent on non-android targets
#[allow(dead_code)]
fn _platform_enum_check() -> (TargetPlatform, TargetArch) {
    (TargetPlatform::Windows, TargetArch::X64)
}

#[cfg(target_os = "android")]
mod android_jni {
    use jni::objects::{JClass, JString};
    use jni::sys::jstring;
    #[no_mangle]
    pub extern "system" fn Java_org_tavernlauncher_core_NativeCore_installStatus<'local>(
        mut env: JNIEnv<'local>,
        _class: JClass<'local>,
        cache: JString<'local>,
    ) -> jstring {
        let dir = get_str(&mut env, &cache);
        let result = crate::install::status(
            std::path::Path::new(&dir),
            &crate::manifest::TargetSpec::android_arm64(),
        );
        installation_result(&env, result)
    }

    fn installation_result(
        env: &JNIEnv<'_>,
        result: Result<serde_json::Value, crate::error::CoreError>,
    ) -> jstring {
        let response = match result {
            Ok(data) => crate::error::ApiResponse::success(data),
            Err(err) => crate::error::ApiResponse::failure(err),
        };
        ret_str(env, &serde_json::to_string(&response).unwrap())
    }

    #[no_mangle]
    pub extern "system" fn Java_org_tavernlauncher_core_NativeCore_installing<'local>(
        mut env: JNIEnv<'local>,
        _class: JClass<'local>,
        id: JString<'local>,
    ) -> jni::sys::jboolean {
        crate::install::busy(&get_str(&mut env, &id)) as jni::sys::jboolean
    }

    #[no_mangle]
    pub extern "system" fn Java_org_tavernlauncher_core_NativeCore_installStock<'local>(
        mut env: JNIEnv<'local>,
        _class: JClass<'local>,
        id: JString<'local>,
        root: JString<'local>,
        cache: JString<'local>,
        options: JString<'local>,
        fd: jni::sys::jint,
    ) -> jstring {
        use std::os::fd::FromRawFd;
        // SAFETY: Java relinquishes ownership via ParcelFileDescriptor.detachFd
        // exactly once. File closes it on validation failure or worker exit.
        let offline = if fd >= 0 {
            Some(unsafe { std::fs::File::from_raw_fd(fd) })
        } else {
            None
        };
        let result =
            serde_json::from_str::<crate::install::InstallOptions>(&get_str(&mut env, &options))
                .map_err(|_| {
                    crate::error::CoreError::new(
                        crate::error::ErrorCode::InvalidJson,
                        "安装参数错误",
                    )
                })
                .and_then(|opts| {
                    crate::install::Install {
                        env_id: get_str(&mut env, &id),
                        root: get_str(&mut env, &root).into(),
                        cache: get_str(&mut env, &cache).into(),
                        target: crate::manifest::TargetSpec::android_arm64(),
                        urls: opts.urls,
                        source: opts.source,
                        mirror: opts.mirror,
                        offline,
                    }
                    .start(|| {})
                });
        installation_result(&env, result)
    }

    use jni::JNIEnv;

    use super::{
        check_base_dir_dispatch, check_relative_path_dispatch, core_version_json,
        validate_manifest_dispatch,
    };

    fn get_str(env: &mut JNIEnv, input: &JString) -> String {
        env.get_string(input).map(|s| s.into()).unwrap_or_default()
    }

    fn ret_str(env: &JNIEnv, value: &str) -> jstring {
        env.new_string(value)
            .map(|s| s.into_raw())
            .unwrap_or(std::ptr::null_mut())
    }

    #[no_mangle]
    pub extern "system" fn Java_org_tavernlauncher_core_NativeCore_coreVersion<'local>(
        env: JNIEnv<'local>,
        _class: JClass<'local>,
    ) -> jstring {
        ret_str(&env, &core_version_json())
    }

    #[no_mangle]
    pub extern "system" fn Java_org_tavernlauncher_core_NativeCore_validateManifestJson<'local>(
        mut env: JNIEnv<'local>,
        _class: JClass<'local>,
        manifest_json: JString<'local>,
        platform: JString<'local>,
        arch: JString<'local>,
    ) -> jstring {
        let m = get_str(&mut env, &manifest_json);
        let p = get_str(&mut env, &platform);
        let a = get_str(&mut env, &arch);
        let out = validate_manifest_dispatch(&m, &p, &a);
        ret_str(&env, &out)
    }

    #[no_mangle]
    pub extern "system" fn Java_org_tavernlauncher_core_NativeCore_checkRelativePath<'local>(
        mut env: JNIEnv<'local>,
        _class: JClass<'local>,
        raw_path: JString<'local>,
    ) -> jstring {
        let p = get_str(&mut env, &raw_path);
        let out = check_relative_path_dispatch(&p);
        ret_str(&env, &out)
    }

    #[no_mangle]
    pub extern "system" fn Java_org_tavernlauncher_core_NativeCore_checkBaseDir<'local>(
        mut env: JNIEnv<'local>,
        _class: JClass<'local>,
        raw_dir: JString<'local>,
    ) -> jstring {
        let d = get_str(&mut env, &raw_dir);
        let out = check_base_dir_dispatch(&d);
        ret_str(&env, &out)
    }

    #[no_mangle]
    pub extern "system" fn Java_org_tavernlauncher_core_NativeCore_spawnProtectedNode<'local>(
        mut env: JNIEnv<'local>,
        _class: JClass<'local>,
        request_json: JString<'local>,
    ) -> jstring {
        #[derive(serde::Deserialize)]
        struct SpawnReq {
            node_exe: String,
            working_dir: String,
            args: Vec<String>,
            env_pairs: Vec<(String, String)>,
            log_file_path: String,
        }
        let raw = get_str(&mut env, &request_json);
        let out = match serde_json::from_str::<SpawnReq>(&raw) {
            Ok(req) => match crate::android_proc::spawn_protected_node(
                &req.node_exe,
                &req.working_dir,
                &req.args,
                &req.env_pairs,
                &req.log_file_path,
            ) {
                Ok(res) => serde_json::to_string(&crate::error::ApiResponse::success(res))
                    .unwrap_or_else(|_| r#"{"ok":false}"#.to_string()),
                Err(e) => serde_json::to_string(&crate::error::ApiResponse::<()>::failure(e))
                    .unwrap_or_else(|_| r#"{"ok":false}"#.to_string()),
            },
            Err(e) => {
                let err = crate::error::CoreError::new(
                    crate::error::ErrorCode::InvalidJson,
                    format!("启动参数 JSON 无效: {e}"),
                );
                serde_json::to_string(&crate::error::ApiResponse::<()>::failure(err))
                    .unwrap_or_else(|_| r#"{"ok":false}"#.to_string())
            }
        };
        ret_str(&env, &out)
    }

    #[no_mangle]
    pub extern "system" fn Java_org_tavernlauncher_core_NativeCore_isProcessOwned<'local>(
        mut env: JNIEnv<'local>,
        _class: JClass<'local>,
        pid: jni::sys::jint,
        expected_working_dir: JString<'local>,
    ) -> jni::sys::jboolean {
        if pid <= 0 {
            return 0;
        }
        let wd = get_str(&mut env, &expected_working_dir);
        if crate::android_proc::is_process_owned(pid as u32, &wd) {
            1
        } else {
            0
        }
    }

    #[no_mangle]
    pub extern "system" fn Java_org_tavernlauncher_core_NativeCore_signalOwnedProcess<'local>(
        mut env: JNIEnv<'local>,
        _class: JClass<'local>,
        pid: jni::sys::jint,
        expected_working_dir: JString<'local>,
        force_kill: jni::sys::jboolean,
    ) -> jstring {
        let wd = get_str(&mut env, &expected_working_dir);
        let out = if pid <= 0 {
            serde_json::to_string(&crate::error::ApiResponse::success(false))
                .unwrap_or_else(|_| r#"{"ok":false}"#.to_string())
        } else {
            match crate::android_proc::signal_owned_process(pid as u32, &wd, force_kill != 0) {
                Ok(signaled) => {
                    serde_json::to_string(&crate::error::ApiResponse::success(signaled))
                        .unwrap_or_else(|_| r#"{"ok":false}"#.to_string())
                }
                Err(e) => serde_json::to_string(&crate::error::ApiResponse::<()>::failure(e))
                    .unwrap_or_else(|_| r#"{"ok":false}"#.to_string()),
            }
        };
        ret_str(&env, &out)
    }
}
