# Tavern Launcher S03 整包与验签规范 & S04 状态机与互斥协议

## 一、S03 运行时与应用整包规范

### 1.1 候选固定运行时（待跨设备与 Android 10 下限最终确认）
- Node.js 完整版本：`24.24.0`（Windows x64 官方二进制 SHA-256 `48d1892809ac34d21aed7b21b3fbf6d6a4273b34a6637215e02f2d8fcefcb38e`；Android ARM64 依赖清单见 `tools/launcher-replay/android/runtime-lock.json`）。
- 启动器升级不改变内置 Node.js 版本；不兼容的整包直接拒绝，禁止回退系统 Node.js 或静默升级。
- 运行时缺失或 SHA-256 异常时，`check_runtime_health` 返回 `RUNTIME_DAMAGED`，管理核心与图形修复入口仍保持可用。

### 1.2 整包清单与 Ed25519 签名覆盖范围
- 清单必填字段：`format_version (1)`、`app_id ("sillytavern")`、`variant ("stock")`、`st_version ("1.19.1")`、`build_number (>=1)`、`platform ("windows"|"android")`、`arch ("x64"|"arm64")`、`node_version ("24.24.0")`、`entry`、`download_size`、`extracted_size`、`package_bytes`、`files_digest_sha256`、`sha256`、`signature_algorithm ("ed25519")`、`key_id`。
- 签名算法：`Ed25519`，覆盖确定性 UTF-8 规范载荷 `canonical_signing_payload(normalized_entry)`（含上述全部字段，首行固定域分隔符 `tavern-launcher-manifest-v1`）。
- 统一信任管道：在线直连、镜像站、中转站、缓存命中与离线导入执行完全相同的 `install_verified_bundle`：
  1. 清单字段、平台、架构、固定 Node 版本及 Ed25519 签名核验；
  2. 目标目录非覆盖检查 + 可用磁盘空间检查（`extracted_size + 16 MiB`）；
  3. 压缩包精确长度与 SHA-256 核验；
  4. 全量 ZIP 条目预扫（拒绝 `..`、绝对路径、盘符、保留名、跨平台大小写重名、符号链接、超声明解压大小）；
  5. 仅在本次专属临时目录 `.tl-staging-<token>` 中流式解压并校验实际写入字节数与 `files_digest_sha256`；
  6. 原子提交至目标目录；任何阶段失败仅清理本次专属临时目录，绝不破坏已有可用实例。

### 1.3 上游源码与许可证边界
- 启动器自有代码：`MIT`（见 `launcher/LICENSE`）。
- 原版 SillyTavern `1.19.1`：`AGPL-3.0`，固定提交 `82b64a45c34facbc98ff4b9f33c067d3ccab6a17`，无优化补丁；打包前强制扫描并拒绝 `.node` 平台原生模块混入通用包。

---

## 二、S04 环境状态机与任务互斥协议

### 2.1 持久化结构（`schema_version = 1`）
- 环境字段：`env_id`（稳定不可变）、`display_name`、`app_id`、`st_version`、`build_number`、`program_root`、`data_root`、`fixed_port`、`local_hostname`（`st-<id>.localhost`）、`lan_shared`（默认 `false`）、`current_slot`、`previous_slot`、`state`、`task_stage`、`last_reliable_state`、`last_failure`、`runtime_evidence`（仅作运行证据，不作为重启后的唯一归属依据）。
- 授权字段：`DeviceAuthorization` 按 `(host_id, device_id, env_id)` 关联；关闭局域网共享立即生效且保留名单，解除配对立即清空并拒绝旧凭据。
- 原子落盘：`StateStore::save_atomic` 先写临时文件并 `sync_all()` 再替换；启动加载 `load_for_boot` 将所有原活跃/过渡状态置为 `Unknown`，等待逐实例归属核验，防止整机重启或崩溃后误接管。

### 2.2 状态转换与互斥规则

| 当前状态 | `Start` | `Stop` | `BeginUpdate` / `BeginRestore` | `Rename` / `ChangePort` / `EditFiles` | `ToggleLanShare` / `RevokeDevice` |
|---|---|---|---|---|---|
| `Stopped` | → `Starting`（端口冲突则报错保留原端口） | 拒绝 `CONFLICT_OPERATION` | → `Updating` / `Restoring` | 允许（更新并保持稳定 `env_id`） | 立即生效 |
| `Starting` | 复用本次启动（`Reused`，不启双进程） | → `Stopping` | 拒绝 `CONFLICT_OPERATION` | 拒绝 `ENV_NOT_STOPPED` | 立即生效 |
| `Running` | 复用原实例（`Reused`） | → `Stopping` | 拒绝 `CONFLICT_OPERATION` | 拒绝 `ENV_NOT_STOPPED` | 立即生效 |
| `Stopping` | 拒绝 `CONFLICT_OPERATION` | 复用当前停服（`Reused`） | 拒绝 `CONFLICT_OPERATION` | 拒绝 `ENV_NOT_STOPPED` | 立即生效 |
| `Updating` / `Restoring` / `Unknown` | 拒绝 `CONFLICT_OPERATION` | 拒绝 `CONFLICT_OPERATION` | 拒绝 `CONFLICT_OPERATION` | 拒绝 `ENV_NOT_STOPPED` | 立即生效 |
| 全局退出中（`BeginGlobalExit`） | 拒绝 `GLOBAL_SHUTTING_DOWN` | 允许收尾 | 拒绝 `GLOBAL_SHUTTING_DOWN` | 拒绝 `GLOBAL_SHUTTING_DOWN` | 允许撤销 |

- **立即报错不排队**：所有冲突操作立即终止并返回结构化 `CoreError { code, i18n_key, message, field }`。
- **目录与别名防冲突**：创建环境时对 `program_root`、`data_root` 规范化/解析实际路径，拒绝同目录及父子目录重叠（`DIRECTORY_CONFLICT`）。
