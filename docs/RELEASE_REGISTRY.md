# Tavern Launcher 发行登记表（S02 起草 · S15 前补齐）

本表用于追踪公开发行所需的外部身份与凭据条件。未由维护者正式确认的身份、域名和私钥均保持 `UNSET`，严禁自行编造。

| 项目 | 当前状态 | 备注与核验要求 |
|---|---|---|
| 正式 GitHub 仓库（owner/repo） | `UNSET` | 当前仅在本地 `launcher/` 独立建仓，不擅自创建公开仓库 |
| 启动器自有代码许可证 | `MIT`（已写入 `launcher/LICENSE`） | 符合第 32 项决定 |
| 上游原版 ST 许可证与提交 | `AGPL-3.0`，固定提交 `82b64a45c34facbc98ff4b9f33c067d3ccab6a17`（ST 1.19.1） | 发行整包须附带许可证、来源说明与对应源码材料 |
| Windows 应用标识与安装器升级码 | `UNSET`（开发占位 `TavernLauncher.Dev`） | S14 固定并在后续原地升级保持稳定 |
| Android 正式包名（applicationId） | `UNSET`（开发占位 `org.tavernlauncher.dev`） | 必须与测试包 `dev.tavernlauncher.replay` 隔离，S14 固定 |
| Android 正式签名密钥指纹 | `UNSET` | S15 由受控签名环境提供，仅登记公开指纹与保管人 |
| Windows 代码签名证书指纹 | `UNSET` | S15 登记公开指纹与 SignTool 校验记录 |
| ST 整包与发行清单 Ed25519 公钥标识 | `UNSET`（测试用 `dev-test-key-*` 仅限 S03/S13 演练） | S15 切换为正式发布公钥，正式客户端拒绝测试公钥 |
| 中国大陆镜像 / 中转加速源 | `UNSET` | 走与直连完全一致的签名校验，不可信任未签名镜像 |
| APK 公开下载渠道 | `UNSET` | 与 GitHub Releases 安装器渠道一并在 S15 前确认 |
