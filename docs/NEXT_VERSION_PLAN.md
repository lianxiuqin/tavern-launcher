# Tavern Launcher 下一版本升级计划（v0.1.0-dev.7 规划）

记录日期：2026-12-17  
基线版本：`v0.1.0-dev.6`（`lianxiuqin/tavern-launcher`）

---

## 1. 更换国内加速中转站（优化手机/桌面在线拉取源码速度）

### 背景与现状问题
- 在 `core/src/install/source.rs` 中，Windows 端通过本地 `git.exe` 走 Git 协议访问 `gitclone.com`，而 Android 端无 `git` 命令行，直接 HTTP 请求 `https://gitclone.com/github.com/SillyTavern/SillyTavern/archive/refs/tags/1.19.1.zip`。
- 2026-12-17 在 Android 15 真机（`ALI-AN00`，Wi-Fi 直连无 VPN）实测：
  - `gitclone.com` ZIP 地址直接返回 **`HTTP 500`（0 字节）**；
  - 触发回退至 GitHub 直连后仅 **14–21 KB/s**，难以完成 38.4 MB 源码包下载；
  - `registry.npmmirror.com` 依赖镜像表现正常（TTFB 约 `0.35s`）。

### 升级内容
1. **替换为多中转站自动顺延回退链路**（仍严格保留现有固定 `SOURCE_HASH` SHA-256 校验与签名清单摘要校验，中转站不进入信任根）：
   - 主/备优先（本次实测 3–9 秒下完且 `SHA256_OK`）：
     1. `https://edgeone.gh-proxy.org/https://github.com/SillyTavern/SillyTavern/archive/refs/tags/1.19.1.zip`（实测 `12.07 MB/s`，`3.04s`）
     2. `https://cdn.gh-proxy.org/https://github.com/SillyTavern/SillyTavern/archive/refs/tags/1.19.1.zip`（实测 `11.83 MB/s`，`3.10s`）
     3. `https://gh-proxy.org/https://github.com/SillyTavern/SillyTavern/archive/refs/tags/1.19.1.zip`（实测 `2.21–4.17 MB/s`，两轮稳定通过）
   - 跨服务商备用兜底（避免单一服务商波动）：
     4. `https://tvv.tw/https://github.com/SillyTavern/SillyTavern/archive/refs/tags/1.19.1.zip`（实测 `637 KB/s`）
     5. `https://gh.nxnow.top/https://github.com/SillyTavern/SillyTavern/archive/refs/tags/1.19.1.zip`（实测 `367 KB/s`）
   - 最终官方兜底：
     6. `https://codeload.github.com/SillyTavern/SillyTavern/zip/refs/tags/1.19.1`
   - *注：`hk.gh-proxy.com` 复测时出现 302 跳转至 `hk.gh-proxy.org` 并触发 TLS 证书域名不匹配，暂不列入默认列表。*
2. **文案与进度显示更新**：
   - 将 UI 及进度反馈中的「GitClone 镜像」更新为「国内加速镜像」，并展示当前正在尝试的中转节点名称。
3. **涉及位置**：
   - `launcher/core/src/install/source.rs`
   - `launcher/ui/index.html`、`launcher/ui/app.js`、`launcher/ui/i18n/zh-CN.json`

---

## 2. 正式添加扫码配对功能，并提供 Ed25519 / RSA 机器码校验

### 已有基础
- `launcher/core/src/pairing.rs` 与 `launcher/win-daemon/src/main.rs` 已实现局域网网关底层、一次性邀请凭证（带过期与防重用）、挑战-应答防重放认证及 **Ed25519** 设备公私钥签名校验。
- 当前桌面端与手机端图形界面尚未开放正式的「扫码配对」交互入口与完整设备校验流程。

### 升级内容
1. **桌面端（Windows）配对二维码展示**：
   - 在「设备与配对」页面提供开启/关闭局域网共享开关与「生成配对二维码」按钮；
   - 二维码内容包含：配对地址（局域网 IP/端口或远程穿透地址）、一次性短时效邀请令牌、主机公钥指纹（防中间人）；
   - 支持倒计时自动失效与手动刷新/作废，支持随时撤销单个设备权限或解绑。
