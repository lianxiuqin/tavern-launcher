package org.tavernlauncher.app;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.os.Binder;
import android.os.Build;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.system.Os;
import android.util.Log;

import org.json.JSONArray;
import org.json.JSONObject;
import org.tavernlauncher.core.NativeCore;

import java.io.BufferedReader;
import java.io.File;
import java.io.IOException;
import java.io.InputStreamReader;
import java.net.HttpURLConnection;
import java.net.InetAddress;
import java.net.Proxy;
import java.net.ServerSocket;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.security.KeyStore;
import java.security.cert.X509Certificate;
import java.util.Base64;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.atomic.AtomicBoolean;

import javax.net.ssl.TrustManager;
import javax.net.ssl.TrustManagerFactory;
import javax.net.ssl.X509TrustManager;

/**
 * Dedicated Android local SillyTavern service (S06).
 *
 * Guarantees:
 * - Decoupled from Activity lifecycle (rotation/recreation never restarts or duplicates Node).
 * - Strictly at most ONE local ST Node process at any time; remote PCs never consume this slot.
 * - Switching A -> B shows B's precheck/loading state first, gracefully stops A (SIGTERM +
 *   port release check), and on timeout prompts user instead of silently force-killing A.
 * - Swiping the app from Recents triggers onTaskRemoved() to gracefully stop local Node and
 *   release the port while leaving remote desktop servers untouched.
 * - Uses PR_SET_PDEATHSIG(SIGTERM) via NativeCore so Android 10-15 LMK kills never leak orphans.
 */
public final class LocalTavernService extends Service {
    private static final String TAG = "TavernLocalService";
    private static final String CHANNEL_ID = "tavern_local_runtime";
    private static final int NOTIF_ID = 1001;
    private static final long DEFAULT_STOP_TIMEOUT_MS = 15_000L;

    public enum State {
        STOPPED,
        SWITCH_PRECHECK,
        STOPPING_PREVIOUS,
        SWITCH_TIMEOUT_PROMPT,
        STARTING,
        RUNNING,
        STOPPING,
        ERROR
    }

    public static final class EnvConfig {
        public final String envId;
        public final String displayName;
        public final int fixedPort;
        public final File programRoot;
        public final File dataRoot;
        public final File configFile;

        public EnvConfig(
                String envId,
                String displayName,
                int fixedPort,
                File programRoot,
                File dataRoot,
                File configFile) {
            this.envId = envId;
            this.displayName = displayName;
            this.fixedPort = fixedPort;
            this.programRoot = programRoot;
            this.dataRoot = dataRoot;
            this.configFile = configFile;
        }

        public String localHostname() {
            return "st-" + envId + ".localhost";
        }

        public String origin() {
            return "http://" + localHostname() + ":" + fixedPort;
        }
    }

    public static final class ServiceSnapshot {
        public final State state;
        public final String activeEnvId;
        public final String activeDisplayName;
        public final String targetEnvId;
        public final String targetDisplayName;
        public final int activePid;
        public final int activePort;
        public final String origin;
        public final String stageDetail;
        public final String errorMessage;
        public final String lastFailedEnvId;

        ServiceSnapshot(
                State state,
                String activeEnvId,
                String activeDisplayName,
                String targetEnvId,
                String targetDisplayName,
                int activePid,
                int activePort,
                String origin,
                String stageDetail,
                String errorMessage,
                String lastFailedEnvId) {
            this.state = state;
            this.activeEnvId = activeEnvId;
            this.activeDisplayName = activeDisplayName;
            this.targetEnvId = targetEnvId;
            this.targetDisplayName = targetDisplayName;
            this.activePid = activePid;
            this.activePort = activePort;
            this.origin = origin;
            this.stageDetail = stageDetail;
            this.errorMessage = errorMessage;
            this.lastFailedEnvId = lastFailedEnvId;
        }
    }

    public interface Listener {
        void onStateChanged(ServiceSnapshot snapshot);
    }

    public final class LocalBinder extends Binder {
        public LocalTavernService getService() {
            return LocalTavernService.this;
        }
    }

