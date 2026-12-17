package org.tavernlauncher.app;

import android.app.Activity;
import android.os.Bundle;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;
import org.tavernlauncher.core.NativeCore;

/**
 * Minimal S02 product shell verifying NativeCore JNI loading and shared-core calls.
 * Full local service (S06) and UI (S07) are built on top of this shell.
 */
public final class MainActivity extends Activity {
    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);

        ScrollView scroll = new ScrollView(this);
        LinearLayout root = new LinearLayout(this);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setPadding(36, 72, 36, 36);

        TextView title = new TextView(this);
        title.setText("Tavern Launcher · 核心验证壳 (S02)");
        title.setTextSize(20f);
        root.addView(title);

        TextView body = new TextView(this);
        body.setPadding(0, 24, 0, 0);
        try {
            String ver = NativeCore.coreVersion();
            String okPath = NativeCore.checkRelativePath("我的酒馆/测试 角色/config.yaml");
            String badPath = NativeCore.checkRelativePath("../escape.txt");
            body.setText(
                    "Core Version:\n" + ver + "\n\n" +
                    "Valid Path (Chinese + Space):\n" + okPath + "\n\n" +
                    "Blocked Traversal Path:\n" + badPath
            );
        } catch (Throwable t) {
            body.setText("NativeCore load error: " + t);
        }
        root.addView(body);

        scroll.addView(root);
        setContentView(scroll);
    }
}
