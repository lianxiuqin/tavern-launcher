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
import android.provider.Settings;
import android.view.View;
import android.view.WindowInsets;
import android.webkit.CookieManager;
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
import java.security.SecureRandom;
import java.util.LinkedHashMap;
import java.util.Map;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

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
    private static final int REQ_QR_SCAN = 4103;

    private LocalTavernService service;
    private boolean bound;

    private WebView mgmtWebView;
    private LinearLayout tavernContainer;
    private TextView tavernHeaderTitle;
    private Button tavernReloadBtn;
    private Button tavernOpenBrowserBtn;
    private Button tavernStopLocalBtn;
    private WebView tavernWebView;

    private String loadedTavernOrigin;
    private boolean loadedTavernIsRemote;
    private AlertDialog timeoutDialog;
    private ValueCallback<Uri[]> pendingFileCallback;
    private String pendingImportEnvId;

    private final Map<String, LocalTavernService.EnvConfig> localEnvs = new LinkedHashMap<>();
    private final Map<String, JSONObject> remoteHosts = new LinkedHashMap<>();
    private JSONObject deviceIdentity;
    private final ExecutorService apiPool = Executors.newCachedThreadPool();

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
        loadSavedRemoteHosts();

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

        tavernReloadBtn = new Button(this);
        tavernReloadBtn.setText("刷新");
        tavernReloadBtn.setVisibility(View.GONE);
        tavernReloadBtn.setOnClickListener(v -> {
            if (tavernWebView != null) {
                tavernWebView.reload();
            }
        });
        bar.addView(tavernReloadBtn);

        tavernOpenBrowserBtn = new Button(this);
        tavernOpenBrowserBtn.setText("浏览器");
        tavernOpenBrowserBtn.setOnClickListener(v -> {
            if (loadedTavernOrigin != null && !loadedTavernOrigin.isEmpty()) {
                openInExternalBrowser(loadedTavernOrigin + "/");
            }
        });
        bar.addView(tavernOpenBrowserBtn);

        tavernStopLocalBtn = new Button(this);
        tavernStopLocalBtn.setText("停止本机");
        tavernStopLocalBtn.setOnClickListener(v -> {
            if (service != null) {
                service.stopLocalEnvironment();
            }
        });
        bar.addView(tavernStopLocalBtn);
        tavernContainer.addView(bar);

        tavernWebView = new WebView(this);
        WebSettings tws = tavernWebView.getSettings();
        tws.setJavaScriptEnabled(true);
        tws.setDomStorageEnabled(true);
        tws.setDatabaseEnabled(true);
        tws.setUseWideViewPort(true);
        tws.setLoadWithOverviewMode(true);
        tws.setMediaPlaybackRequiresUserGesture(false);
        tws.setMixedContentMode(WebSettings.MIXED_CONTENT_COMPATIBILITY_MODE);
        tws.setAllowFileAccess(false);
        tws.setAllowContentAccess(false);
        CookieManager cookieManager = CookieManager.getInstance();
        cookieManager.setAcceptCookie(true);
        cookieManager.setAcceptThirdPartyCookies(tavernWebView, true);
        tavernWebView.setWebViewClient(new WebViewClient() {
            private boolean isBlockedTavernUrl(String url) {
                if (url == null) return true;
                String lower = url.toLowerCase();
                return lower.equals(MGMT_ORIGIN)
                        || lower.startsWith(MGMT_ORIGIN + "/")
                        || lower.startsWith("file:")
                        || lower.startsWith("content:");
            }

            @Override
            public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest request) {
                String url = request.getUrl().toString();
                if (isBlockedTavernUrl(url)) {
                    return true;
                }
                if (!request.isForMainFrame()) {
                    return false;
                }
                if (loadedTavernOrigin != null
                        && (url.equals(loadedTavernOrigin) || url.startsWith(loadedTavernOrigin + "/"))) {
                    return false;
                }
                String lower = url.toLowerCase();
                if (lower.startsWith("http://") || lower.startsWith("https://")) {
                    openInExternalBrowser(url);
                    return true;
                }
                return true;
            }

            @Override
            public WebResourceResponse shouldInterceptRequest(WebView view, WebResourceRequest request) {
                String url = request.getUrl().toString();
                if (isBlockedTavernUrl(url)) {
                    return new WebResourceResponse("text/plain", "utf-8", new ByteArrayInputStream(new byte[0]));
                }
                // Allow same-origin ST requests, srcdoc/blob/data iframes, and external HTTPS/HTTP
                // CDN assets required by SillyTavern extensions such as JS-Slash-Runner.
                return null;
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
        } else if (requestCode == REQ_QR_SCAN) {
            if (resultCode == RESULT_OK && data != null) {
                String payload = data.getStringExtra(QrScanActivity.EXTRA_QR_PAYLOAD);
                if (payload != null && !payload.trim().isEmpty() && mgmtWebView != null) {
                    mgmtWebView.evaluateJavascript(
                            "window.__tlOnQrScanned && window.__tlOnQrScanned(" + JSONObject.quote(payload.trim()) + ")",
                            null);
                }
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
        apiPool.shutdownNow();
        // NOTE: Unbinding/destroying Activity intentionally does NOT stop LocalTavernService!
        super.onDestroy();
    }

    private void showManagementView() {
        tavernContainer.setVisibility(View.GONE);
        mgmtWebView.setVisibility(View.VISIBLE);
        mgmtWebView.evaluateJavascript("if(document.getElementById('btnRefresh'))document.getElementById('btnRefresh').click();", null);
    }

    private void openTavernView(String title, String origin, boolean isRemote) {
        loadedTavernIsRemote = isRemote;
        tavernHeaderTitle.setText(title);
        if (tavernReloadBtn != null) {
            tavernReloadBtn.setVisibility(isRemote ? View.VISIBLE : View.GONE);
        }
        if (tavernStopLocalBtn != null) {
            tavernStopLocalBtn.setVisibility(isRemote ? View.GONE : View.VISIBLE);
        }
        mgmtWebView.setVisibility(View.GONE);
        tavernContainer.setVisibility(View.VISIBLE);
        if (!origin.equals(loadedTavernOrigin)) {
            loadedTavernOrigin = origin;
            tavernWebView.loadUrl(origin + "/");
        }
    }

    private void openInExternalBrowser(String url) {
        if (url == null) return;
        String trimmed = url.trim();
        String lower = trimmed.toLowerCase();
        if ((!lower.startsWith("http://") && !lower.startsWith("https://"))
                || lower.equals(MGMT_ORIGIN)
                || lower.startsWith(MGMT_ORIGIN + "/")) {
            return;
        }
        try {
            Intent intent = new Intent(Intent.ACTION_VIEW, Uri.parse(trimmed));
            intent.addCategory(Intent.CATEGORY_BROWSABLE);
            startActivity(intent);
        } catch (Exception e) {
            Toast.makeText(this, "未找到可用的系统浏览器，请安装 Chrome 或 Edge", Toast.LENGTH_LONG).show();
        }
    }

    @Override
    public void onStateChanged(LocalTavernService.ServiceSnapshot snap) {
        if (snap.state == LocalTavernService.State.SWITCH_TIMEOUT_PROMPT) {
            showTimeoutPrompt(snap);
        }
        if (snap.state == LocalTavernService.State.STOPPED && !loadedTavernIsRemote
                && loadedTavernOrigin != null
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

    private File remoteHostsFile() {
        return new File(getFilesDir(), "remote-hosts.json");
    }

    private File deviceIdentityFile() {
        return new File(getFilesDir(), "device-identity.json");
    }

    private synchronized JSONObject ensureDeviceIdentity() throws Exception {
        if (deviceIdentity != null) {
            return deviceIdentity;
        }
        File f = deviceIdentityFile();
        if (f.isFile()) {
            try {
                JSONObject loaded = new JSONObject(
                        new String(Files.readAllBytes(f.toPath()), StandardCharsets.UTF_8));
                if (!loaded.optString("device_id", "").isEmpty()
                        && !loaded.optString("secret_key_base64", "").isEmpty()
                        && !loaded.optString("machine_fingerprint", "").isEmpty()) {
                    deviceIdentity = loaded;
                    return deviceIdentity;
                }
            } catch (Exception ignored) {
            }
        }
        JSONObject genResp = new JSONObject(NativeCore.generateDeviceIdentity());
        JSONObject idData = genResp.getJSONObject("data");
        byte[] saltBytes = new byte[16];
        new SecureRandom().nextBytes(saltBytes);
        StringBuilder saltHex = new StringBuilder();
        for (byte b : saltBytes) {
            saltHex.append(String.format("%02x", b & 0xFF));
        }
        String androidId = Settings.Secure.getString(getContentResolver(), Settings.Secure.ANDROID_ID);
        if (androidId == null) androidId = "";
        String mfr = Build.MANUFACTURER == null ? "" : Build.MANUFACTURER;
        String model = Build.MODEL == null ? "" : Build.MODEL;
        String dev = Build.DEVICE == null ? "" : Build.DEVICE;
        String hw = Build.HARDWARE == null ? "" : Build.HARDWARE;
        String machineFp = NativeCore.computeMachineFingerprint(
                androidId, mfr, model, dev, hw, saltHex.toString());
        String brand = Build.BRAND == null ? "" : Build.BRAND.trim();
        String niceName = model.toLowerCase().startsWith(brand.toLowerCase())
                ? model.trim()
                : (brand + " " + model).trim();
        if (niceName.isEmpty()) niceName = "Android 手机";

        JSONObject obj = new JSONObject();
        obj.put("device_id", idData.getString("device_id"));
        obj.put("device_name", niceName);
        obj.put("public_key_base64", idData.getString("public_key_base64"));
        obj.put("secret_key_base64", idData.getString("secret_key_base64"));
        obj.put("fingerprint", idData.getString("fingerprint"));
        obj.put("local_salt", saltHex.toString());
        obj.put("machine_fingerprint", machineFp);
        Files.write(f.toPath(), obj.toString(2).getBytes(StandardCharsets.UTF_8));
        deviceIdentity = obj;
        return deviceIdentity;
    }

    private JSONObject deviceSummary(JSONObject id) throws Exception {
        String mfp = id.optString("machine_fingerprint", "");
        return new JSONObject()
                .put("device_id", id.optString("device_id", ""))
                .put("device_name", id.optString("device_name", "Android 手机"))
                .put("fingerprint", id.optString("fingerprint", ""))
                .put("machine_fingerprint_short", mfp.length() > 16 ? mfp.substring(0, 16) : mfp);
    }

    private synchronized void loadSavedRemoteHosts() {
        remoteHosts.clear();
        File f = remoteHostsFile();
        if (!f.isFile()) return;
        try {
            String raw = new String(Files.readAllBytes(f.toPath()), StandardCharsets.UTF_8);
            JSONArray arr = new JSONArray(raw);
            for (int i = 0; i < arr.length(); i++) {
                JSONObject o = arr.getJSONObject(i);
                String hid = o.optString("host_id", "");
                if (!hid.isEmpty()) {
                    remoteHosts.put(hid, o);
                }
            }
        } catch (Exception ignored) {
        }
    }

    private synchronized void saveRemoteHosts() {
        try {
            JSONArray arr = new JSONArray();
            for (JSONObject h : remoteHosts.values()) {
                arr.put(h);
            }
            Files.write(remoteHostsFile().toPath(), arr.toString(2).getBytes(StandardCharsets.UTF_8));
        } catch (Exception ignored) {
        }
    }

    private synchronized JSONArray snapshotRemoteHosts() {
        JSONArray arr = new JSONArray();
        for (JSONObject h : remoteHosts.values()) {
            try {
                arr.put(new JSONObject(h.toString()));
            } catch (Exception ignored) {
            }
        }
        return arr;
    }

    private JSONObject refreshSingleHost(JSONObject host, JSONObject dev) {
        try {
            JSONObject copy = new JSONObject(host.toString());
            String pub = copy.optString("pinned_public_key_base64", "");
            JSONArray cand = copy.optJSONArray("candidate_addrs");
            if (cand == null) cand = new JSONArray();
            String selected = copy.optString("selected_addr", "");
            if (!selected.isEmpty()) {
                boolean hasSel = false;
                for (int i = 0; i < cand.length(); i++) {
                    if (selected.equals(cand.optString(i))) {
                        hasSel = true;
                        break;
                    }
                }
                if (!hasSel) cand.put(selected);
            }
            JSONObject probeResp = new JSONObject(NativeCore.probeHostCandidates(cand.toString(), pub));
            JSONArray found = probeResp.optJSONArray("data");
            JSONArray reachable = new JSONArray();
            boolean selectedAlive = false;
            if (found != null) {
                for (int i = 0; i < found.length(); i++) {
                    JSONObject item = found.getJSONObject(i);
                    String a = item.optString("addr", "");
                    if (!a.isEmpty()) {
                        reachable.put(a);
                        if (a.equals(selected)) selectedAlive = true;
                        String hn = item.optString("host_name", "");
                        if (!hn.isEmpty()) copy.put("host_name", hn);
                    }
                }
            }
            copy.put("reachable_addrs", reachable);
            boolean online = reachable.length() > 0;
            copy.put("online", online);
            if (online) {
                if (!selectedAlive) {
                    selected = reachable.getString(0);
                    copy.put("selected_addr", selected);
                }
                JSONObject stResp = new JSONObject(NativeCore.queryPairingStatus(
                        selected,
                        pub,
                        dev.getString("device_id"),
                        dev.getString("machine_fingerprint")));
                if (stResp.optBoolean("ok")) {
                    JSONObject sd = stResp.getJSONObject("data");
                    String st = sd.optString("status", copy.optString("status", "not_paired"));
                    copy.put("status", st);
                    if (!sd.isNull("role")) {
                        copy.put("role", sd.optString("role", ""));
                    } else if (!"paired".equals(st)) {
                        copy.put("role", "");
                    }
                    String hn = sd.optString("host_name", "");
                    if (!hn.isEmpty()) copy.put("host_name", hn);
                }
            }
            return copy;
        } catch (Exception e) {
            return host;
        }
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
        public void callApiAsync(final int callbackId, final String method, final String path, final String bodyJson) {
            apiPool.execute(() -> {
                final String result = callApi(method, path, bodyJson);
                runOnUiThread(() -> {
                    if (mgmtWebView != null) {
                        mgmtWebView.evaluateJavascript(
                                "window.__tlResolveApi && window.__tlResolveApi(" + callbackId + "," + JSONObject.quote(result) + ")",
                                null);
                    }
                });
            });
        }

        @JavascriptInterface
        public void startQrScan() {
            runOnUiThread(() -> {
                Intent intent = new Intent(MainActivity.this, QrScanActivity.class);
                startActivityForResult(intent, REQ_QR_SCAN);
            });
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

                // === Remote Desktop Pairing & Route Proxy APIs ===
                if ("GET".equals(method) && "/api/v1/remote/hosts".equals(path)) {
                    JSONObject dev = ensureDeviceIdentity();
                    JSONObject data = new JSONObject()
                            .put("device", deviceSummary(dev))
                            .put("hosts", snapshotRemoteHosts());
                    return new JSONObject().put("ok", true).put("data", data).toString();
                }

                if ("POST".equals(method) && "/api/v1/remote/hosts/refresh".equals(path)) {
                    JSONObject dev = ensureDeviceIdentity();
                    JSONArray current = snapshotRemoteHosts();
                    JSONArray updated = new JSONArray();
                    for (int i = 0; i < current.length(); i++) {
                        JSONObject fresh = refreshSingleHost(current.getJSONObject(i), dev);
                        synchronized (MainActivity.this) {
                            String hid = fresh.optString("host_id", "");
                            if (remoteHosts.containsKey(hid)) {
                                remoteHosts.put(hid, fresh);
                            }
                        }
                        updated.put(fresh);
                    }
                    saveRemoteHosts();
                    JSONObject data = new JSONObject()
                            .put("device", deviceSummary(dev))
                            .put("hosts", updated);
                    return new JSONObject().put("ok", true).put("data", data).toString();
                }

                if ("POST".equals(method) && "/api/v1/remote/pair".equals(path)) {
                    JSONObject req = new JSONObject(bodyJson == null ? "{}" : bodyJson);
                    String payload = req.optString("payload", "").trim();
                    if (payload.isEmpty()) {
                        return errJson("INVALID_ARGUMENT", "配对二维码内容为空");
                    }
                    JSONObject dev = ensureDeviceIdentity();
                    String raw = NativeCore.submitQrPairing(
                            payload,
                            dev.getString("device_id"),
                            dev.getString("device_name"),
                            dev.getString("secret_key_base64"),
                            dev.getString("machine_fingerprint"));
                    JSONObject resp = new JSONObject(raw);
                    if (!resp.optBoolean("ok")) {
                        return raw;
                    }
                    JSONObject d = resp.getJSONObject("data");
                    String hid = d.getString("host_id");
                    JSONObject hostRec = new JSONObject();
                    hostRec.put("host_id", hid);
                    hostRec.put("host_name", d.optString("host_name", "Windows 电脑"));
                    hostRec.put("pinned_public_key_base64", d.getString("host_public_key_base64"));
                    hostRec.put("host_fingerprint", d.optString("host_fingerprint", ""));
                    hostRec.put("selected_addr", d.getString("selected_addr"));
                    hostRec.put("reachable_addrs", d.optJSONArray("reachable_addrs"));
                    hostRec.put("candidate_addrs", d.optJSONArray("candidate_addrs"));
                    hostRec.put("status", "pending");
                    hostRec.put("online", true);
                    hostRec.put("role", "");
                    synchronized (MainActivity.this) {
                        remoteHosts.put(hid, hostRec);
                    }
                    saveRemoteHosts();
                    return new JSONObject().put("ok", true).put("data", hostRec).toString();
                }

                if (path.startsWith("/api/v1/remote/hosts/")) {
                    String rest = path.substring("/api/v1/remote/hosts/".length());
                    String[] segs = rest.split("/");
                    if (segs.length >= 2) {
                        String hid = segs[0];
                        JSONObject host;
                        synchronized (MainActivity.this) {
                            JSONObject rawHost = remoteHosts.get(hid);
                            host = rawHost != null ? new JSONObject(rawHost.toString()) : null;
                        }
                        if (host == null) {
                            return errJson("NOT_FOUND", "找不到已保存的电脑记录");
                        }
                        if ("POST".equals(method) && segs.length == 2 && "delete".equals(segs[1])) {
                            synchronized (MainActivity.this) {
                                remoteHosts.remove(hid);
                            }
                            saveRemoteHosts();
                            return new JSONObject().put("ok", true).toString();
                        }
                        if ("POST".equals(method) && segs.length == 2 && "select-addr".equals(segs[1])) {
                            JSONObject req = new JSONObject(bodyJson == null ? "{}" : bodyJson);
                            String addr = req.optString("addr", "").trim();
                            if (addr.isEmpty()) return errJson("INVALID_ARGUMENT", "地址不能为空");
                            host.put("selected_addr", addr);
                            synchronized (MainActivity.this) {
                                remoteHosts.put(hid, host);
                            }
                            saveRemoteHosts();
                            return new JSONObject().put("ok", true).put("data", host).toString();
                        }
                        JSONObject dev = ensureDeviceIdentity();
                        if ("GET".equals(method) && segs.length == 2 && "environments".equals(segs[1])) {
                            JSONObject fresh = refreshSingleHost(host, dev);
                            synchronized (MainActivity.this) {
                                if (remoteHosts.containsKey(hid)) remoteHosts.put(hid, fresh);
                            }
                            saveRemoteHosts();
                            if (!fresh.optBoolean("online")) {
                                return errJson("IO_ERROR", "电脑当前离线或不在同一热点/局域网，请检查网络连接");
                            }
                            if (!"paired".equals(fresh.optString("status"))) {
                                String st = fresh.optString("status");
                                if ("pending".equals(st)) {
                                    return errJson("PERMISSION_DENIED", "电脑端尚未点击同意配对，请在电脑上确认");
                                }
                                return errJson("DEVICE_REVOKED", "该电脑已撤销或未完成配对，请重新扫码");
                            }
                            String raw = NativeCore.fetchRemoteEnvironments(
                                    fresh.getString("selected_addr"),
                                    fresh.getString("pinned_public_key_base64"),
                                    dev.getString("device_id"),
                                    dev.getString("secret_key_base64"),
                                    dev.getString("machine_fingerprint"));
                            JSONObject envResp = new JSONObject(raw);
                            if (!envResp.optBoolean("ok")) return raw;
                            JSONObject ed = envResp.getJSONObject("data");
                            ed.put("host", fresh);
                            return new JSONObject().put("ok", true).put("data", ed).toString();
                        }
                        if ("POST".equals(method) && segs.length == 4 && "environments".equals(segs[1])) {
                            String envId = segs[2];
                            String action = segs[3];
                            if ("start".equals(action) || "stop".equals(action)) {
                                return NativeCore.controlRemoteEnvironment(
                                        host.getString("selected_addr"),
                                        host.getString("pinned_public_key_base64"),
                                        dev.getString("device_id"),
                                        dev.getString("secret_key_base64"),
                                        dev.getString("machine_fingerprint"),
                                        envId,
                                        action);
                            }
                            if ("route".equals(action)) {
                                JSONObject routeReq = new JSONObject()
                                        .put("host_id", hid)
                                        .put("addr", host.getString("selected_addr"))
                                        .put("host_public_key_base64", host.getString("pinned_public_key_base64"))
                                        .put("env_id", envId)
                                        .put("device_id", dev.getString("device_id"))
                                        .put("device_secret_base64", dev.getString("secret_key_base64"))
                                        .put("machine_fingerprint", dev.getString("machine_fingerprint"));
                                return NativeCore.registerRemoteRoute(routeReq.toString());
                            }
                        }
                    }
                }

                return errJson("INVALID_ARGUMENT", "Android 本机端不支持该接口：" + method + " " + path);
            } catch (Exception e) {
                return errJson("INTERNAL_ERROR", e.getMessage());
            }
        }

        @JavascriptInterface
        public void openTavern(String envId, String origin) {
            runOnUiThread(() -> openTavernView("酒馆 · " + envId, origin, false));
        }

        @JavascriptInterface
        public void openRemoteTavern(String title, String origin) {
            runOnUiThread(() -> openTavernView(title, origin, true));
        }

        @JavascriptInterface
        public void openExternalBrowser(String url) {
            runOnUiThread(() -> openInExternalBrowser(url));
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
