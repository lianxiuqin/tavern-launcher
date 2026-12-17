use std::env;
use std::fs;
use std::process::ExitCode;

use tavern_core::error::{ApiResponse, CoreError, ErrorCode};
use tavern_core::ffi::{
    check_base_dir_dispatch, check_relative_path_dispatch, core_version_json,
    validate_manifest_dispatch,
};

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        eprintln!("Usage:");
        eprintln!("  tavern-cli version");
        eprintln!("  tavern-cli validate-manifest <path> <platform> <arch>");
        eprintln!("  tavern-cli check-path <relative-path>");
        eprintln!("  tavern-cli check-base-dir <dir-path>");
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
                println!(
                    "{}",
                    serde_json::to_string(&ApiResponse::<()>::failure(err)).unwrap()
                );
                return ExitCode::from(2);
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
                    println!(
                        "{}",
                        serde_json::to_string(&ApiResponse::<()>::failure(err)).unwrap()
                    );
                    return ExitCode::from(1);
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
        other => {
            eprintln!("Unknown subcommand: {other}");
            ExitCode::from(2)
        }
    }
}
