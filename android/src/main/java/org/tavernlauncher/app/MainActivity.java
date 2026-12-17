package org.tavernlauncher.app;

import android.app.Activity;
import android.app.AlertDialog;
import android.app.DownloadManager;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.ServiceConnection;
import android.content.res.Configuration;
import android.graphics.Insets;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Environment;
import android.os.IBinder;
import android.os.ParcelFileDescriptor;
import android.view.View;
import android.view.WindowInsets;
import android.webkit.JavascriptInterface;
import android.webkit.URLUtil;
import android.webkit.ValueCallback;
import android.webkit.WebChromeClient;
import android.webkit.WebResourceRequest;
import android.webkit.WebResourceResponse;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.Button;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.TextView;
import android.widget.Toast;

import org.json.JSONArray;
import org.json.JSONObject;
import org.tavernlauncher.core.NativeCore;

import java.io.ByteArrayInputStream;
import java.io.File;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.LinkedHashMap;
import java.util.Map;

/**
 * Tavern Launcher Android Activity (S07 Dual-Platform Shared UI + Isolated ST WebView).
 *
 * Security & Lifecycle Guarantees:
 * - Management UI renders shared assets/ui/* from virtual origin https://ui.tavernlauncher.local/
 *   inside mgmtWebView (allowFileAccess=false, allowContentAccess=false).
 * - TavernAndroidBridge is attached ONLY to mgmtWebView, NEVER to tavernWebView.
 * - tavernWebView renders local (http://st-<id>.localhost:<port>) and remote taverns with
 *   file-chooser upload and download support, completely isolated from management APIs.
 * - Activity binds to LocalTavernService; rotation/recreation never restarts or duplicates Node.
 */
public final class MainActivity extends Activity implements LocalTavernService.Listener {
    private static final String MGMT_ORIGIN = "https://ui.tavernlauncher.local";
    private static final int REQ_FILE_CHOOSER = 4101;
    private static final int REQ_IMPORT_BUNDLE = 4102;

    private LocalTavernService service;
    private boolean bound;

    private WebView mgmtWebView;
    private LinearLayout tavernContainer;
    private TextView tavernHeaderTitle;
    private WebView tavernWebView;

    private String loadedTavernOrigin;
    private AlertDialog timeoutDialog;
    private ValueCallback<Uri[]> pendingFileCallback;
    private String pendingImportEnvId;

    private final Map<String, LocalTavernService.EnvConfig> localEnvs = new LinkedHashMap<>();

    private final ServiceConnection conn = new ServiceConnection() {
        @Override
        public void onServiceConnected(ComponentName name, IBinder binder) {
            service = ((LocalTavernService.LocalBinder) binder).getService();
            bound = true;
            service.setListener(MainActivity.this);
        }

        @Override
        public void onServiceDisconnected(ComponentName name) {
            bound = false;
            service = null;
        }
    };

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        loadSavedLocalEnvironments();

        FrameLayout root = new FrameLayout(this);
        boolean isDark = (getResources().getConfiguration().uiMode & Configuration.UI_MODE_NIGHT_MASK)
                == Configuration.UI_MODE_NIGHT_YES;
        root.setBackgroundColor(isDark ? 0xFF141311 : 0xFFF6F4EF);
        root.setFitsSystemWindows(false);
        root.setOnApplyWindowInsetsListener((v, insets) -> {
            if (Build.VERSION.SDK_INT >= 30) {
                Insets bars = insets.getInsets(
                        WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout());
                v.setPadding(bars.left, bars.top, bars.right, bars.bottom);
            } else {
                v.setPadding(
                        insets.getSystemWindowInsetLeft(),
                        insets.getSystemWindowInsetTop(),
                        insets.getSystemWindowInsetRight(),
                        insets.getSystemWindowInsetBottom());
            }
            return insets;
        });

