# 🍺 Tavern Launcher

> **零命令行、开箱即用的跨平台 SillyTavern 启动器** — 支持 **Windows 11 (x64)** 与 **Android 10+ (ARM64)**，内置固定版 Node.js 24.24.0，支持国内镜像自动容灾、多环境隔离，以及**手机原生扫码加密直连电脑酒馆**。

[![Release](https://img.shields.io/github/v/release/lianxiuqin/tavern-launcher?label=Release&color=f3a229)](https://github.com/lianxiuqin/tavern-launcher/releases/latest)
[![Platform](https://img.shields.io/badge/Platform-Windows%2011%20x64%20%7C%20Android%2010%2B%20ARM64-3c281c)](#快速开始)
[![SillyTavern](https://img.shields.io/badge/SillyTavern-1.19.1%20(Stock)-2f855a)](#支持版本与合规声明)
[![License](https://img.shields.io/badge/License-MIT-blue)](./LICENSE)

---

## ✨ 为什么选择 Tavern Launcher？

部署 SillyTavern 不应该需要折腾 Termux、Git、Node.js 版本冲突或手动配置代理。**Tavern Launcher** 基于共享 Rust 核心（`tavern-core`）打造，将安装、运行、多环境隔离、加密备份与跨端直连全部收敛进一个清爽、轻量的图形界面里：

- **🚀 零命令行，真正开箱即用**
  - 内置固定版 **Node.js 24.24.0**，不依赖、不污染系统环境，彻底告别 Termux、Git、npm 报错。
  - 一键在线安装原版 **SillyTavern 1.19.1**（也支持离线 ZIP 整包导入与自定义直链）。
- **🌐 国内加速镜像一主两备 + 低速自动换挡**
  - 支持 **GitHub 官方优先** / **国内加速镜像优先**（EdgeOne / CDN / GH-Proxy 一主两备）双模式。
  - 下载期实时滑动窗口测速：速率低于阈值自动切换更快的镜像并衔接 `HTTP Range` 断点续传；所有文件严格校验固定 SHA-256 / SHA-512 哈希与内置签名清单，镜像不进入信任根。
- **📱 手机扫码加密直连电脑酒馆（热点 / 局域网）**
  - 电脑端生成短时一次性二维码，支持自动枚举本机 Wi-Fi / 以太网 / **Windows 移动热点（`192.168.137.x`）** 等多网卡 IPv4 地址。
  - 手机端内置原生 `Camera2` + Rust `rqrr` 扫码（支持相册选图与手动粘贴配对码），**扫码后电脑端自动关闭二维码并弹出授权确认**，两步确认清晰可控。
  - **端到端应用层加密通道**：`X25519` 1-RTT 密钥协商 + `Ed25519` 主机公钥固定 + Android 机器码指纹绑定 + `ChaCha20-Poly1305` 流加密，防中间人、防异机拷贝凭据。
  - **软件内内置回环路由代理**：手机点击连接电脑酒馆后直接在应用内打开（或按偏好使用系统浏览器），完整支持大文件上传、SSE 流式回复与 WebSocket，**与手机本地酒馆同时运行、互不冲突**。
  - **精细权限控制**：支持 `Standard`（仅访问指定共享环境）与 `Admin`（可远程查看/启停/直连全部电脑酒馆），一键撤销立即踢掉活跃会话并秒断流式连接。
- **🗂️ 多环境完全隔离**
  - 每间酒馆拥有独立的数据目录、配置、端口与本地域名（`*.localhost`）。
  - Windows 支持多间酒馆同时运行，关窗自动最小化到系统托盘（像素啤酒图标）；Android 拥有独立后台前台服务，划掉最近任务优雅停服不残留进程。
- **🔐 加密跨端备份与隐私保护**
  - 支持 Windows ↔ Android 跨平台备份与恢复，采用 `ChaCha20-Poly1305` 口令加密，默认排除模型密钥、永久排除设备配对私钥。
  - 浅色 / 深色 / 跟随系统主题自适应，纯本地运行，绝不自动上传诊断或用户数据。

---

## 📦 快速开始

前往 [**GitHub Releases**](https://github.com/lianxiuqin/tavern-launcher/releases/latest) 下载对应平台的安装包，并用随附的 `SHA256SUMS.txt` 校验文件完整性：

### Windows 11 (x64)
1. 下载并运行 Windows 安装程序（如 `TavernLauncher-v1.0.0-windows-x64-setup.exe`），可自定义安装目录（支持中文与空格路径）。
2. 打开 **Tavern Launcher**，点击 **「新建环境」** → 选择 **「在线安装」** → 点击 **「创建并安装」**。
3. 安装完成后点击 **「启动酒馆」**，即可一键在浏览器中打开原版 SillyTavern。

### Android 10+ (ARM64)
1. 下载并安装 ARM64 APK（如 `TavernLauncher-v1.0.0-android-arm64.apk`，兼容 16 KB 页对齐设备）。
2. **本地运行**：点击 **「新建环境」** 在线安装并启动本机酒馆（推荐 Wi-Fi 并预留 ≥ 1 GB 空间）。
3. **扫码连电脑**：切换到 **「设备与电脑」** → 点击 **「扫码连接电脑」** → 扫描电脑端「设备与局域网」生成的配对二维码 → 在电脑弹出的授权窗口点击 **「同意配对」** 即可随时直连。

> 更多使用细节、局域网防火墙放行与备份恢复说明，请参阅 [简体中文用户指南](./docs/USER_GUIDE_ZH_CN.md)。

---

## 🏗️ 架构与仓库结构

Tavern Launcher 采用「单 Rust 核心 + 双端原生薄壳 + 双端共享前端」架构：

```text
launcher/
├── core/          # 共享 Rust 核心 (tavern-core: Windows DLL & Android JNI .so)
│                  #   安装器/镜像容灾、Ed25519 签名与配对、X25519+ChaCha20 加密隧道、
│                  #   rqrr 二维码解码、本地回环路由代理、AEAD 加密备份、状态机与路径守卫
├── win-daemon/    # Windows 独立管理后台 (tavern-daemon.exe)
│                  #   单实例互斥、多环境 *.localhost 管理、故障看门狗、局域网加密网关
├── win-desktop/   # Windows 桌面壳与系统托盘 (tavern-launcher.exe)
│                  #   内嵌前端静态资源、同源安全代理、Win32 原生系统托盘
├── android/       # Android ARM64 原生壳 (零 Gradle 轻量编译链路)
│                  #   NativeCore JNI、LocalTavernService 前台服务、Camera2 原生扫码、隔离 WebView
├── ui/            # 双端共享响应式前端 (zh-CN、离线像素美术、浅/深/系统主题)
├── windows/       # 跨平台 CLI 工具 (tavern-cli: 密钥生成、清单签名、校验)
├── packaging/     # 双端构建、ST 整包打包、Inno Setup 6 安装包与发布脚本
├── tests/         # 自动化测试与双端验证套件
└── docs/          # 架构设计、QR 配对与镜像规范、用户指南
```

---

## 🛠️ 从源码构建

环境要求：Rust（含 `x86_64-pc-windows-msvc` 与 `aarch64-linux-android` target）、Android NDK r27c、JDK 8+、Android Build Tools、Inno Setup 6、Node.js `24.24.0` 运行时素材。

```powershell
# 1. 双端核心编译 + 静态检查 + 单元测试
powershell -ExecutionPolicy Bypass -File .\packaging\build.ps1 -OutDir "$env:LOCALAPPDATA\TavernLauncher\evidence\manual-build"

# 2. 打包 Windows 安装程序与 Android ARM64 APK
powershell -ExecutionPolicy Bypass -File .\packaging\build_s14_packages.ps1 `
  -BuildDir "$env:LOCALAPPDATA\TavernLauncher\evidence\manual-build" `
  -OutDir ".\dist\1.0.0" `
  -AppVersion "1.0.0" `
  -VersionCode 10

# 3. 运行单元测试
cargo test --workspace
```

---

## 📜 支持版本与合规声明

- **受管应用**：仅管理原版 [SillyTavern 1.19.1](https://github.com/SillyTavern/SillyTavern/releases/tag/1.19.1)（上游固定提交 `82b64a45c34facbc98ff4b9f33c067d3ccab6a17`，遵循 `AGPL-3.0`）。
- **固定运行时**：内置 Node.js `24.24.0`，升级启动器不会静默更换运行时版本。
- **独立声明**：本工具为社区开发的第三方非官方启动器，不包含任何 AI 模型、预设或 API 密钥。
- **开源协议**：Tavern Launcher 自有源代码采用 [**MIT License**](./LICENSE)。