    private final IBinder binder = new LocalBinder();
    private final ExecutorService worker = Executors.newSingleThreadExecutor();
    private final Handler mainHandler = new Handler(Looper.getMainLooper());
    private final AtomicBoolean busyStreamHint = new AtomicBoolean(false);
    private final Object lock = new Object();

    private Listener listener;
    private State currentState = State.STOPPED;
    private EnvConfig activeEnv;
    private EnvConfig pendingTargetEnv;
    private int activePid = -1;
    private String activeWorkDir = "";
    private String stageDetail = "空闲";
    private String lastError = null;
    private String lastFailedEnvId = null;

    @Override
    public void onCreate() {
        super.onCreate();
        ensureNotificationChannel();
        Log.i(TAG, "LocalTavernService created");
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        // Never silently auto-restart after system kill; UI re-verifies real state on reopen.
        return START_NOT_STICKY;
    }

    @Override
    public IBinder onBind(Intent intent) {
        return binder;
    }

    @Override
    public void onTaskRemoved(Intent rootIntent) {
        Log.i(TAG, "Task removed from Recents; initiating graceful local ST shutdown");
        worker.execute(() -> {
            stopActiveGracefully(DEFAULT_STOP_TIMEOUT_MS);
            stopForegroundCompat();
            stopSelf();
        });
        super.onTaskRemoved(rootIntent);
    }

    @Override
    public void onDestroy() {
        Log.i(TAG, "LocalTavernService destroying; ensuring local ST stopped");
        stopActiveGracefully(5_000L);
        worker.shutdownNow();
        super.onDestroy();
    }

    public void setListener(Listener l) {
        synchronized (lock) {
            this.listener = l;
        }
        notifyListener();
    }

    public void setBusyStreamHint(boolean busy) {
        busyStreamHint.set(busy);
    }

    public ServiceSnapshot getSnapshot() {
        synchronized (lock) {
            return new ServiceSnapshot(
                    currentState,
                    activeEnv != null ? activeEnv.envId : null,
                    activeEnv != null ? activeEnv.displayName : null,
                    pendingTargetEnv != null ? pendingTargetEnv.envId : null,
                    pendingTargetEnv != null ? pendingTargetEnv.displayName : null,
                    activePid,
                    activeEnv != null ? activeEnv.fixedPort : 0,
                    activeEnv != null ? activeEnv.origin() : null,
                    stageDetail,
                    lastError,
                    lastFailedEnvId);
        }
    }

    /**
     * Opens or switches to targetEnv.
     * - If targetEnv is already running, reuses the running instance (no duplicate Node).
     * - If another local env is running, shows target precheck first, gracefully stops old env,
     *   and prompts on timeout without auto-force-killing.
     */
    public void openOrSwitchTo(EnvConfig target, long stopTimeoutMs) {
        worker.execute(() -> {
            synchronized (lock) {
                if (activeEnv != null
                        && activeEnv.envId.equals(target.envId)
                        && currentState == State.RUNNING
                        && activePid > 0
                        && NativeCore.isProcessOwned(activePid, activeWorkDir)) {
                    stageDetail = "已复用运行中的本机实例";
                    notifyListenerLocked();
                    return;
                }
                if (currentState == State.STARTING || currentState == State.STOPPING_PREVIOUS) {
                    lastError = "当前存在正在执行的启停任务，请等待完成后重试（不排队）";
                    notifyListenerLocked();
                    return;
                }
                pendingTargetEnv = target;
                currentState = State.SWITCH_PRECHECK;
                stageDetail = "正在预检目标环境：" + target.displayName;
                lastError = null;
                lastFailedEnvId = null;
                notifyListenerLocked();
            }

            // 1. Precheck target files and config before stopping current environment
            File stockDir = new File(target.programRoot, "stock");
            File workDir = new File(stockDir, "server.js").isFile() ? stockDir : target.programRoot;
            if (!new File(workDir, "server.js").isFile()) {
                failSwitch("目标环境缺少 server.js，请先准备或修复 ST 1.19.1 整包");
                return;
            }

            // 2. If another local environment is running, stop it cleanly first
            boolean hasRunningOld;
            synchronized (lock) {
                hasRunningOld = activeEnv != null && activePid > 0
                        && NativeCore.isProcessOwned(activePid, activeWorkDir);
            }
            if (hasRunningOld) {
                synchronized (lock) {
                    currentState = State.STOPPING_PREVIOUS;
                    stageDetail = busyStreamHint.get()
                            ? "等待原环境任务完成并准备优雅停服..."
                            : "正在优雅关闭原环境：" + activeEnv.displayName;
                    notifyListenerLocked();
                }

                // Conservative idle wait window when UI reports active generation/write
                long deadline = System.currentTimeMillis() + stopTimeoutMs;
                while (busyStreamHint.get() && System.currentTimeMillis() < deadline) {
                    sleepQuiet(250);
                }
                if (busyStreamHint.get()) {
                    promptSwitchTimeout("原环境仍有未完成任务，等待超时");
                    return;
                }

                long remaining = Math.max(1_000L, deadline - System.currentTimeMillis());
                boolean stopped = stopActiveGracefully(remaining);
                if (!stopped) {
                    promptSwitchTimeout("原环境停服超时，未自动强制关闭");
                    return;
                }
            }

            // 3. Start target environment strictly after previous exited and port released
            startTargetInternal(target, workDir);
        });
    }