        // 1. Management WebView (shared zh-CN responsive UI from assets/ui/)
        mgmtWebView = new WebView(this);
        WebSettings mws = mgmtWebView.getSettings();
        mws.setJavaScriptEnabled(true);
        mws.setDomStorageEnabled(true);
        mws.setAllowFileAccess(false);
        mws.setAllowContentAccess(false);
        mgmtWebView.addJavascriptInterface(new TavernAndroidBridge(), "TavernAndroidBridge");
        mgmtWebView.setWebViewClient(new WebViewClient() {
            @Override
            public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest request) {
                String url = request.getUrl().toString();
                return !url.startsWith(MGMT_ORIGIN + "/");
            }

            @Override
            public WebResourceResponse shouldInterceptRequest(WebView view, WebResourceRequest request) {
                String url = request.getUrl().toString();
                if (!url.startsWith(MGMT_ORIGIN + "/")) {
                    return new WebResourceResponse("text/plain", "utf-8", new ByteArrayInputStream(new byte[0]));
                }
                String rel = url.substring((MGMT_ORIGIN + "/").length());
                int q = rel.indexOf('?');
                if (q >= 0) rel = rel.substring(0, q);
                if (rel.isEmpty()) rel = "index.html";
                if (rel.contains("..") || rel.startsWith("/")) {
                    return new WebResourceResponse("text/plain", "utf-8", new ByteArrayInputStream(new byte[0]));
                }
                try {
                    InputStream is = getAssets().open("ui/" + rel);
                    String mime = "application/octet-stream";
                    if (rel.endsWith(".html")) mime = "text/html";
                    else if (rel.endsWith(".css")) mime = "text/css";
                    else if (rel.endsWith(".js")) mime = "application/javascript";
                    else if (rel.endsWith(".json")) mime = "application/json";
                    return new WebResourceResponse(mime, "utf-8", is);
                } catch (Exception e) {
                    return new WebResourceResponse("text/plain", "utf-8", new ByteArrayInputStream(new byte[0]));
                }
            }
        });
        root.addView(mgmtWebView, new FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT, FrameLayout.LayoutParams.MATCH_PARENT));

        // 2. Isolated Tavern WebView container (NO JS bridge!)
        tavernContainer = new LinearLayout(this);
        tavernContainer.setOrientation(LinearLayout.VERTICAL);
        tavernContainer.setVisibility(View.GONE);

        LinearLayout bar = new LinearLayout(this);
        bar.setOrientation(LinearLayout.HORIZONTAL);
        bar.setPadding(12, 12, 12, 12);

        Button backBtn = new Button(this);
        backBtn.setText("← 管理界面");
        backBtn.setOnClickListener(v -> showManagementView());
        bar.addView(backBtn);

        tavernHeaderTitle = new TextView(this);
        tavernHeaderTitle.setPadding(16, 0, 16, 0);
        tavernHeaderTitle.setText("Tavern Launcher");
        bar.addView(tavernHeaderTitle, new LinearLayout.LayoutParams(
                0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f));

        Button stopBtn = new Button(this);
        stopBtn.setText("停止本机");
        stopBtn.setOnClickListener(v -> {
            if (service != null) {
                service.stopLocalEnvironment();
            }
        });
        bar.addView(stopBtn);
        tavernContainer.addView(bar);

        tavernWebView = new WebView(this);
        WebSettings tws = tavernWebView.getSettings();
        tws.setJavaScriptEnabled(true);
        tws.setDomStorageEnabled(true);
        tws.setAllowFileAccess(false);
        tws.setAllowContentAccess(false);
        tavernWebView.setWebViewClient(new WebViewClient() {
            @Override
            public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest request) {
                String url = request.getUrl().toString();
                return loadedTavernOrigin == null || !url.startsWith(loadedTavernOrigin + "/");
            }

            @Override
            public WebResourceResponse shouldInterceptRequest(WebView view, WebResourceRequest request) {
                String url = request.getUrl().toString();
                if (loadedTavernOrigin != null && url.startsWith(loadedTavernOrigin + "/")) {
                    return null;
                }
                return new WebResourceResponse("text/plain", "utf-8", new ByteArrayInputStream(new byte[0]));
            }
        });
        tavernWebView.setWebChromeClient(new WebChromeClient() {
            @Override
            public boolean onShowFileChooser(
                    WebView webView,
                    ValueCallback<Uri[]> filePathCallback,
                    FileChooserParams fileChooserParams) {
                if (pendingFileCallback != null) {
                    pendingFileCallback.onReceiveValue(null);
                }
                pendingFileCallback = filePathCallback;
                try {
                    Intent intent = fileChooserParams.createIntent();
                    startActivityForResult(intent, REQ_FILE_CHOOSER);
                    return true;
                } catch (Exception e) {
                    pendingFileCallback = null;
                    return false;
                }
            }
        });
        tavernWebView.setDownloadListener((url, userAgent, contentDisposition, mimetype, contentLength) -> {
            try {
                DownloadManager.Request req = new DownloadManager.Request(Uri.parse(url));
                req.setMimeType(mimetype);
                String fname = URLUtil.guessFileName(url, contentDisposition, mimetype);
                req.setTitle(fname);
                req.setNotificationVisibility(DownloadManager.Request.VISIBILITY_VISIBLE_NOTIFY_COMPLETED);
                req.setDestinationInExternalPublicDir(Environment.DIRECTORY_DOWNLOADS, fname);
                DownloadManager dm = (DownloadManager) getSystemService(DOWNLOAD_SERVICE);
                if (dm != null) {
                    dm.enqueue(req);
                    Toast.makeText(this, "已开始下载：" + fname, Toast.LENGTH_SHORT).show();
                }
            } catch (Exception e) {
                Toast.makeText(this, "下载失败：" + e.getMessage(), Toast.LENGTH_SHORT).show();
            }
        });
        tavernContainer.addView(tavernWebView, new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, 0, 1f));

        root.addView(tavernContainer, new FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT, FrameLayout.LayoutParams.MATCH_PARENT));

        setContentView(root);
        mgmtWebView.loadUrl(MGMT_ORIGIN + "/index.html");

        Intent svcIntent = new Intent(this, LocalTavernService.class);
        startService(svcIntent);
        bindService(svcIntent, conn, Context.BIND_AUTO_CREATE);
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        if (requestCode == REQ_FILE_CHOOSER && pendingFileCallback != null) {
            Uri[] result = WebChromeClient.FileChooserParams.parseResult(resultCode, data);
            pendingFileCallback.onReceiveValue(result);
            pendingFileCallback = null;
        } else if (requestCode == REQ_IMPORT_BUNDLE) {
            final String envId = pendingImportEnvId;
            pendingImportEnvId = null;
            if (resultCode == RESULT_OK && data != null && data.getData() != null && envId != null) {
                unpackOfflineBundleAsync(envId, data.getData());
            }
        }
    }

    private String installCache() {
        return new File(getFilesDir(), "st-cache").getPath();
    }

    private boolean canInstall(String id) {
        LocalTavernService.ServiceSnapshot snap = service != null ? service.getSnapshot() : null;
        return snap != null && !NativeCore.installing(id)
                && !(id.equals(snap.activeEnvId) && snap.state != LocalTavernService.State.STOPPED)
                && !id.equals(snap.targetEnvId);
    }

    private void unpackOfflineBundleAsync(String envId, Uri zipUri) {
        new Thread(() -> {
            try (ParcelFileDescriptor file = getContentResolver().openFileDescriptor(zipUri, "r")) {
                if (file == null) throw new IllegalStateException("无法打开所选文件");
                String result;
                synchronized (MainActivity.this) {
                    LocalTavernService.EnvConfig cfg = localEnvs.get(envId);
                    if (cfg == null || !canInstall(envId)) throw new IllegalStateException("请先停止环境");
                    result = NativeCore.installStock(envId, cfg.programRoot.getPath(),
                            installCache(), "{}", file.detachFd());
                }
                JSONObject response = new JSONObject(result);
                if (!response.optBoolean("ok")) throw new IllegalStateException(
                        response.getJSONObject("error").optString("message"));
                runOnUiThread(() -> mgmtWebView.evaluateJavascript(
                        "document.getElementById('btnRefresh')?.click()", null));
            } catch (Exception e) {
                runOnUiThread(() -> Toast.makeText(this, "导入失败：" + e.getMessage(), Toast.LENGTH_LONG).show());
            }
        }, "st-offline").start();
    }

    @Override
    public void onConfigurationChanged(Configuration config) {
        super.onConfigurationChanged(config);
        // uiMode changes do not recreate this activity. WebView's media query
        // may follow the activity theme instead of the device configuration.
        if (mgmtWebView != null) {
            mgmtWebView.evaluateJavascript("window.dispatchEvent(new Event('systemthemechange'))", null);
        }
    }

    @Override
    public void onBackPressed() {
        if (tavernContainer.getVisibility() == View.VISIBLE) {
            if (tavernWebView.canGoBack()) {
                tavernWebView.goBack();
            } else {
                showManagementView();
            }
            return;
        }
        super.onBackPressed();
    }

    @Override
    protected void onDestroy() {
        if (timeoutDialog != null && timeoutDialog.isShowing()) {
            timeoutDialog.dismiss();
        }
        if (bound) {
            if (service != null) {
                service.setListener(null);
            }
            unbindService(conn);
            bound = false;
        }
        // NOTE: Unbinding/destroying Activity intentionally does NOT stop LocalTavernService!
        super.onDestroy();
    }

    private void showManagementView() {
        tavernContainer.setVisibility(View.GONE);
        mgmtWebView.setVisibility(View.VISIBLE);
        mgmtWebView.evaluateJavascript("if(document.getElementById('btnRefresh'))document.getElementById('btnRefresh').click();", null);
    }

    private void openTavernView(String title, String origin) {
        tavernHeaderTitle.setText(title);
        mgmtWebView.setVisibility(View.GONE);
        tavernContainer.setVisibility(View.VISIBLE);
        if (!origin.equals(loadedTavernOrigin)) {
            loadedTavernOrigin = origin;
            tavernWebView.loadUrl(origin + "/");
        }
    }

    @Override
    public void onStateChanged(LocalTavernService.ServiceSnapshot snap) {
        if (snap.state == LocalTavernService.State.SWITCH_TIMEOUT_PROMPT) {
            showTimeoutPrompt(snap);
        }
        if (snap.state == LocalTavernService.State.STOPPED && loadedTavernOrigin != null
                && loadedTavernOrigin.startsWith("http://st-")) {
            loadedTavernOrigin = null;
            showManagementView();
        } else if (mgmtWebView.getVisibility() == View.VISIBLE) {
            mgmtWebView.evaluateJavascript("if(document.getElementById('btnRefresh'))document.getElementById('btnRefresh').click();", null);
        }
    }

    private void showTimeoutPrompt(LocalTavernService.ServiceSnapshot snap) {
        if (timeoutDialog != null && timeoutDialog.isShowing()) {
            return;
        }
        timeoutDialog = new AlertDialog.Builder(this)
                .setTitle("原环境停服超时")
                .setMessage("当前环境（" + snap.activeDisplayName + "）尚未完成关闭。强制关闭可能中断正在写入的数据，请选择处理方式：")
                .setCancelable(false)
                .setPositiveButton("继续等待", (d, w) -> {
                    if (service != null) service.resolveSwitchTimeout(false, true);
                })
                .setNegativeButton("强制关闭原环境", (d, w) -> {
                    if (service != null) service.resolveSwitchTimeout(true, false);
                })
                .setNeutralButton("取消切换", (d, w) -> {
                    if (service != null) service.resolveSwitchTimeout(false, false);
                })
                .show();
    }

    private File envsRegistryFile() {
        return new File(getFilesDir(), "android-envs.json");
    }

    private synchronized void loadSavedLocalEnvironments() {
        localEnvs.clear();
        File f = envsRegistryFile();
        if (!f.isFile()) return;
        try {
            String raw = new String(Files.readAllBytes(f.toPath()), StandardCharsets.UTF_8);
            JSONArray arr = new JSONArray(raw);
            for (int i = 0; i < arr.length(); i++) {
                JSONObject o = arr.getJSONObject(i);
                String id = o.getString("env_id");
                String name = o.getString("display_name");
                int port = o.getInt("fixed_port");
                File base = new File(new File(getFilesDir(), "environments"), id);
                localEnvs.put(id, new LocalTavernService.EnvConfig(
                        id,
                        name,
                        port,
                        new File(base, "program"),
                        new File(base, "data"),
                        new File(base, "config.yaml")));
            }
        } catch (Exception ignored) {}
    }

    private synchronized void saveLocalEnvironments() {
        try {
            JSONArray arr = new JSONArray();
            for (LocalTavernService.EnvConfig cfg : localEnvs.values()) {
                JSONObject o = new JSONObject();
                o.put("env_id", cfg.envId);
                o.put("display_name", cfg.displayName);
                o.put("fixed_port", cfg.fixedPort);
                arr.put(o);
            }
            Files.write(envsRegistryFile().toPath(), arr.toString(2).getBytes(StandardCharsets.UTF_8));
        } catch (Exception ignored) {}
    }

    /**
     * Bridge exposed ONLY to mgmtWebView (never to tavernWebView).
     */
    private final class TavernAndroidBridge {
        @JavascriptInterface
        public boolean isSystemDark() {
            return (getResources().getConfiguration().uiMode & Configuration.UI_MODE_NIGHT_MASK)
                    == Configuration.UI_MODE_NIGHT_YES;
        }

        @JavascriptInterface
        public String callApi(String method, String path, String bodyJson) {
            try {
                if ("GET".equals(method) && "/api/v1/installer".equals(path)) {
                    return NativeCore.installStatus(installCache());
                }
                if ("POST".equals(method) && path.startsWith("/api/v1/environments/") && path.endsWith("/install")) {
                    String id = path.substring("/api/v1/environments/".length(), path.length() - "/install".length());
                    synchronized (MainActivity.this) {
                        LocalTavernService.EnvConfig cfg = localEnvs.get(id);
                        if (cfg == null) return errJson("NOT_FOUND", "环境不存在");
                        if (!canInstall(id)) return errJson("ENV_NOT_STOPPED", "请等待服务就绪并停止环境后再安装");
                        return NativeCore.installStock(id, cfg.programRoot.getPath(), installCache(), bodyJson, -1);
                    }
                }
                if ("GET".equals(method) && "/api/v1/environments".equals(path)) {
                    LocalTavernService.ServiceSnapshot snap = service != null ? service.getSnapshot() : null;
                    JSONObject envsObj = new JSONObject();
                    synchronized (MainActivity.this) {
                        for (LocalTavernService.EnvConfig cfg : localEnvs.values()) {
                            String st = "stopped";
                            String stage = null;
                            if (snap != null && cfg.envId.equals(snap.activeEnvId)) {
                                if (snap.state == LocalTavernService.State.RUNNING) st = "running";
                                else if (snap.state == LocalTavernService.State.STARTING) st = "starting";
                                else if (snap.state == LocalTavernService.State.STOPPING
                                        || snap.state == LocalTavernService.State.STOPPING_PREVIOUS) st = "stopping";
                                stage = snap.stageDetail;
                            } else if (snap != null && cfg.envId.equals(snap.targetEnvId)) {
                                if (snap.state == LocalTavernService.State.SWITCH_PRECHECK
                                        || snap.state == LocalTavernService.State.STARTING) st = "starting";
                                stage = snap.stageDetail;
                            }
                            JSONObject rec = new JSONObject();
                            rec.put("env_id", cfg.envId);
                            rec.put("display_name", cfg.displayName);
                            rec.put("fixed_port", cfg.fixedPort);
                            rec.put("local_hostname", cfg.localHostname());
                            rec.put("st_version", "1.19.1");
                            rec.put("build_number", 1);
                            rec.put("data_root", cfg.dataRoot.getPath());
                            rec.put("state", st);
                            rec.put("installed", new File(cfg.programRoot, "stock/server.js").isFile()
                                    || new File(cfg.programRoot, "server.js").isFile());
                            rec.put("lan_shared", false);
                            if (stage != null) rec.put("task_stage", stage);
                            if (snap != null && cfg.envId.equals(snap.lastFailedEnvId) && snap.errorMessage != null) {
                                rec.put("last_failure", new JSONObject()
                                        .put("stage", "local_service")
                                        .put("message", snap.errorMessage));
                            }
                            envsObj.put(cfg.envId, rec);
                        }
                    }
                    JSONObject data = new JSONObject();
                    data.put("core_version", NativeCore.coreVersion());
                    data.put("environments", envsObj);
                    return new JSONObject().put("ok", true).put("data", data).toString();
                }

                if ("POST".equals(method) && "/api/v1/environments".equals(path)) {
                    JSONObject req = new JSONObject(bodyJson == null ? "{}" : bodyJson);
                    String id = req.optString("env_id", "").trim();
                    String name = req.optString("display_name", "").trim();
                    int port = req.optInt("fixed_port", 28149);
                    if (!id.matches("[A-Za-z0-9][A-Za-z0-9-]{0,59}") || name.isEmpty() || port < 1024 || port > 65535) {
                        return errJson("INVALID_ARGUMENT", "请填写有效的环境 ID、显示名称与端口");
                    }
                    synchronized (MainActivity.this) {
                        if (localEnvs.containsKey(id)) {
                            return errJson("CONFLICT", "环境 ID 已存在");
                        }
                        File base = new File(new File(getFilesDir(), "environments"), id);
                        File prog = new File(base, "program");
                        File data = new File(base, "data");
                        prog.mkdirs();
                        data.mkdirs();
                        localEnvs.put(id, new LocalTavernService.EnvConfig(
                                id, name, port, prog, data, new File(base, "config.yaml")));
                        saveLocalEnvironments();
                    }
                    return new JSONObject().put("ok", true).toString();
                }

                if ("POST".equals(method) && path.startsWith("/api/v1/environments/") && path.endsWith("/start")) {
                    String id = path.substring("/api/v1/environments/".length(), path.length() - "/start".length());
                    LocalTavernService.EnvConfig cfg;
                    synchronized (MainActivity.this) {
                        cfg = localEnvs.get(id);
                    }
                    if (cfg == null) return errJson("NOT_FOUND", "环境不存在：" + id);
                    if (service == null) return errJson("IO_ERROR", "本机服务尚未就绪");
                    synchronized (MainActivity.this) {
                        if (NativeCore.installing(id)) return errJson("CONFLICT", "正在安装酒馆，请等待完成");
                        service.openOrSwitchTo(cfg, 15_000L);
                    }
                    return new JSONObject().put("ok", true).toString();
                }

                if ("POST".equals(method) && path.startsWith("/api/v1/environments/") && path.endsWith("/stop")) {
                    if (service != null) service.stopLocalEnvironment();
                    return new JSONObject().put("ok", true).toString();
                }

                if ("POST".equals(method) && path.startsWith("/api/v1/environments/") && path.endsWith("/delete")) {
                    String id = path.substring("/api/v1/environments/".length(), path.length() - "/delete".length());
                    LocalTavernService.ServiceSnapshot snap = service != null ? service.getSnapshot() : null;
                    if (snap != null && id.equals(snap.activeEnvId) && snap.state != LocalTavernService.State.STOPPED) {
                        return errJson("ENV_NOT_STOPPED", "删除环境前须先停止运行");
                    }
                    synchronized (MainActivity.this) {
                        if (NativeCore.installing(id)) return errJson("CONFLICT", "安装期间无法删除环境");
                        LocalTavernService.EnvConfig removed = localEnvs.remove(id);
                        if (removed == null) return errJson("NOT_FOUND", "环境不存在：" + id);
                        saveLocalEnvironments();
                        // Conservative: remove program directory only; keep data directory unless explicitly cleaned
                        deleteRecursiveQuiet(removed.programRoot);
                    }
                    return new JSONObject().put("ok", true).toString();
                }

                if ("GET".equals(method) && "/api/v1/faults".equals(path)) {
                    JSONObject data = new JSONObject().put("faults", new JSONArray());
                    return new JSONObject().put("ok", true).put("data", data).toString();
                }

                if ("POST".equals(method) && "/api/v1/shutdown".equals(path)) {
                    if (service != null) service.stopLocalEnvironment();
                    return new JSONObject().put("ok", true).toString();
                }

                return errJson("INVALID_ARGUMENT", "Android 本机端不支持该接口：" + method + " " + path);
            } catch (Exception e) {
                return errJson("INTERNAL_ERROR", e.getMessage());
            }
        }

        @JavascriptInterface
        public void openTavern(String envId, String origin) {
            runOnUiThread(() -> openTavernView("酒馆 · " + envId, origin));
        }

        @JavascriptInterface
        public void importOfflineBundle(String envId) {
            runOnUiThread(() -> {
                pendingImportEnvId = envId;
                Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT);
                intent.addCategory(Intent.CATEGORY_OPENABLE);
                intent.setType("application/zip");
                startActivityForResult(intent, REQ_IMPORT_BUNDLE);
            });
        }

        private void deleteRecursiveQuiet(File f) {
            if (f == null || !f.exists()) return;
            if (f.isDirectory()) {
                File[] children = f.listFiles();
                if (children != null) {
                    for (File c : children) deleteRecursiveQuiet(c);
                }
            }
            f.delete();
        }

        private String errJson(String code, String msg) {
            try {
                return new JSONObject()
                        .put("ok", false)
                        .put("error", new JSONObject().put("code", code).put("message", msg == null ? "" : msg))
                        .toString();
            } catch (Exception e) {
                return "{\"ok\":false}";
            }
        }
    }
}
