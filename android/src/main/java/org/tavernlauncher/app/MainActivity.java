package org.tavernlauncher.app;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.ServiceConnection;
import android.os.Bundle;
import android.os.IBinder;
import android.view.View;
import android.webkit.WebResourceRequest;
import android.webkit.WebResourceResponse;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.TextView;

import org.tavernlauncher.core.NativeCore;

import java.io.ByteArrayInputStream;

/**
 * Tavern Launcher Android shell Activity (S06 foundation for S07 GUI).
 *
 * Binds to LocalTavernService so Activity recreation never kills or duplicates
 * the local ST process. Displays real service state, switch-timeout confirmation
 * dialog, and isolated per-environment WebView.
 */
public final class MainActivity extends Activity implements LocalTavernService.Listener {
    private LocalTavernService service;
    private boolean bound;
    private TextView statusView;
    private WebView webView;
    private String loadedOrigin;
    private AlertDialog timeoutDialog;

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

        LinearLayout root = new LinearLayout(this);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setPadding(24, 56, 24, 16);

        TextView header = new TextView(this);
        header.setText("Tavern Launcher · 本机与远程酒馆管理器");
        header.setTextSize(18f);
        root.addView(header);

        statusView = new TextView(this);
        statusView.setPadding(0, 12, 0, 12);
        try {
            statusView.setText("核心版本：" + NativeCore.coreVersion());
        } catch (Throwable t) {
            statusView.setText("核心加载失败：" + t.getMessage());
        }
        root.addView(statusView);

        LinearLayout actions = new LinearLayout(this);
        actions.setOrientation(LinearLayout.HORIZONTAL);
        Button stopBtn = new Button(this);
        stopBtn.setText("停止本机环境");
        stopBtn.setOnClickListener(v -> {
            if (service != null) {
                service.stopLocalEnvironment();
            }
        });
        actions.addView(stopBtn);
        root.addView(actions);

        webView = new WebView(this);
        webView.setVisibility(View.GONE);
        WebSettings ws = webView.getSettings();
        ws.setJavaScriptEnabled(true);
        ws.setDomStorageEnabled(true);
        ws.setAllowFileAccess(false);
        ws.setAllowContentAccess(false);
        webView.setWebViewClient(new WebViewClient() {
            @Override
            public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest request) {
                String url = request.getUrl().toString();
                return loadedOrigin == null || !url.startsWith(loadedOrigin + "/");
            }

            @Override
            public WebResourceResponse shouldInterceptRequest(WebView view, WebResourceRequest request) {
                String url = request.getUrl().toString();
                if (loadedOrigin != null && url.startsWith(loadedOrigin + "/")) {
                    return null;
                }
                return new WebResourceResponse("text/plain", "utf-8", new ByteArrayInputStream(new byte[0]));
            }
        });
        root.addView(webView, new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, 0, 1f));

        setContentView(root);

        Intent svcIntent = new Intent(this, LocalTavernService.class);
        startService(svcIntent);
        bindService(svcIntent, conn, Context.BIND_AUTO_CREATE);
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

    @Override
    public void onStateChanged(LocalTavernService.ServiceSnapshot snap) {
        StringBuilder sb = new StringBuilder();
        sb.append("状态：").append(snap.state.name());
        if (snap.activeDisplayName != null) {
            sb.append(" · 当前：").append(snap.activeDisplayName);
        }
        if (snap.stageDetail != null) {
            sb.append("\n").append(snap.stageDetail);
        }
        if (snap.errorMessage != null) {
            sb.append("\n错误：").append(snap.errorMessage);
        }
        statusView.setText(sb.toString());

        if (snap.state == LocalTavernService.State.RUNNING && snap.origin != null) {
            webView.setVisibility(View.VISIBLE);
            if (!snap.origin.equals(loadedOrigin)) {
                loadedOrigin = snap.origin;
                webView.loadUrl(loadedOrigin + "/");
            }
        } else if (snap.state == LocalTavernService.State.STOPPED) {
            loadedOrigin = null;
            webView.setVisibility(View.GONE);
        }

        if (snap.state == LocalTavernService.State.SWITCH_TIMEOUT_PROMPT) {
            showTimeoutPrompt(snap);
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
}