    /** Called by UI after user chooses an action in the switch-timeout dialog. */
    public void resolveSwitchTimeout(boolean forceClosePrevious, boolean keepWaiting) {
        worker.execute(() -> {
            EnvConfig target;
            synchronized (lock) {
                if (currentState != State.SWITCH_TIMEOUT_PROMPT || pendingTargetEnv == null) {
                    return;
                }
                target = pendingTargetEnv;
            }

            if (!forceClosePrevious && !keepWaiting) {
                // User cancelled switch: keep previous environment running untouched!
                synchronized (lock) {
                    pendingTargetEnv = null;
                    currentState = (activePid > 0 && NativeCore.isProcessOwned(activePid, activeWorkDir))
                            ? State.RUNNING
                            : State.STOPPED;
                    stageDetail = "已取消切换，保留原环境运行";
                    notifyListenerLocked();
                }
                return;
            }

            if (keepWaiting) {
                boolean stopped = stopActiveGracefully(DEFAULT_STOP_TIMEOUT_MS);
                if (!stopped) {
                    promptSwitchTimeout("继续等待仍超时，请确认是否强制关闭原环境");
                    return;
                }
            } else {
                // User explicitly confirmed force-close: verify ownership before SIGKILL
                int pid;
                String wd;
                int port;
                synchronized (lock) {
                    pid = activePid;
                    wd = activeWorkDir;
                    port = activeEnv != null ? activeEnv.fixedPort : 0;
                }
                if (pid > 0) {
                    NativeCore.signalOwnedProcess(pid, wd, true);
                    waitForExitAndPortRelease(pid, wd, port, 5_000L);
                }
                synchronized (lock) {
                    activeEnv = null;
                    activePid = -1;
                    activeWorkDir = "";
                }
            }

            File stockDir = new File(target.programRoot, "stock");
            File workDir = new File(stockDir, "server.js").isFile() ? stockDir : target.programRoot;
            startTargetInternal(target, workDir);
        });
    }

    public void stopLocalEnvironment() {
        worker.execute(() -> {
            synchronized (lock) {
                currentState = State.STOPPING;
                stageDetail = "正在停止本机酒馆...";
                notifyListenerLocked();
            }
            boolean ok = stopActiveGracefully(DEFAULT_STOP_TIMEOUT_MS);
            synchronized (lock) {
                if (ok) {
                    currentState = State.STOPPED;
                    stageDetail = "已停止";
                    stopForegroundCompat();
                } else {
                    currentState = State.ERROR;
                    lastError = "停服超时，进程仍在退出";
                }
                notifyListenerLocked();
            }
        });
    }

