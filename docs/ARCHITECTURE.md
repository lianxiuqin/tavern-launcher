# Tavern Launcher 产品架构与工具链说明（S02）

## 选型结论：Rust 共享核心 + 平台原生壳层

遵循已确认的第 08 项决定（优先编译型语言、同一份源码交叉编译、避免用 Python 作为启动器实现）：

| 维度 | Rust 共享核心（已采用） | C++ 共享核心（备选） |
|---|---|---|
| 交叉编译 | 单一 Cargo 工作区 + `Cargo.lock`，原生输出 Windows x64（`x86_64-pc-windows-msvc`）与 Android ARM64（`aarch64-linux-android`） | 需为 MSVC 与 Android NDK 分别维护第三方库交叉构建 |
| 安全与依赖 | 内存安全；JSON、SHA-256、Ed25519、ZIP、TLS 均由锁定版本的 crate 统一管理 | 需手管 OpenSSL/mbedTLS、JSON、ZIP、签名库及 ABI 兼容 |
| Android 16 KB 页兼容 | 通过 `-C link-arg=-Wl,-z,max-page-size=16384` + `zipalign -P 16` 直接满足 Android 15+ 16 KB 页要求 | 需在 CMake 与各三方原生库逐一传递对齐参数 |
| FFI / 壳层职责 | `tavern_core.dll` / 直接 Rust 链接供 Windows 后台与界面使用；`libtavern_core.so` 经 JNI 供 Android APK 调用 | 需手写 JNI 胶水并额外处理内存生命周期 |

Python 仅用于构建辅助脚本与自动化测试，不进入任何终端用户安装包。

## 目录结构

- `core/`：跨平台管理核心库（`tavern-core`，输出 `rlib` + `cdylib`），负责清单解析与校验、路径安全归一化、压缩包越界/冲突检查、结构化错误码与后续环境状态机/互斥/验签。
- `windows/`：Windows x64 可执行入口（S02 为 `tavern-cli`，后续扩展独立后台 `tavern-daemon` 与图形界面/托盘）。
- `android/`：Android ARM64 最小产品壳（`org.tavernlauncher.dev`，独立于验证壳 `dev.tavernlauncher.replay`；`minSdkVersion=29` 对应 Android 10，`targetSdkVersion=35`；关闭全局调试与明文）。
- `packaging/`：统一构建入口 `build.ps1` 与不含秘密的配置样例 `config.sample.json`。
- `tests/`：跨平台清单与路径样本及 S02 重复构建/双端一致判定脚本 `verify_s02.ps1`。
- `docs/`：架构说明与发行登记表模板。

## 锁定工具链与最低版本

- Rust：`rustc 1.100.1` / `cargo 1.100.1`（targets：`x86_64-pc-windows-msvc`、`aarch64-linux-android`）
- Windows 链接器：Visual Studio 18 Community MSVC `14.52.37025` + Windows SDK `10.0.26100.0`
- Android 原生链接器：Android NDK `r27c`（`aarch64-linux-android29-clang`，API 29+，16 KB 页对齐）
- Android APK 工具：Temurin OpenJDK `17.0.21.1+2`、Android Platform `android-35`、Build Tools `35.0.0`
- 内置运行时候选版本：Node.js `24.24.0`（S03 与跨设备核验后最终固定）

## 可复制构建与验收命令

```powershell
# 单次构建到干净目录（含 fmt、clippy、单元测试、Windows x64、Android ARM64 与 16KB ELF/JNI 校验）
powershell -ExecutionPolicy Bypass -File .\packaging\build.ps1 -OutDir "$env:LOCALAPPDATA\TavernLauncher\evidence\manual-build"

# 运行 S02 全套验收（两次干净目录构建、双端同判定核对、中文空格路径、缺配置与产物清洁检查）
powershell -ExecutionPolicy Bypass -File .\tests\verify_s02.ps1
```
