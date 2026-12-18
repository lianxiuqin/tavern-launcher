# Tavern Launcher 更新设计方案：国内镜像容灾与手机扫码直连电脑

- **归档日期**：2026-12-18
- **基线版本**：`v0.1.0-dev.6`（目标：`v0.1.0-dev.7`）
- **状态**：已与用户对齐确认，待进入实现阶段

---

## 一、核心更新目标

1. **修复 `gitclone.com` 中转站不可用问题**：彻底移除失效的 `gitclone.com` 及 Windows `git.exe` 克隆逻辑，改为「GitHub 官方优先 + 一主两备国内加速镜像」自动容灾链路，并引入下载期低速自动换挡机制。
2. **引入手机扫码连接电脑功能**：支持热点 / 局域网环境下手机原生扫码配对（两步确认）、Ed25519 + 机器码指纹鉴权、低延迟应用层加密通道，以及手机端内置本地回环路由代理在软件内直接访问电脑上的 SillyTavern 实例。

---

## 二、功能一：国内加速中转站（一主两备 + 低速自动换挡）

### 1. 移除范围
- 彻底移除 `launcher/core/src/install/source.rs` 中的 `GITCLONE` 常量及 `#[cfg(windows)] fn gitclone(...)`（不再调用本机 `git.exe`）。
- 移除 UI 与进度文案中所有 `GitClone` 字样。

### 2. 下载节点清单（不进入信任根，严格校验固定 `SOURCE_HASH` SHA-256 与签名清单摘要）

| 角色 | 节点名称 | URL |
|---|---|---|
| 官方源 | `GitHub` | `https://codeload.github.com/SillyTavern/SillyTavern/zip/refs/tags/1.19.1` |
| 主加速节点 | `EdgeOne 镜像` | `https://edgeone.gh-proxy.org/https://github.com/SillyTavern/SillyTavern/archive/refs/tags/1.19.1.zip` |
| 备加速节点 1 | `CDN 镜像` | `https://cdn.gh-proxy.org/https://github.com/SillyTavern/SillyTavern/archive/refs/tags/1.19.1.zip` |
| 备加速节点 2 | `GH-Proxy 镜像` | `https://gh-proxy.org/https://github.com/SillyTavern/SillyTavern/archive/refs/tags/1.19.1.zip` |

### 3. 下载顺序与 UI 选项
- **默认模式（GitHub 官方优先）**：`GitHub` → `EdgeOne 镜像` → `CDN 镜像` → `GH-Proxy 镜像`。
- **可选模式（国内加速镜像优先）**：`EdgeOne 镜像` → `CDN 镜像` → `GH-Proxy 镜像` → `GitHub`。
- 在 `launcher/ui/index.html` 保留下载源选择下拉框，默认选中「GitHub 官方优先」，提示「连接失败或速率异常低时自动顺延切换」。

### 4. 下载期实时测速与低速自动换挡策略
为避免国内直连 GitHub 出现「不断流但仅 14–21 KB/s」导致卡死不回退的问题，在 `install.rs` / `source.rs` 下载器中实现自动换挡：

1. **快速失败超时**（当仍有后续候选节点时）：
   - DNS 解析 / TCP 连接超时：`8s`；
   - 首包响应超时（TTFB）：`12s`；
   - 单次读超时：`15s`。
2. **下载期滑动窗口低速检测**：
   - **预热期**：开始传输后的前 `5s` 跳过判慢（允许 TCP 慢启动爬坡）；
   - **低速判定窗口**：预热结束后，按 `5s` 滑动窗口统计速率；若窗口平均速率 `< 150 KB/s`（`153,600 B/s`）且仍有未尝试的后续节点，立即主动中断当前连接并顺延切换至下一节点；
   - **断点续传衔接**：切换节点时保留 `.part` 临时文件，下一节点优先尝试 `HTTP Range` 续传；若目标节点返回 `200` 或拒绝 `Range`，自动从 `0` 重下并最终校验完整 `SOURCE_HASH` SHA-256；
   - **弱网兜底**：若第一轮所有节点均因低速触发换挡（而非 HTTP/网络硬错误），记录各节点实测最高窗口速率，在兜底轮次选择实测最快的节点取消低速熔断上限完成下载，避免极弱网环境下反复切换死循环。
