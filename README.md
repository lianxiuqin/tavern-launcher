# Tavern Launcher

Cross-platform desktop (Windows 11 x64) and mobile (Android 10+ ARM64) launcher for unmodified **SillyTavern 1.19.1**, built around a single shared compiled Rust core (`tavern-core`).

## Product Scope (v1)

- **Target Platforms**: Windows 11 x64 (`x86_64-pc-windows-msvc`) and Android 10+ ARM64 (`aarch64-linux-android`, API 29+, 16 KB ELF alignment).
- **Managed App**: Unmodified SillyTavern `1.19.1` (pinned upstream commit `82b64a45c34facbc98ff4b9f33c067d3ccab6a17`, AGPL-3.0).
- **Fixed Runtime**: Bundled Node.js `24.24.0` (candidate, locked across platforms after full device matrix verification). No silent fallback to system Node.js.
- **License**: Launcher own source code is licensed under [MIT](./LICENSE). SillyTavern bundles retain upstream `AGPL-3.0` and provenance metadata.

## Repository Layout

- `core/` — Shared Rust library (`tavern-core`: `rlib` + `cdylib` for Windows DLL and Android JNI `.so`) implementing manifest validation, Ed25519 signing/verification, safe ZIP extraction, runtime health checks, path normalization, environment state machine & mutex arbiter, Linux/Android `PR_SET_PDEATHSIG` process guard, managed file guards & redacted diagnostics, AEAD encrypted cross-platform backup/restore, Ed25519 LAN pairing/authorization, and transactional ST updates.
- `win-daemon/` — Independent Windows management daemon (`tavern-daemon.exe`: Win32 named mutex single-instance, hidden-console ST launcher with graceful Ctrl+C, multi-instance `*.localhost` management, boot takeover reconciliation, unexpected-exit fault watchdog, opt-in LAN gateway & streaming reverse proxy, and live file/backup/update/diagnostics APIs).
- `win-desktop/` — Windows desktop shell (`tavern-launcher.exe`: embedded shared `zh-CN` UI proxy with cross-origin rejection, default browser launcher, and native Win32 system tray).
- `windows/` — Cross-platform CLI (`tavern-cli`) for manifest signing, bundle verification, keygen, and Android real-kernel process checks.
- `android/` — Android ARM64 app shell (`NativeCore` JNI, Activity-decoupled `LocalTavernService` foreground service with single-instance switch coordination & Recents graceful shutdown, hardened `network_security_config.xml`, and `MainActivity` with strictly isolated management & SillyTavern WebViews).
- `ui/` — Shared responsive Simplified Chinese (`zh-CN`) web UI (`index.html`, `app.css`, `app.js`, `art.js`, `i18n/zh-CN.json`) with offline pixel artwork and system, light and dark themes. Rebuild the desktop executable after editing assets. Android packages the same files under `assets/ui/`.
- `packaging/` — Dual-platform build (`build.ps1`), ST 1.19.1 bundle packager (`pack_st_bundle.py`), Inno Setup 6 installer (`installer.iss`), S14 dual-platform packager (`build_s14_packages.ps1`), and S15 local release stager (`stage_release.ps1`).
- `tests/` — Automated verification suites (`verify_s02.ps1`, `verify_s03.ps1`, `verify_s05.ps1`, `verify_s06.ps1`, `verify_s07.ps1`, `verify_s08_s09_s13.ps1`, `verify_s10_s11.ps1`, `verify_s12.ps1`, `verify_s14.ps1`).
- `docs/` — Architecture, release registry (`RELEASE_REGISTRY.md`), stage specifications, and Chinese user guide (`USER_GUIDE_ZH_CN.md`).

## Reproducible Build & Verification

```powershell
# Full dual-platform build & checks
powershell -ExecutionPolicy Bypass -File .\packaging\build.ps1 -OutDir "$env:LOCALAPPDATA\TavernLauncher\evidence\manual-build"

# Stage-by-stage verification suites
powershell -ExecutionPolicy Bypass -File .\tests\verify_s02.ps1
powershell -ExecutionPolicy Bypass -File .\tests\verify_s03.ps1
powershell -ExecutionPolicy Bypass -File .\tests\verify_s05.ps1
powershell -ExecutionPolicy Bypass -File .\tests\verify_s06.ps1
powershell -ExecutionPolicy Bypass -File .\tests\verify_s07.ps1
powershell -ExecutionPolicy Bypass -File .\tests\verify_s10_s11.ps1
powershell -ExecutionPolicy Bypass -File .\tests\verify_s12.ps1
powershell -ExecutionPolicy Bypass -File .\tests\verify_s08_s09_s13.ps1
powershell -ExecutionPolicy Bypass -File .\tests\verify_s14.ps1

# Local dev-candidate release staging layout (never for public release without S15 formal signing)
powershell -ExecutionPolicy Bypass -File .\packaging\stage_release.ps1
```
