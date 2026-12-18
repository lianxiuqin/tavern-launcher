package org.tavernlauncher.app;

import android.Manifest;
import android.app.Activity;
import android.app.AlertDialog;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.ImageFormat;
import android.graphics.Insets;
import android.graphics.Matrix;
import android.graphics.Paint;
import android.graphics.RectF;
import android.graphics.SurfaceTexture;
import android.hardware.camera2.CameraCaptureSession;
import android.hardware.camera2.CameraCharacteristics;
import android.hardware.camera2.CameraDevice;
import android.hardware.camera2.CameraManager;
import android.hardware.camera2.CaptureRequest;
import android.hardware.camera2.params.StreamConfigurationMap;
import android.media.Image;
import android.media.ImageReader;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.HandlerThread;
import android.util.Size;
import android.view.Gravity;
import android.view.Surface;
import android.view.TextureView;
import android.view.View;
import android.view.WindowInsets;
import android.widget.Button;
import android.widget.EditText;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.TextView;
import android.widget.Toast;

import org.tavernlauncher.core.NativeCore;

import java.io.InputStream;
import java.nio.ByteBuffer;
import java.util.Arrays;
import java.util.HashSet;
import java.util.Set;
import java.util.concurrent.atomic.AtomicBoolean;

/**
 * Native Android Camera2 QR scanner (zero third-party Java dependencies).
 * Streams Y-plane luma frames to Rust NativeCore.decodeQrLuma (rqrr) and provides
 * gallery image decoding and manual pairing-code paste fallbacks.
 */
public final class QrScanActivity extends Activity {
    public static final String EXTRA_QR_PAYLOAD = "qr_payload";
    private static final int REQ_CAMERA_PERM = 5101;
    private static final int REQ_PICK_IMAGE = 5102;

    private TextureView textureView;
    private TextView statusLabel;