    private void startTargetInternal(EnvConfig target, File workDir) {
        synchronized (lock) {
            currentState = State.STARTING;
            stageDetail = "正在校验端口与内置 Node.js 运行时...";
            notifyListenerLocked();
        }

        if (!isLoopbackPortFree(target.fixedPort)) {
            failSwitch("固定端口 " + target.fixedPort + " 被其他程序占用，未自动更换端口");
            return;
        }

        File nativeLibDir = new File(getApplicationInfo().nativeLibraryDir);
        File nodeBin = new File(nativeLibDir, "libnode_rt.so");
        if (!nodeBin.isFile()) {
            failSwitch("内置 Node.js 24.24.0 运行时缺失（请从修复入口重装同构建，不会回退系统 Node）");
            return;
        }

        try {
            File rtLinks = new File(getFilesDir(), "rt-links");
            rtLinks.mkdirs();
            String[] libs = {
                    "libz.so.1", "libcrypto.so.4", "libssl.so.4",
                    "libicudata.so.79", "libicui18n.so.79", "libicuuc.so.79"
            };
            for (String name : libs) {
                File link = new File(rtLinks, name);
                // Always refresh symlink because Android assigns a new random /data/app/~~... dir on every install/upgrade
                Files.deleteIfExists(link.toPath());
                Os.symlink(new File(nativeLibDir, name + ".so").getPath(), link.getPath());
            }
            target.dataRoot.mkdirs();
            if (!target.configFile.isFile()) {
                File defaultCfg = new File(workDir, "default/config.yaml");
                if (defaultCfg.isFile()) {
                    String raw = new String(Files.readAllBytes(defaultCfg.toPath()), java.nio.charset.StandardCharsets.UTF_8);
                    String sanitized = raw
                            .replace("autoUpdate: true", "autoUpdate: false")
                            .replace("autoDownload: true", "autoDownload: false")
                            .replace("enableServerPluginsAutoUpdate: true", "enableServerPluginsAutoUpdate: false");
                    Files.write(target.configFile.toPath(), sanitized.getBytes(java.nio.charset.StandardCharsets.UTF_8));
                }
            }

            File caBundleFile = new File(rtLinks, "cacert.pem");
            boolean hasCaBundle = exportSystemCaBundle(caBundleFile);

            JSONObject req = new JSONObject();
            req.put("node_exe", nodeBin.getPath());
            req.put("working_dir", workDir.getPath());

            JSONArray argv = new JSONArray();
            // Bundled Android Node (Termux build) defaults to OpenSSL's nonexistent
            // /data/data/com.termux/files/usr/etc/tls/cert.pem; force Node's built-in
            // Mozilla root CA store so outbound HTTPS to AI providers works on all devices.
            argv.put("--use-bundled-ca");
            argv.put("server.js");
            argv.put("--listen=false");
            argv.put("--browserLaunchEnabled=false");
            argv.put("--port");
            argv.put(Integer.toString(target.fixedPort));
            argv.put("--dataRoot");
            argv.put(target.dataRoot.getPath());
            argv.put("--configPath");
            argv.put(target.configFile.getPath());
            req.put("args", argv);

            JSONArray envPairs = new JSONArray();
            envPairs.put(new JSONArray().put("LD_LIBRARY_PATH").put(nativeLibDir.getPath() + ":" + rtLinks.getPath()));
            envPairs.put(new JSONArray().put("HOME").put(getFilesDir().getPath()));
            envPairs.put(new JSONArray().put("TMPDIR").put(getCacheDir().getPath()));
            envPairs.put(new JSONArray().put("NODE_OPTIONS").put("--use-bundled-ca"));
            if (hasCaBundle) {
                envPairs.put(new JSONArray().put("SSL_CERT_FILE").put(caBundleFile.getPath()));
            }
            req.put("env_pairs", envPairs);
            req.put("log_file_path", new File(target.programRoot, "server.log").getPath());

            String spawnRaw = NativeCore.spawnProtectedNode(req.toString());
            JSONObject spawnObj = new JSONObject(spawnRaw);
            if (!spawnObj.optBoolean("ok", false)) {
                failSwitch("启动本机 Node 失败：" + spawnRaw);
                return;
            }
            int pid = spawnObj.getJSONObject("data").getInt("pid");

            synchronized (lock) {
                activeEnv = target;
                activePid = pid;
                activeWorkDir = workDir.getPath();
                pendingTargetEnv = null;
                stageDetail = "正在等待 ST 1.19.1 编译与 HTTP 就绪...";
                notifyListenerLocked();
            }

            startForegroundCompat("Tavern Launcher 正在运行：" + target.displayName);

            boolean ready = waitForStReady(pid, workDir.getPath(), target.fixedPort);
            if (!ready) {
                NativeCore.signalOwnedProcess(pid, workDir.getPath(), true);
                synchronized (lock) {
                    activeEnv = null;
                    activePid = -1;
                    activeWorkDir = "";
                }
                stopForegroundCompat();
                failSwitch("ST 1.19.1 启动超时或进程提前退出");
                return;
            }

            synchronized (lock) {
                currentState = State.RUNNING;
                stageDetail = "运行中 · " + target.origin();
                notifyListenerLocked();
            }
        } catch (Exception e) {
            Log.e(TAG, "Failed to start local ST", e);
            failSwitch("启动异常：" + e.getMessage());
        }
    }