2. **手机端（Android）扫码配对与绑定**：
   - 接入相机扫码（及相册选图识别二维码 / 手动粘贴配对码备用）；
   - 扫码后本地校验主机指纹并完成双向握手，持久化已信任桌面主机列表。
3. **Ed25519 / RSA 机器码签名校验机制**：
   - 定义双端统一的**机器码（设备硬件/实例稳定标识摘要，不泄露原始敏感隐私）**绑定到设备身份凭证中；
   - 默认提供 **Ed25519** 签名校验（复用现有 `ed25519-dalek` 栈，体积小、性能高），并评估/提供 **RSA** 校验模式选项（明确密钥长度如 RSA-2048/PSS-SHA256 与算法协商字段），在配对握手与后续每次会话挑战中验证「公钥身份 + 机器码签名」，防止凭证拷贝到未授权设备复用；
   - 备份/导出时严格排除本机私钥与机器码绑定凭据。
4. **验证目标**：
   - Windows 桌面 + Android 真机端到端扫码配对、权限分级（普通使用 / 远程管理）、撤权即时失效、异机复制凭据校验拦截。

---

## 3. 尝试添加内网穿透功能（基于 SakuraFrp），支持手机远程连接电脑

### 暂定技术路线
- 服务商：**SakuraFrp**（官网：https://www.natfrp.com/）
- 接口参考：**SakuraFrp API 文档**（https://api.natfrp.com/docs/）

### 调研与实现要点
1. **API 集成与账号/隧道管理**：
   - 在桌面端设置/远程访问页允许用户输入自己的 SakuraFrp **访问密钥（Access Token）**（仅本地加密/安全保存，不随诊断包或备份导出）；
   - 通过 `api.natfrp.com` 开放 API 实现：校验 Token 与用户信息、拉取可用节点与现有隧道列表、支持一键创建或绑定专用穿透隧道、读取隧道公网访问地址与状态。
2. **内置/托管 `frpc` 客户端生命周期**：
   - 研究 SakuraFrp 定制版 `frpc` 的分发许可、版本校验及 Windows x64 启动方式（支持 `frpc -f <Token>:<隧道ID>` 或 `NATFRP_TOKEN` / `NATFRP_TARGET` 环境变量，避免把明文 Token 长期留在命令行或日志中）；
   - 由 `tavern-daemon` 统一管理 `frpc` 子进程：用户手动开关启动/停止、异常退出监测与故障上报、软件退出时同步优雅清理 `frpc`，严禁在用户未开启时静默连网或驻留后台。
3. **远程访问安全边界（强依赖第 2 项）**：
   - **禁止将未经鉴权的 SillyTavern 原生端口直接通过内网穿透暴露到公网**；
   - 穿透目标端口必须指向 `tavern-daemon` 的**已鉴权远程网关**，仅放行已完成扫码配对且通过 Ed25519 / RSA 机器码校验的手机客户端；
   - 结合 HTTPS/TLS（或应用层端到端加密通道）防止公网中转链路明文嗅探与未授权扫描。
4. **手机端远程连接体验**：
   - 扫码配对时可同时记录局域网地址与 SakuraFrp 公网地址（或配对后支持手动/自动切换「局域网优先 / 远程穿透模式」）；
   - 手机内置 WebView 远程访问桌面端酒馆，不占用手机本地酒馆单实例名额。

---

## 建议推进顺序
1. **阶段 A（快速落地）**：完成第 1 项「多加速中转站回退」并真机复测在线安装耗时。
2. **阶段 B（核心能力）**：打通第 2 项「扫码配对 UI + Ed25519/RSA 机器码校验」，先在局域网完成双端实机闭环。
3. **阶段 C（远程扩展）**：在阶段 B 的鉴权网关之上接入第 3 项「SakuraFrp API + `frpc` 隧道托管」，完成跨网（手机 4G/5G → 家里电脑）实测。