3. **进度反馈**：UI 实时展示当前节点名称、速率、预计剩余时间，以及换挡原因（如 `速率偏低，自动切换至 EdgeOne 镜像`）。

---

## 三、功能二：手机扫码连接电脑与内置路由透传

### 1. 网络范围与 IPv4 自动探测切换
- **连接范围**：聚焦**热点连接 / 同局域网 IPv4 直连**（手机开热点、电脑开 Windows 移动热点、同 Wi-Fi 局域网均兼容；本次不做公网内网穿透）。
- **电脑端 IPv4 枚举**：
  - 开启局域网配对/网关监听时，绑定 `0.0.0.0:<port>`，自动探测本机全部非回环可用 IPv4 地址；
  - **显式保留 Windows 移动热点网卡（如 `192.168.137.x`）**、Wi-Fi、以太网及 USB 共享网卡，排除链路本地无效地址（`169.254.x.x`），将常规局域网/热点地址排前；
  - 二维码载荷中编码**全部候选 IPv4 列表**，同时电脑端二维码弹窗提供网卡下拉切换及 Windows「公用网络」防火墙放行提示。
- **手机端连通探测与切换**：
  - 扫码后并发探测二维码中的候选 IPv4（通过加密握手验证主机公钥指纹）；
  - 若**仅 1 个地址可联通**：直接连接，无需用户手动选择；
  - 若**多个地址可联通**：优先连接延迟最低地址，并在界面中列出可联通 IPv4 列表供用户随时切换与持久化保存。

### 2. 身份认证、机器码指纹与低延迟加密通道
- **双端非对称身份（Ed25519）**：
  - 电脑端沿用 `HostIdentity` 持久化 Ed25519 密钥对与主机公钥指纹（Pinning 防中间人）；
  - 手机端首次使用生成持久化 Ed25519 设备密钥对，私钥严格保存在应用私有目录，禁止随备份或诊断导出。
- **Android 机器码指纹（OTA 升级稳定）**：
  - 计算 `machine_fingerprint = SHA-256(ANDROID_ID || MANUFACTURER || MODEL || DEVICE || HARDWARE || app_local_salt)`；
  - **刻意排除 `Build.FINGERPRINT`**，避免手机系统 OTA 更新后配对失效；
  - 配对申请（`PairingClaim`）与每次会话挑战应答（`ChallengeResponse`）均将 `machine_fingerprint` 纳入 Ed25519 签名载荷；电脑端绑定记录 `(device_public_key, machine_fingerprint)`，异机拷贝凭据时校验失败直接拦截。
- **低延迟应用层加密通道（`X25519 + Ed25519 + ChaCha20-Poly1305`）**：
  - 在手机本地路由/API 客户端与电脑 `tavern-daemon` 网关之间建立轻量级应用层加密隧道（复用仓库既有 `ed25519-dalek` 与 `chacha20poly1305`）：
    1. **1 RTT 握手**：客户端发送临时 X25519 公钥与随机 Nonce；服务端回复临时 X25519 公钥并使用电脑长期 Ed25519 私钥对握手转录签名；客户端用扫码固定的 `host_public_key` 验签，通过 HKDF-SHA256 派生双向 `ChaCha20-Poly1305` 流加密密钥；
    2. 握手完成后，**首次配对申请、挑战鉴权、环境查询/启停、全部酒馆流量透传**均在加密帧通道内传输；
    3. 优点：不依赖 IP 签发 X.509 证书（热点换 IP 不受影响）、几乎无额外连接延迟、全双工透明支持二进制上传、SSE 流式输出与 WebSocket。

### 3. 二维码生成与手机原生扫码
- **电脑端（纯前端极简实现）**：
  - 在 `launcher/ui/` 中通过纯 JS + SVG 生成配对二维码（零外部 CDN/三方库）；
  - 展示有效期倒计时（默认 180 秒一次性失效）、主机公钥指纹、候选 IPv4 列表、手动刷新/作废按钮及可复制的文本配对码。