    /**
     * Exports Android's system/default trusted root CAs into a single PEM bundle for
     * OpenSSL (`SSL_CERT_FILE`) as a fallback alongside Node's `--use-bundled-ca`.
     */
    private static boolean exportSystemCaBundle(File outPem) {
        try {
            TrustManagerFactory tmf = TrustManagerFactory.getInstance(
                    TrustManagerFactory.getDefaultAlgorithm());
            tmf.init((KeyStore) null);
            StringBuilder pem = new StringBuilder(128 * 1024);
            Base64.Encoder encoder = Base64.getMimeEncoder(64, new byte[]{'\n'});
            int count = 0;
            for (TrustManager tm : tmf.getTrustManagers()) {
                if (!(tm instanceof X509TrustManager)) {
                    continue;
                }
                X509Certificate[] issuers = ((X509TrustManager) tm).getAcceptedIssuers();
                if (issuers == null) {
                    continue;
                }
                for (X509Certificate cert : issuers) {
                    pem.append("-----BEGIN CERTIFICATE-----\n");
                    pem.append(encoder.encodeToString(cert.getEncoded()));
                    pem.append("\n-----END CERTIFICATE-----\n");
                    count++;
                }
            }
            if (count == 0) {
                return false;
            }
            Files.write(outPem.toPath(), pem.toString().getBytes(StandardCharsets.US_ASCII));
            return true;
        } catch (Exception e) {
            Log.w(TAG, "Failed to export Android system CA bundle (falling back to --use-bundled-ca only)", e);
            return false;
        }
    }

    private boolean waitForStReady(int pid, String workDir, int port) {
        long deadline = System.currentTimeMillis() + 120_000L;
        while (System.currentTimeMillis() < deadline) {
            if (!NativeCore.isProcessOwned(pid, workDir)) {
                return false;
            }
            int code = probeStatus("http://127.0.0.1:" + port + "/version");
            if (code == 200) {
                return true;
            }
            if (code == 401 || code == 403) {
                int loginCode = probeStatus("http://127.0.0.1:" + port + "/login?noauto=1");
                if (loginCode == 200) {
                    return true;
                }
            }
            sleepQuiet(250);
        }
        return false;
    }

    private int probeStatus(String urlStr) {
        HttpURLConnection conn = null;
        try {
            conn = (HttpURLConnection) new URL(urlStr).openConnection(Proxy.NO_PROXY);
            conn.setConnectTimeout(500);
            conn.setReadTimeout(2000);
            conn.setInstanceFollowRedirects(false);
            int code = conn.getResponseCode();
            if (code == 200) {
                try (BufferedReader br = new BufferedReader(new InputStreamReader(conn.getInputStream()))) {
                    br.readLine();
                }
            }
            return code;
        } catch (IOException ignored) {
            return -1;
        } finally {
            if (conn != null) conn.disconnect();
        }
    }

