# S05 Windows 独立管理后台与进程控制设计

## 进程架构（遵循决策 17、18、19、21、A05.23–A05.25）

1. **唯一独立后台进程 (`tavern-daemon.exe`)**
   - 用户手动启动桌面启动器后拉起，不注册 Windows 系统服务，不配置开机自启。
   - 通过命名互斥体（`Local\TavernLauncherDaemon-<profile>`）保证本机同一配置仅存在一个后台实例；重复打开桌面界面或托盘仅连接已有后台。
   - 本地 IPC 管理接口仅绑定回环控制通道（Named Pipe `\\.\pipe\TavernLauncher-<profile>` 或仅携带随机会话令牌的本机控制端口），普通 ST 页面和浏览器扩展无法访问（无 CORS、需要启动器控制令牌）。
   - 后台与手机远程管理复用同一套 `tavern-core::state::OperationArbiter` 与持久化 `StateStore`。

2. **多实例原版 ST 进程管理**
   - 每个环境使用独立工作目录 `program_root/stock` 与独立数据根目录 `data_root`，参数数组直接传入 `CreateProcessW`（禁止经 `cmd.exe` 拼接）：
     `--listen=false --browserLaunchEnabled=false --configPath <cfg> --dataRoot <data> --port <port>`
   - 使用隐藏独立控制台（`CREATE_NEW_CONSOLE` + `SW_HIDE`）承载每个 ST 子进程，从而在停服时通过独立 helper 核验 `GetConsoleProcessList` 仅包含目标 PID 后发送 `CTRL_C_EVENT`，实现优雅退出并核验端口释放。
   - 启动阶段细分为：`preparing` → `spawning` → `webpack_compiling` → `http_ready` → `page_ready`，避免因首次 35–45 秒前端编译误判超时。
   - 就绪核验同时确认：受管子进程存活、实际监听 `127.0.0.1:<port>` 归属该 PID、`GET /version` 返回 `1.19.1` 且首页包含预期 ST 响应后，再由桌面端调用系统默认浏览器打开 `http://st-<env_id>.localhost:<port>`。

3. **关窗托盘与整体退出**
   - 桌面主窗口关闭统一收起至系统托盘（无论空闲或运行中），后台与远程连接继续工作。
   - 主动整体退出仅在发起端弹出一次汇总确认（列出全部受影响环境、进行中任务与已知远程连接）；取消不发停服请求；确认后调用 `OperationKind::BeginGlobalExit` 阻断新启动，逐个发优雅退出；超时后默认继续等待并展示剩余实例，用户可手动点击“强制结束剩余环境”，执行前逐个复核进程创建时间、可执行文件路径与工作目录，严防 PID 复用误杀。