- **手机端（原生 Camera2 + Rust JNI 解码，零 Java 三方依赖）**：
  - 在 `launcher/android/` 新增原生 `Camera2` 实时取景扫码界面（运行时申请 `CAMERA` 权限，`AndroidManifest.xml` 中 `android.hardware.camera` 标记为 `required="false"`）；
  - 将 `ImageReader`（`YUV_420_888`）的 Y 亮度灰度平面通过 JNI 直接传给 Rust `tavern-core`（引入纯 Rust `rqrr` 解码）实时识别二维码，完整保留 `packaging/build.ps1` 的无 Gradle 极简构建链路；
  - 同时提供「相册选图扫码」与「手动粘贴配对码」兜底入口。

### 4. 两步确认配对流程与手机「设备页」状态管理
1. **第一步（手机扫码提交申请）**：
   - 手机扫码 → 探测可达 IPv4 并建立加密握手 → 提交带 Ed25519 签名与 `machine_fingerprint` 的配对申请至电脑端待确认队列；
   - 手机「设备页」立即新增该电脑条目，显示状态为 **`待确认`**。
2. **第二步（电脑端人工确认授权）**：
   - 电脑「设备与局域网」页展示待确认申请（设备名称、公钥指纹、机器码摘要）；
   - 电脑用户选择角色（默认 **`Standard`**，可手动勾选 **`Admin`**）及（若为 `Standard`）勾选允许访问的共享环境，点击「同意」或「拒绝」。
3. **手机「设备页」清晰状态区分**：
   - **`已配对（在线）`**：电脑可达、公钥指纹校验通过且授权有效；点击进入该电脑的酒馆环境页；
   - **`已配对（离线）`**：曾完成配对但当前不可达；支持手动刷新重连、切换候选 IPv4 或移除记录；
   - **`待确认`**：已发起配对等待电脑端确认；支持状态刷新、取消/移除记录；
   - **`已撤销 / 未配对`**：电脑端拒绝、撤销授权或已解绑；支持点击「重新配对」（进入扫码）或「移除记录」。
4. 电脑端「设备与局域网」页支持查看所有已配对设备、调整授权环境/角色以及一键撤销/解绑（撤销后立即踢掉其所有活跃会话并中断正在进行的流式转发）。

### 5. 电脑详情页权限矩阵（仅开放酒馆环境视图）
手机端点击已配对的电脑后，进入该电脑的**专属酒馆环境页**（仅展示酒馆环境卡片与连通 IP 切换，不暴露电脑端诊断、设置、文件管理、备份等页面）。

`Standard` 与 `Admin` 的权限差异严格限定为以下 **两项**，其余危险/管理能力对所有角色一律不开放：

| 能力 | `Standard`（默认普通设备） | `Admin`（管理员） |
|---|---|---|
| 查看电脑上未开启「局域网共享」的 ST 环境 | 不允许（不可见） | **允许（可见全部 ST 环境）** |
| 连接未开启「局域网共享」的 ST 实例 | 不允许 | **允许（直接连接）** |
| 查看并连接已开启共享且已授权的运行中 ST | 允许 | 允许 |
| 远程启动 / 停止电脑上的 ST 环境 | **不允许** | **允许（自由启动 / 停止）** |
| 新建环境 / 下载安装 / 删除环境 / 改配置 / 退出后台 | **不开放** | **不开放** |

> 注：需同步更新 `launcher/core/src/pairing.rs` 中 `Authorize` 规则，使 `Admin` 执行 `EnterTavern` 时不再受 `env_lan_shared == false` 阻断；同时远程网关不向手机 UI 暴露任何下载/安装/删除/改配置/退出接口。

### 6. 手机端内置本地回环路由代理与透传（软件内打开、与本地酒馆并存）
- **本地回环路由代理**：
  - 在 Rust `tavern-core` 中实现仅绑定 `127.0.0.1:0`（随机回环端口）的本地路由代理，通过 JNI 由 Android `MainActivity` / 后台服务托管；
  - 为每个要打开的远程电脑酒馆环境映射独立隔离源：`http://remote-<host_short>-<env_id>.localhost:<proxy_port>/`（完全满足 `network_security_config.xml` 仅放行 `*.localhost` / `127.0.0.1` 的安全策略）。
