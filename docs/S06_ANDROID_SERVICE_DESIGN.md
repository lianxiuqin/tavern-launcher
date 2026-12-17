# S06 Android 本机服务与单实例切换设计（结合 S01 MagicOS 9 实测）

## 一、S01 MagicOS 9 真机实测揭示的架构要求

在 MagicOS 9（Android 15 / API 35，`arm64-v8a`，4 KB 页）上对验证壳 `dev.tavernlauncher.replay/.Probe` 的实测表明：

1. **Activity 与 Node 生命周期必须彻底解耦**：
   - 实测 `KEYCODE_BACK` 关闭 Activity 会触发 `onDestroy()` 直接停止 Node，同时 Android 将空应用进程保留在缓存中。
   - 正式应用必须由独立 `Service`（`LocalTavernService`）托管本地 ST 进程；Activity 重建、旋转或退回列表不得中断本地酒馆。
2. **最近任务划走与前台服务策略**：
   - `LocalTavernService` 通过 `onTaskRemoved()` 捕获从最近任务划走事件，向本地 Node 发送 `SIGTERM` 执行优雅停服并核验端口释放；远程电脑上的酒馆不受任何影响。
   - 普通切后台与锁屏尽力运行（使用符合 Android 14/15 规范的前台服务类型与常驻状态通知，但不承诺对抗所有厂商激进省电策略）。
3. **跨版本防孤儿进程保护（Android 10–15）**：
   - Android 15 cgroup 在应用进程收到 `SIGKILL` 时同步清除了 `libnodeprobe.so`，未遗留孤儿进程；但最低支持的 Android 10（API 29）不保证相同 cgroup 清理行为。
   - S06 启动本地 Node 前须绑定父进程退出信号（如 native wrapper 设置 `PR_SET_PDEATHSIG(SIGTERM)` 或保留管道 EOF 监听），并在服务重启时结合 PID、`/proc/<pid>/cwd` 与 `/version` 响应复核归属，严防端口假冲突或重复拉起。

## 二、本地单实例与切换时序（遵循决策 14、15、21）

- 手机本机最多同时运行 1 套 ST 实例；访问配对电脑的远程酒馆不占本地名额。
- 从甲切到乙的严格顺序：
  1. 显示乙的加载页并预检乙的整包与配置；
  2. 等待甲当前任务空闲（无可靠空闲信号时保守处理，绝不静默强停）；
  3. 向甲发送 `SIGTERM` 并等待正常退出与端口释放；
  4. 超时弹出确认框询问用户继续等待或强制关闭甲；用户拒绝则保留甲运行，取消切换；
  5. 确认甲退出且端口释放后，再启动乙并在内置 WebView 打开 `http://st-<env_id>.localhost:<port>`。