    private HandlerThread bgThread;
    private Handler bgHandler;
    private CameraDevice cameraDevice;
    private CameraCaptureSession captureSession;
    private ImageReader imageReader;
    private Size previewSize = new Size(1280, 720);
    private int sensorOrientation = 90;
    private final AtomicBoolean finished = new AtomicBoolean(false);
    private volatile long lastDecodeMs = 0L;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);

        FrameLayout root = new FrameLayout(this);
        root.setBackgroundColor(0xFF101010);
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

        textureView = new TextureView(this);
        root.addView(textureView, new FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT, FrameLayout.LayoutParams.MATCH_PARENT));

        View reticle = new ReticleView(this);
        root.addView(reticle, new FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT, FrameLayout.LayoutParams.MATCH_PARENT));

        LinearLayout topBar = new LinearLayout(this);
        topBar.setOrientation(LinearLayout.HORIZONTAL);
        topBar.setGravity(Gravity.CENTER_VERTICAL);
        topBar.setBackgroundColor(0xAA141311);
        topBar.setPadding(20, 20, 20, 20);

        Button backBtn = new Button(this);
        backBtn.setText("← 返回");
        backBtn.setOnClickListener(v -> finish());
        topBar.addView(backBtn);

        TextView title = new TextView(this);
        title.setText("扫描电脑配对二维码");
        title.setTextColor(Color.WHITE);
        title.setTextSize(17f);
        title.setPadding(24, 0, 16, 0);
        topBar.addView(title);

        root.addView(topBar, new FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.WRAP_CONTENT,
                Gravity.TOP));

        LinearLayout bottomBox = new LinearLayout(this);
        bottomBox.setOrientation(LinearLayout.VERTICAL);
        bottomBox.setGravity(Gravity.CENTER_HORIZONTAL);
        bottomBox.setBackgroundColor(0xCC141311);
        bottomBox.setPadding(24, 20, 24, 28);

        statusLabel = new TextView(this);
        statusLabel.setText("请将电脑端显示的配对二维码置于取景框内");
        statusLabel.setTextColor(0xFFF7F2E9);
        statusLabel.setTextSize(14f);
        statusLabel.setGravity(Gravity.CENTER);
        statusLabel.setPadding(0, 0, 0, 16);
        bottomBox.addView(statusLabel);

        LinearLayout actions = new LinearLayout(this);
        actions.setOrientation(LinearLayout.HORIZONTAL);
        actions.setGravity(Gravity.CENTER);

        Button galleryBtn = new Button(this);
        galleryBtn.setText("从相册选图");
        galleryBtn.setOnClickListener(v -> {
            Intent pick = new Intent(Intent.ACTION_OPEN_DOCUMENT);
            pick.addCategory(Intent.CATEGORY_OPENABLE);
            pick.setType("image/*");
            startActivityForResult(pick, REQ_PICK_IMAGE);
        });
        actions.addView(galleryBtn);

        Button manualBtn = new Button(this);
        manualBtn.setText("粘贴配对码");
        manualBtn.setOnClickListener(v -> showManualPasteDialog());
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT, LinearLayout.LayoutParams.WRAP_CONTENT);
        lp.leftMargin = 20;
        actions.addView(manualBtn, lp);

        bottomBox.addView(actions);
        root.addView(bottomBox, new FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.WRAP_CONTENT,
                Gravity.BOTTOM));

        setContentView(root);
    }

    @Override
    protected void onResume() {
        super.onResume();
        startBgThread();
        if (checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED) {
            setupTextureAndOpen();
        } else {
            statusLabel.setText("需要相机权限扫码（也可使用下方“从相册选图”或“粘贴配对码”）");
            requestPermissions(new String[]{Manifest.permission.CAMERA}, REQ_CAMERA_PERM);
        }
    }

    @Override
    protected void onPause() {
        closeCamera();
        stopBgThread();
        super.onPause();
    }

    @Override
    public void onRequestPermissionsResult(int requestCode, String[] permissions, int[] grantResults) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults);
        if (requestCode == REQ_CAMERA_PERM) {
            if (grantResults.length > 0 && grantResults[0] == PackageManager.PERMISSION_GRANTED) {
                statusLabel.setText("请将电脑端显示的配对二维码置于取景框内");
                setupTextureAndOpen();
            } else {
                statusLabel.setText("未授予相机权限，可使用下方“从相册选图”或“粘贴配对码”完成配对");
            }
        }
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        if (requestCode == REQ_PICK_IMAGE && resultCode == RESULT_OK && data != null && data.getData() != null) {
            decodeGalleryImage(data.getData());
        }
    }

    private void showManualPasteDialog() {
        final EditText input = new EditText(this);
        input.setHint("粘贴电脑端复制的配对码文本");
        input.setMinLines(3);
        input.setMaxLines(6);
        new AlertDialog.Builder(this)
                .setTitle("手动输入配对码")
                .setView(input)
                .setNegativeButton("取消", null)
                .setPositiveButton("确定", (d, w) -> {
                    String text = input.getText().toString().trim();
                    if (!text.isEmpty()) {
                        deliverResult(text);
                    }
                })
                .show();
    }

    private void decodeGalleryImage(final Uri uri) {
        statusLabel.setText("正在识别所选图片中的二维码…");
        new Thread(() -> {
            try {
                BitmapFactory.Options bounds = new BitmapFactory.Options();
                bounds.inJustDecodeBounds = true;
                try (InputStream is = getContentResolver().openInputStream(uri)) {
                    BitmapFactory.decodeStream(is, null, bounds);
                }
                int maxSide = Math.max(bounds.outWidth, bounds.outHeight);
                int sample = 1;
                while (maxSide / sample > 1200) {
                    sample *= 2;
                }
                BitmapFactory.Options opts = new BitmapFactory.Options();
                opts.inSampleSize = sample;
                Bitmap bmp;
                try (InputStream is = getContentResolver().openInputStream(uri)) {
                    bmp = BitmapFactory.decodeStream(is, null, opts);
                }
                if (bmp == null) {
                    runOnUiThread(() -> Toast.makeText(this, "无法读取所选图片", Toast.LENGTH_SHORT).show());
                    return;
                }
                int w = bmp.getWidth();
                int h = bmp.getHeight();
                int[] pixels = new int[w * h];
                bmp.getPixels(pixels, 0, w, 0, 0, w, h);
                bmp.recycle();
                byte[] luma = new byte[w * h];
                for (int i = 0; i < pixels.length; i++) {
                    int p = pixels[i];
                    int r = (p >> 16) & 0xFF;
                    int g = (p >> 8) & 0xFF;
                    int b = p & 0xFF;
                    luma[i] = (byte) ((77 * r + 150 * g + 29 * b) >> 8);
                }
                String decoded = NativeCore.decodeQrLuma(luma, w, h);
                if (decoded != null && !decoded.isEmpty()) {
                    deliverResult(decoded);
                } else {
                    runOnUiThread(() -> {
                        statusLabel.setText("未在图片中识别到二维码，请换一张清晰截图或手动粘贴");
                        Toast.makeText(this, "未识别到二维码", Toast.LENGTH_SHORT).show();
                    });
                }
            } catch (Exception e) {
                runOnUiThread(() -> Toast.makeText(this, "识别图片失败：" + e.getMessage(), Toast.LENGTH_SHORT).show());
            }
        }, "qr-gallery").start();
    }

    private void deliverResult(final String payload) {
        if (!finished.compareAndSet(false, true)) {
            return;
        }
        runOnUiThread(() -> {
            Intent res = new Intent();
            res.putExtra(EXTRA_QR_PAYLOAD, payload);
            setResult(RESULT_OK, res);
            finish();
        });
    }

    private void startBgThread() {
        if (bgThread != null) return;
        bgThread = new HandlerThread("camera2-qr");
        bgThread.start();
        bgHandler = new Handler(bgThread.getLooper());
    }

    private void stopBgThread() {
        if (bgThread == null) return;
        bgThread.quitSafely();
        try {
            bgThread.join(1000);
        } catch (InterruptedException ignored) {
        }
        bgThread = null;
        bgHandler = null;
    }

    private void setupTextureAndOpen() {
        if (textureView.isAvailable()) {
            openCamera();
        } else {
            textureView.setSurfaceTextureListener(new TextureView.SurfaceTextureListener() {
                @Override
                public void onSurfaceTextureAvailable(SurfaceTexture surface, int width, int height) {
                    openCamera();
                }

                @Override
                public void onSurfaceTextureSizeChanged(SurfaceTexture surface, int width, int height) {
                    configureTransform(width, height);
                }

                @Override
                public boolean onSurfaceTextureDestroyed(SurfaceTexture surface) {
                    return true;
                }

                @Override
                public void onSurfaceTextureUpdated(SurfaceTexture surface) {
                }
            });
        }
    }

    private void openCamera() {
        if (cameraDevice != null || finished.get()) return;
        try {
            CameraManager cm = (CameraManager) getSystemService(Context.CAMERA_SERVICE);
            if (cm == null) return;
            String chosenId = null;
            CameraCharacteristics chosenChars = null;
            for (String id : cm.getCameraIdList()) {
                CameraCharacteristics cc = cm.getCameraCharacteristics(id);
                Integer facing = cc.get(CameraCharacteristics.LENS_FACING);
                if (facing != null && facing == CameraCharacteristics.LENS_FACING_BACK) {
                    chosenId = id;
                    chosenChars = cc;
                    break;
                }
            }
            if (chosenId == null) {
                String[] ids = cm.getCameraIdList();
                if (ids.length == 0) {
                    runOnUiThread(() -> statusLabel.setText("未检测到可用摄像头，请使用“从相册选图”或“粘贴配对码”"));
                    return;
                }
                chosenId = ids[0];
                chosenChars = cm.getCameraCharacteristics(chosenId);
            }
            Integer orient = chosenChars.get(CameraCharacteristics.SENSOR_ORIENTATION);
            sensorOrientation = orient != null ? orient : 90;
            previewSize = pickBestSize(chosenChars, textureView.getWidth(), textureView.getHeight());
            configureTransform(textureView.getWidth(), textureView.getHeight());
            if (checkSelfPermission(Manifest.permission.CAMERA) != PackageManager.PERMISSION_GRANTED) {
                return;
            }
            imageReader = ImageReader.newInstance(
                    previewSize.getWidth(), previewSize.getHeight(), ImageFormat.YUV_420_888, 2);
            imageReader.setOnImageAvailableListener(this::onFrameAvailable, bgHandler);

            cm.openCamera(chosenId, new CameraDevice.StateCallback() {
                @Override
                public void onOpened(CameraDevice camera) {
                    cameraDevice = camera;
                    startPreviewSession();
                }

                @Override
                public void onDisconnected(CameraDevice camera) {
                    camera.close();
                    cameraDevice = null;
                }

                @Override
                public void onError(CameraDevice camera, int error) {
                    camera.close();
                    cameraDevice = null;
                    runOnUiThread(() -> statusLabel.setText("打开摄像头失败，请改用相册选图或粘贴配对码"));
                }
            }, bgHandler);
        } catch (Exception e) {
            runOnUiThread(() -> statusLabel.setText("初始化相机失败：" + e.getMessage()));
        }
    }

    private Size pickBestSize(CameraCharacteristics cc, int viewWidth, int viewHeight) {
        StreamConfigurationMap map = cc.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP);
        if (map == null) return new Size(1280, 720);
        Size[] yuvSizes = map.getOutputSizes(ImageFormat.YUV_420_888);
        if (yuvSizes == null || yuvSizes.length == 0) return new Size(1280, 720);

        Size[] previewSizes = map.getOutputSizes(SurfaceTexture.class);
        Set<String> previewSet = new HashSet<>();
        if (previewSizes != null) {
            for (Size ps : previewSizes) {
                previewSet.add(ps.getWidth() + "x" + ps.getHeight());
            }
        }

        // Compute desired sensor-space aspect ratio (landscape width / height) matching TextureView
        float targetRatio = 16f / 9f;
        if (viewWidth > 0 && viewHeight > 0) {
            boolean swapped = (sensorOrientation == 90 || sensorOrientation == 270);
            float logicalW = swapped ? viewHeight : viewWidth;
            float logicalH = swapped ? viewWidth : viewHeight;
            targetRatio = logicalW / logicalH;
        }

        Size best = null;
        double bestScore = Double.MAX_VALUE;
        for (int pass = 0; pass < 2 && best == null; pass++) {
            boolean requireCommon = (pass == 0 && !previewSet.isEmpty());
            for (Size s : yuvSizes) {
                int w = s.getWidth();
                int h = s.getHeight();
                if (w < 640 || h < 480 || w > 1920 || h > 1080) continue;
                if (requireCommon && !previewSet.contains(w + "x" + h)) continue;
                float ratio = (float) w / (float) h;
                double ratioDiff = Math.abs(ratio - targetRatio);
                // Prefer aspect ratio closest to TextureView (minimizes center-crop), then ~1280x720
                double resPenalty = Math.abs(w - 1280) / 1280.0 * 0.25 + Math.abs(h - 720) / 720.0 * 0.25;
                double score = ratioDiff * 4.0 + resPenalty;
                if (score < bestScore) {
                    bestScore = score;
                    best = s;
                }
            }
        }
        return best != null ? best : yuvSizes[0];
    }

    private void configureTransform(int viewWidth, int viewHeight) {
        if (textureView == null || previewSize == null || viewWidth <= 0 || viewHeight <= 0) {
            return;
        }
        int rotation = getWindowManager().getDefaultDisplay().getRotation();
        Matrix matrix = new Matrix();
        float centerX = viewWidth / 2f;
        float centerY = viewHeight / 2f;

        boolean sensorSwapped = (sensorOrientation == 90 || sensorOrientation == 270);
        // Logical buffer dimensions in natural portrait orientation (ROTATION_0)
        float contentW = sensorSwapped ? previewSize.getHeight() : previewSize.getWidth();
        float contentH = sensorSwapped ? previewSize.getWidth() : previewSize.getHeight();

        if (rotation == Surface.ROTATION_90 || rotation == Surface.ROTATION_270) {
            RectF viewRect = new RectF(0, 0, viewWidth, viewHeight);
            RectF bufferRect = new RectF(0, 0, contentW, contentH);
            bufferRect.offset(centerX - bufferRect.centerX(), centerY - bufferRect.centerY());
            matrix.setRectToRect(viewRect, bufferRect, Matrix.ScaleToFit.FILL);
            float scale = Math.max((float) viewHeight / contentW, (float) viewWidth / contentH);
            matrix.postScale(scale, scale, centerX, centerY);
            matrix.postRotate(90 * (rotation - 2), centerX, centerY);
        } else {
            // Center-crop: counteract TextureView's default non-uniform stretch to keep 1:1 aspect ratio
            float scale = Math.max((float) viewWidth / contentW, (float) viewHeight / contentH);
            float scaleX = (contentW * scale) / viewWidth;
            float scaleY = (contentH * scale) / viewHeight;
            matrix.postScale(scaleX, scaleY, centerX, centerY);
            if (rotation == Surface.ROTATION_180) {
                matrix.postRotate(180f, centerX, centerY);
            }
        }
        runOnUiThread(() -> textureView.setTransform(matrix));
    }

    private void startPreviewSession() {
        if (cameraDevice == null || imageReader == null || !textureView.isAvailable()) return;
        try {
            SurfaceTexture st = textureView.getSurfaceTexture();
            st.setDefaultBufferSize(previewSize.getWidth(), previewSize.getHeight());
            Surface previewSurface = new Surface(st);
            Surface readerSurface = imageReader.getSurface();
            final CaptureRequest.Builder req = cameraDevice.createCaptureRequest(CameraDevice.TEMPLATE_PREVIEW);
            req.addTarget(previewSurface);
            req.addTarget(readerSurface);
            req.set(CaptureRequest.CONTROL_AF_MODE, CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_PICTURE);

            cameraDevice.createCaptureSession(
                    Arrays.asList(previewSurface, readerSurface),
                    new CameraCaptureSession.StateCallback() {
                        @Override
                        public void onConfigured(CameraCaptureSession session) {
                            if (cameraDevice == null || finished.get()) return;
                            captureSession = session;
                            try {
                                session.setRepeatingRequest(req.build(), null, bgHandler);
                            } catch (Exception ignored) {
                            }
                        }

                        @Override
                        public void onConfigureFailed(CameraCaptureSession session) {
                            runOnUiThread(() -> statusLabel.setText("相机预览配置失败"));
                        }
                    },
                    bgHandler);
        } catch (Exception ignored) {
        }
    }

    private void onFrameAvailable(ImageReader reader) {
        Image img = null;
        try {
            img = reader.acquireLatestImage();
            if (img == null || finished.get()) return;
            long now = System.currentTimeMillis();
            if (now - lastDecodeMs < 160L) return;
            lastDecodeMs = now;

            int w = img.getWidth();
            int h = img.getHeight();
            Image.Plane yPlane = img.getPlanes()[0];
            ByteBuffer buf = yPlane.getBuffer();
            int rowStride = yPlane.getRowStride();
            int pixelStride = yPlane.getPixelStride();
            byte[] luma = new byte[w * h];
            if (pixelStride == 1 && rowStride == w) {
                buf.get(luma, 0, w * h);
            } else {
                byte[] row = new byte[rowStride];
                for (int y = 0; y < h; y++) {
                    int remaining = buf.remaining();
                    int toRead = Math.min(rowStride, remaining);
                    buf.get(row, 0, toRead);
                    if (pixelStride == 1) {
                        System.arraycopy(row, 0, luma, y * w, w);
                    } else {
                        for (int x = 0; x < w; x++) {
                            luma[y * w + x] = row[x * pixelStride];
                        }
                    }
                }
            }
            String decoded = NativeCore.decodeQrLuma(luma, w, h);
            if (decoded != null && !decoded.isEmpty()) {
                deliverResult(decoded);
            }
        } catch (Exception ignored) {
        } finally {
            if (img != null) {
                img.close();
            }
        }
    }

    private void closeCamera() {
        try {
            if (captureSession != null) {
                captureSession.close();
                captureSession = null;
            }
        } catch (Exception ignored) {
        }
        try {
            if (cameraDevice != null) {
                cameraDevice.close();
                cameraDevice = null;
            }
        } catch (Exception ignored) {
        }
        try {
            if (imageReader != null) {
                imageReader.close();
                imageReader = null;
            }
        } catch (Exception ignored) {
        }
    }

    private static final class ReticleView extends View {
        private final Paint scrim = new Paint();
        private final Paint corner = new Paint(Paint.ANTI_ALIAS_FLAG);

        ReticleView(Context ctx) {
            super(ctx);
            scrim.setColor(0x66000000);
            corner.setColor(0xFFFFB12F);
            corner.setStyle(Paint.Style.STROKE);
            corner.setStrokeWidth(8f);
            corner.setStrokeCap(Paint.Cap.ROUND);
        }

        @Override
        protected void onDraw(Canvas canvas) {
            int w = getWidth();
            int h = getHeight();
            int box = (int) (Math.min(w, h) * 0.66f);
            int left = (w - box) / 2;
            int top = (h - box) / 2;
            int right = left + box;
            int bottom = top + box;
            canvas.drawRect(0, 0, w, top, scrim);
            canvas.drawRect(0, bottom, w, h, scrim);
            canvas.drawRect(0, top, left, bottom, scrim);
            canvas.drawRect(right, top, w, bottom, scrim);
            int len = box / 7;
            canvas.drawLine(left, top, left + len, top, corner);
            canvas.drawLine(left, top, left, top + len, corner);
            canvas.drawLine(right, top, right - len, top, corner);
            canvas.drawLine(right, top, right, top + len, corner);
            canvas.drawLine(left, bottom, left + len, bottom, corner);
            canvas.drawLine(left, bottom, left, bottom - len, corner);
            canvas.drawLine(right, bottom, right - len, bottom, corner);
            canvas.drawLine(right, bottom, right, bottom - len, corner);
        }
    }
}