- **完整透传能力**：
  - 点击电脑环境的「连接 / 打开酒馆」时，直接通过软件内置隔离的 `tavernWebView` 打开上述本地回环地址，**绝不跳转系统浏览器**；
  - 本地路由代理透明转发普通 HTTP、根路径静态资源、**大文件二进制上传**（如角色卡 PNG / 背景图，同步修复 `lan_gateway.rs` 当前 4MB 上限及 `from_utf8_lossy` 破坏二进制的问题）、**SSE 流式回复**及 **WebSocket 升级连接**；
  - 自动附加 `X-Tavern-Client: android-apk` 与 `X-Tavern-Session`，在会话过期时自动完成 Ed25519 + 机器码挑战重签，对前端无感；
  - 电脑端 `lan_gateway.rs` 继续在转发每个数据块前实时复核授权状态，保证电脑端撤销设备或关闭共享（对 `Standard`）时流式连接秒断。
- **与手机本地酒馆并存**：
  - 远程路由代理不占用 Android 本机 Node.js 单实例名额，手机本地正在运行的酒馆可与远程电脑酒馆**同时存在、自由切换**；
  - `tavernWebView` 顶栏区分「本机酒馆」与「远程电脑酒馆」模式：打开远程电脑酒馆时隐藏「停止本机」按钮（避免误停手机本地酒馆），显示「← 返回管理界面」与目标电脑/环境名称。

---

## 四、预计涉及改动模块

1. **共享核心 `launcher/core/`**：
   - `src/install/source.rs` & `src/install.rs`：移除 `gitclone.com` / `git.exe`，接入一主两备节点及低速自动换挡；
   - `src/pairing.rs`：扩展 `machine_fingerprint` 字段绑定、待确认队列（`PendingPairingRequest`）、调整 `Admin` 的 `EnterTavern` 权限规则；
   - 新增加密通道与本地回环路由代理模块（`X25519 + Ed25519 + ChaCha20-Poly1305` 隧道、`rqrr` 二维码解码、Android 远程客户端与本地回环代理）；
   - `src/ffi.rs`：新增 Android JNI 接口（二维码解码、设备身份/机器码生成、远程电脑配对/状态查询/启停控制、本地回环路由代理启停）。
2. **Windows 后台 `launcher/win-daemon/`**：
   - `src/lan_gateway.rs`：接入加密隧道解封、二进制流式请求体转发（放宽大小限制并保留原始字节）、WebSocket 透传；
   - `src/main.rs`：局域网 `0.0.0.0` 监听与多 IPv4 枚举（含热点网卡）、待确认配对队列接口（`/lan/v1/pairing/request`、`/lan/v1/pairing/status`、`/api/v1/pairing/pending`、`/api/v1/pairing/reject`）、Admin 远程启停与连接鉴权更新。
3. **Android 壳层 `launcher/android/`**：
   - `AndroidManifest.xml`：新增 `CAMERA` 权限与非强制相机声明；
   - 新增原生 `Camera2` 扫码 Activity/视图（含相册选图与手动输入兜底）；
   - `MainActivity.java` & `NativeCore.java`：对接 JNI 远程配对/路由代理、托管持久化已配对电脑列表、区分 `tavernWebView` 本机/远程顶栏。
4. **双端共享界面 `launcher/ui/`**：
   - `index.html`、`app.js`、`app.css`、`i18n/zh-CN.json`：
     - 安装表单下载源文案与低速换挡进度展示；
     - 电脑端「设备与局域网」页：纯 JS/SVG 二维码弹窗、候选 IPv4 切换、待确认设备审批弹窗（选 `Standard`/`Admin` 与共享环境）、已配对设备管理与撤销；
     - 手机端「设备页」：扫码入口、电脑列表及 4 种配对状态展示、重配/移除、点击进入电脑专属酒馆环境页（含 IP 切换、按角色显示启动/停止/连接按钮，通过软件内置路由打开）。
5. **构建与验证 `launcher/packaging/` & `launcher/tests/`**：
   - 保持 `build.ps1` 无 Gradle 轻量构建通过，补充单元测试与双端联调验收脚本。