    private boolean stopActiveGracefully(long timeoutMs) {
        int pid;
        String wd;
        int port;
        synchronized (lock) {
            pid = activePid;
            wd = activeWorkDir;
            port = activeEnv != null ? activeEnv.fixedPort : 0;
        }
        if (pid <= 0) {
            return true;
        }
        NativeCore.signalOwnedProcess(pid, wd, false);
        boolean exited = waitForExitAndPortRelease(pid, wd, port, timeoutMs);
        if (exited) {
            synchronized (lock) {
                activeEnv = null;
                activePid = -1;
                activeWorkDir = "";
            }
        }
        return exited;
    }

    private boolean waitForExitAndPortRelease(int pid, String wd, int port, long timeoutMs) {
        long deadline = System.currentTimeMillis() + timeoutMs;
        while (System.currentTimeMillis() < deadline) {
            boolean alive = NativeCore.isProcessOwned(pid, wd);
            if (!alive && (port <= 0 || isLoopbackPortFree(port))) {
                return true;
            }
            sleepQuiet(200);
        }
        return !NativeCore.isProcessOwned(pid, wd) && (port <= 0 || isLoopbackPortFree(port));
    }

    private static boolean isLoopbackPortFree(int port) {
        try (ServerSocket ss = new ServerSocket(port, 1, InetAddress.getByName("127.0.0.1"))) {
            return true;
        } catch (IOException e) {
            return false;
        }
    }

    private void promptSwitchTimeout(String reason) {
        synchronized (lock) {
            currentState = State.SWITCH_TIMEOUT_PROMPT;
            stageDetail = reason;
            notifyListenerLocked();
        }
    }

    private void failSwitch(String message) {
        synchronized (lock) {
            lastFailedEnvId = pendingTargetEnv != null
                    ? pendingTargetEnv.envId
                    : (activeEnv != null ? activeEnv.envId : null);
            pendingTargetEnv = null;
            lastError = message;
            currentState = (activePid > 0 && NativeCore.isProcessOwned(activePid, activeWorkDir))
                    ? State.RUNNING
                    : State.ERROR;
            stageDetail = message;
            notifyListenerLocked();
        }
    }

    private void notifyListener() {
        synchronized (lock) {
            notifyListenerLocked();
        }
    }

    private void notifyListenerLocked() {
        final Listener l = this.listener;
        if (l == null) return;
        final ServiceSnapshot snap = getSnapshot();
        mainHandler.post(() -> l.onStateChanged(snap));
    }

    private void ensureNotificationChannel() {
        NotificationManager nm = getSystemService(NotificationManager.class);
        if (nm != null) {
            NotificationChannel ch = new NotificationChannel(
                    CHANNEL_ID,
                    "Tavern Launcher 本机服务",
                    NotificationManager.IMPORTANCE_LOW);
            ch.setDescription("保持本机 SillyTavern 后台运行并在划走应用时正常停服");
            nm.createNotificationChannel(ch);
        }
    }

    private void startForegroundCompat(String text) {
        try {
            Intent openIntent = new Intent(this, MainActivity.class);
            PendingIntent pi = PendingIntent.getActivity(
                    this,
                    0,
                    openIntent,
                    PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
            Notification notif = new Notification.Builder(this, CHANNEL_ID)
                    .setContentTitle("Tavern Launcher")
                    .setContentText(text)
                    .setSmallIcon(android.R.drawable.ic_media_play)
                    .setContentIntent(pi)
                    .setOngoing(true)
                    .build();
            if (Build.VERSION.SDK_INT >= 34) {
                startForeground(NOTIF_ID, notif, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE);
            } else {
                startForeground(NOTIF_ID, notif);
            }
        } catch (Throwable t) {
            // Gracefully degrade if POST_NOTIFICATIONS or FGS start is restricted by OEM/user
            Log.w(TAG, "Foreground notification could not be elevated: " + t.getMessage());
        }
    }

    private void stopForegroundCompat() {
        try {
            stopForeground(STOP_FOREGROUND_REMOVE);
        } catch (Throwable ignored) {}
    }

    private static void sleepQuiet(long ms) {
        try {
            Thread.sleep(ms);
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
        }
    }
}
