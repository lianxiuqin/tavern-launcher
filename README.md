# Tavern Launcher

Cross-platform desktop (Windows 11 x64) and mobile (Android 10+ ARM64) launcher for unmodified **SillyTavern 1.19.1**, built around a single shared compiled Rust core (`tavern-core`).

## Product Scope (v1)

- **Target Platforms**: Windows 11 x64 (`x86_64-pc-windows-msvc`) and Android 10+ ARM64 (`aarch64-linux-android`, API 29+, 16 KB ELF alignment).
- **Managed App**: Unmodified SillyTavern `1.19.1` (pinned upstream commit `82b64a45c34facbc98ff4b9f33c067d3ccab6a17`, AGPL-3.0).
- **Fixed Runtime**: Bundled Node.js `24.24.0` (candidate, locked across platforms after full device matrix verification). No silent fallback to system Node.js.
- **License**: Launcher own source code is licensed under [MIT](./LICENSE). SillyTavern bundles retain upstream `AGPL-3.0` and provenance metadata.

## Repository Layout

- `core/` — Shared Rust library (`tavern-core`: `rlib` + `cdylib` for Windows DLL and Android JNI `.so`) implementing manifest schema validation, Ed25519 signature verification, safe ZIP bundle extraction, runtime health checks, path normalization, environment state machine, crash-safe atomic persistence, and operation mutual exclusion.
- `windows/` — Windows x64 shell & CLI (`tavern-cli`, expanding into independent daemon + desktop UI/tray in S05/S07).
- `android/` — Android ARM64 native shell (`NativeCore` JNI + minimal `MainActivity`, expanding into `LocalTavernService` + WebView UI in S06/S07).
- `packaging/` — Reproducible dual-platform build script (`build.ps1`), ST 1.19.1 bundle packager (`pack_st_bundle.py`), and secret-free sample configuration (`config.sample.json`).
- `tests/` — Manifest/path fixtures and automated verification suites (`verify_s02.ps1`, `verify_s03.ps1`).
- `docs/` — Architecture, release registry template, and stage specifications (`ARCHITECTURE.md`, `RELEASE_REGISTRY.md`, `S03_S04_SPEC.md`, `S05_WINDOWS_DAEMON_DESIGN.md`, `S06_ANDROID_SERVICE_DESIGN.md`).

## Reproducible Build & Verification

```powershell
# Full build (fmt, clippy, unit/concurrency tests, Windows x64, Android ARM64 + 16KB ELF/JNI verification)
powershell -ExecutionPolicy Bypass -File .\packaging\build.ps1 -OutDir "$env:LOCALAPPDATA\TavernLauncher\evidence\manual-build"

# S02 verification: dual clean builds, Windows/Android parity, hygiene audit
powershell -ExecutionPolicy Bypass -File .\tests\verify_s02.ps1

# S03 + S04 verification: Ed25519 bundle signing/verification, negative/tamper tests,
# offline dual-instance isolation after cache deletion, and runtime health checks
powershell -ExecutionPolicy Bypass -File .\tests\verify_s03.ps1
```
