package com.agyremote.webview;

import android.Manifest;
import android.annotation.SuppressLint;
import android.app.Activity;
import android.app.AlertDialog;
import android.content.BroadcastReceiver;
import android.content.ContentValues;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.pm.PackageManager;
import android.graphics.Bitmap;
import android.net.Uri;
import android.net.http.SslError;
import android.os.Build;
import android.os.Bundle;
import android.os.Environment;
import android.os.Handler;
import android.os.Looper;
import android.provider.MediaStore;
import android.text.InputType;
import android.view.View;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager;
import android.webkit.CookieManager;
import android.webkit.JavascriptInterface;
import android.webkit.SslErrorHandler;
import android.webkit.URLUtil;
import android.webkit.ValueCallback;
import android.webkit.WebChromeClient;
import android.webkit.WebResourceError;
import android.webkit.WebResourceRequest;
import android.webkit.WebSettings;
import android.webkit.WebStorage;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.Button;
import android.widget.CheckBox;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.TextView;
import android.widget.Toast;

import java.io.File;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.util.ArrayList;
import java.util.Comparator;
import java.util.List;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/**
 * 轻量 agy-remote Android WebView 主界面：
 * 支持配置 HTTP/HTTPS 服务地址、刷新、远程重启后端服务、文件选择上传及后台常驻通知。
 */
public final class MainActivity extends Activity {
    public static volatile boolean isForeground = false;

    private static final int REQ_NOTIFICATION_PERM = 101;
    private static final int REQ_FILE_CHOOSER = 102;
    private static final int[] SCREEN_TIMEOUT_OPTIONS = new int[]{5, 10, 15, 20, 30};

    private final ExecutorService ioExecutor = Executors.newSingleThreadExecutor();
    private final Handler screenTimeoutHandler = new Handler(Looper.getMainLooper());
    private final Runnable releaseScreenOnTask = () ->
            getWindow().clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);

    private View rootContainer;
    private View topBar;
    private View topBarDivider;
    private WebView webView;
    private ProgressBar loadProgress;
    private View statusDot;
    private TextView urlLabel;
    private LinearLayout emptyOverlay;
    private TextView emptyTitle;
    private TextView emptyDesc;
    private Button btnScreenTimeout;
    private Button btnRestart;
    private boolean isFullscreen = false;

    private ValueCallback<Uri[]> filePathCallback;
    private AndroidTtsBridge ttsBridge;
    private volatile boolean restartingService = false;

    private final BroadcastReceiver statusReceiver = new BroadcastReceiver() {
        @Override
        public void onReceive(Context context, Intent intent) {
            if (!RemoteMonitorService.ACTION_STATUS_BROADCAST.equals(intent.getAction())) return;
            boolean ok = intent.getBooleanExtra(RemoteMonitorService.EXTRA_CONNECTED, false);
            updateStatusDot(ok ? R.color.status_ok : R.color.status_warn);
        }
    };

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        setContentView(R.layout.activity_main);

        rootContainer = findViewById(R.id.root_container);
        topBar = findViewById(R.id.top_bar);
        topBarDivider = findViewById(R.id.top_bar_divider);
        webView = findViewById(R.id.web_view);
        loadProgress = findViewById(R.id.load_progress);
        statusDot = findViewById(R.id.status_dot);
        urlLabel = findViewById(R.id.url_label);
        emptyOverlay = findViewById(R.id.empty_overlay);
        emptyTitle = findViewById(R.id.empty_title);
        emptyDesc = findViewById(R.id.empty_desc);
        btnScreenTimeout = findViewById(R.id.btn_screen_timeout);
        btnRestart = findViewById(R.id.btn_restart);
        setupWindowInsets();

        btnScreenTimeout.setOnClickListener(v -> showScreenTimeoutDialog());
        findViewById(R.id.btn_refresh).setOnClickListener(v -> reloadCurrentPage());
        btnRestart.setOnClickListener(v -> confirmRestartService());
        findViewById(R.id.btn_fullscreen).setOnClickListener(v -> setFullscreen(true));
        findViewById(R.id.btn_settings).setOnClickListener(v -> showServerSwitcherDialog());
        findViewById(R.id.btn_empty_config).setOnClickListener(v -> showEditProfileDialog(null));
        findViewById(R.id.btn_empty_retry).setOnClickListener(v -> loadConfiguredServer());

        updateScreenTimeoutLabel();
        setupWebView();
        cleanupPreviewCache();
        requestNotificationPermissionIfNeeded();
        loadConfiguredServer();
        RemoteMonitorService.syncState(this);
    }

    @Override
    protected void onResume() {
        super.onResume();
        isForeground = true;
        RemoteMonitorService.stopBackgroundTts();
        RemoteMonitorService.resumeIfPausedByLock(this);
        resetScreenKeepOnTimer();
        IntentFilter filter = new IntentFilter(RemoteMonitorService.ACTION_STATUS_BROADCAST);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            registerReceiver(statusReceiver, filter, Context.RECEIVER_NOT_EXPORTED);
        } else {
            registerReceiver(statusReceiver, filter);
        }
    }

    @Override
    protected void onPause() {
        isForeground = false;
        clearScreenKeepOnTimer();
        try {
            unregisterReceiver(statusReceiver);
        } catch (IllegalArgumentException ignored) {
            // ignore
        }
        super.onPause();
    }

    @Override
    public void onUserInteraction() {
        super.onUserInteraction();
        if (isForeground) {
            resetScreenKeepOnTimer();
        }
    }

    @Override
    protected void onDestroy() {
        clearScreenKeepOnTimer();
        ioExecutor.shutdownNow();
        if (ttsBridge != null) {
            ttsBridge.shutdown();
            ttsBridge = null;
        }
        if (webView != null) {
            webView.destroy();
        }
        super.onDestroy();
    }

    @Override
    public void onWindowFocusChanged(boolean hasFocus) {
        super.onWindowFocusChanged(hasFocus);
        if (hasFocus && isFullscreen) {
            applySystemBarsFullscreen(true);
        }
    }

    @Override
    @SuppressWarnings("deprecation")
    public void onBackPressed() {
        if (isFullscreen) {
            setFullscreen(false);
            return;
        }
        if (webView != null && webView.canGoBack()) {
            webView.goBack();
        } else {
            super.onBackPressed();
        }
    }

    private void setupWindowInsets() {
        if (rootContainer == null) return;
        rootContainer.setFitsSystemWindows(false);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            getWindow().setDecorFitsSystemWindows(false);
            rootContainer.setOnApplyWindowInsetsListener((v, insets) -> {
                android.graphics.Insets sys = insets.getInsets(WindowInsets.Type.systemBars());
                android.graphics.Insets ime = insets.getInsets(WindowInsets.Type.ime());
                if (isFullscreen) {
                    v.setPadding(0, 0, 0, ime.bottom);
                } else {
                    v.setPadding(sys.left, sys.top, sys.right, Math.max(sys.bottom, ime.bottom));
                }
                return WindowInsets.CONSUMED;
            });
        } else {
            rootContainer.setOnApplyWindowInsetsListener((v, insets) -> {
                if (isFullscreen) {
                    v.setPadding(0, 0, 0, 0);
                } else {
                    //noinspection deprecation
                    v.setPadding(
                            insets.getSystemWindowInsetLeft(),
                            insets.getSystemWindowInsetTop(),
                            insets.getSystemWindowInsetRight(),
                            insets.getSystemWindowInsetBottom()
                    );
                }
                return insets.consumeSystemWindowInsets();
            });
        }
        rootContainer.requestApplyInsets();
    }

    private void setFullscreen(boolean enabled) {
        isFullscreen = enabled;
        if (topBar != null) topBar.setVisibility(enabled ? View.GONE : View.VISIBLE);
        if (topBarDivider != null) topBarDivider.setVisibility(enabled ? View.GONE : View.VISIBLE);
        applySystemBarsFullscreen(enabled);
        if (rootContainer != null) {
            if (enabled) {
                rootContainer.setPadding(0, 0, 0, 0);
            }
            rootContainer.requestApplyInsets();
        }
        notifyWebUiExitMode(enabled ? "fullscreen" : "");
    }

    private void notifyWebUiExitMode(String mode) {
        if (webView == null) return;
        String js = "window.dispatchEvent(new CustomEvent('agy:android-ui-mode',{detail:{mode:'" + mode + "'}}));";
        webView.post(() -> {
            try {
                webView.evaluateJavascript(js, null);
            } catch (Exception ignored) {
                // ignore
            }
        });
    }

    @SuppressWarnings("deprecation")
    private void applySystemBarsFullscreen(boolean enabled) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            WindowManager.LayoutParams lp = getWindow().getAttributes();
            if (enabled) {
                lp.layoutInDisplayCutoutMode = Build.VERSION.SDK_INT >= Build.VERSION_CODES.R
                        ? WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS
                        : WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES;
            } else {
                lp.layoutInDisplayCutoutMode = WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_DEFAULT;
            }
            getWindow().setAttributes(lp);
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            getWindow().setDecorFitsSystemWindows(false);
            WindowInsetsController controller = getWindow().getInsetsController();
            if (controller != null) {
                if (enabled) {
                    controller.hide(WindowInsets.Type.statusBars() | WindowInsets.Type.navigationBars());
                    controller.setSystemBarsBehavior(WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
                } else {
                    controller.show(WindowInsets.Type.statusBars() | WindowInsets.Type.navigationBars());
                }
            }
        } else {
            View decor = getWindow().getDecorView();
            if (enabled) {
                decor.setSystemUiVisibility(
                        View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY
                                | View.SYSTEM_UI_FLAG_FULLSCREEN
                                | View.SYSTEM_UI_FLAG_HIDE_NAVIGATION
                                | View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN
                                | View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION
                                | View.SYSTEM_UI_FLAG_LAYOUT_STABLE
                );
            } else {
                decor.setSystemUiVisibility(View.SYSTEM_UI_FLAG_VISIBLE);
            }
        }
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        if (requestCode == REQ_FILE_CHOOSER && filePathCallback != null) {
            Uri[] results = null;
            if (resultCode == RESULT_OK && data != null) {
                if (data.getClipData() != null) {
                    int count = data.getClipData().getItemCount();
                    results = new Uri[count];
                    for (int i = 0; i < count; i++) {
                        results[i] = data.getClipData().getItemAt(i).getUri();
                    }
                } else if (data.getData() != null) {
                    results = new Uri[]{data.getData()};
                }
            }
            filePathCallback.onReceiveValue(results);
            filePathCallback = null;
        }
    }

    private void requestNotificationPermissionIfNeeded() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            if (checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED) {
                requestPermissions(new String[]{Manifest.permission.POST_NOTIFICATIONS}, REQ_NOTIFICATION_PERM);
            }
        }
    }

    @SuppressLint("SetJavaScriptEnabled")
    private void setupWebView() {
        WebSettings settings = webView.getSettings();
        settings.setJavaScriptEnabled(true);
        settings.setDomStorageEnabled(true);
        settings.setDatabaseEnabled(true);
        settings.setAllowFileAccess(true);
        settings.setCacheMode(WebSettings.LOAD_DEFAULT);
        settings.setMixedContentMode(WebSettings.MIXED_CONTENT_COMPATIBILITY_MODE);
        settings.setMediaPlaybackRequiresUserGesture(false);

        ttsBridge = new AndroidTtsBridge(this, webView);
        webView.addJavascriptInterface(ttsBridge, "AgyAndroidTTS");
        webView.addJavascriptInterface(new Object() {
            @JavascriptInterface
            public String getExitMode() {
                return isFullscreen ? "fullscreen" : "";
            }

            @JavascriptInterface
            public void exitMode() {
                runOnUiThread(() -> setFullscreen(false));
            }
        }, "AgyAndroidUI");
        webView.setDownloadListener((url, userAgent, contentDisposition, mimeType, contentLength) ->
                downloadMediaToDownloads(url, contentDisposition, mimeType));

        webView.setWebViewClient(new WebViewClient() {
            @Override
            public void onPageStarted(WebView view, String url, Bitmap favicon) {
                emptyOverlay.setVisibility(View.GONE);
                loadProgress.setVisibility(View.VISIBLE);
            }

            @Override
            public void onPageFinished(WebView view, String url) {
                loadProgress.setVisibility(View.GONE);
                updateStatusDot(R.color.status_ok);
            }

            @Override
            public void onReceivedError(WebView view, WebResourceRequest request, WebResourceError error) {
                if (!request.isForMainFrame()) return;
                loadProgress.setVisibility(View.GONE);
                updateStatusDot(R.color.status_err);
                showEmptyState(
                        "无法连接到服务",
                        "请检查网络或服务地址：" + AppConfig.getServerUrl(MainActivity.this)
                );
            }

            @Override
            @SuppressLint("WebViewClientOnReceivedSslError")
            public void onReceivedSslError(WebView view, SslErrorHandler handler, SslError error) {
                if (AppConfig.isAllowSelfSignedTls(MainActivity.this)) {
                    handler.proceed();
                } else {
                    handler.cancel();
                    updateStatusDot(R.color.status_err);
                    showEmptyState(
                            "HTTPS 证书校验未通过",
                            "若使用局域网自签名证书，请在右上角「配置」中开启自签证书选项。"
                    );
                }
            }
        });

        webView.setWebChromeClient(new WebChromeClient() {
            @Override
            public void onProgressChanged(WebView view, int newProgress) {
                loadProgress.setProgress(newProgress);
                loadProgress.setVisibility(newProgress >= 100 ? View.GONE : View.VISIBLE);
            }

            @Override
            public boolean onShowFileChooser(
                    WebView webView,
                    ValueCallback<Uri[]> callback,
                    FileChooserParams fileChooserParams
            ) {
                if (filePathCallback != null) {
                    filePathCallback.onReceiveValue(null);
                }
                filePathCallback = callback;
                try {
                    Intent chooser = fileChooserParams.createIntent();
                    chooser.putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true);
                    startActivityForResult(chooser, REQ_FILE_CHOOSER);
                    return true;
                } catch (Exception exc) {
                    filePathCallback = null;
                    Toast.makeText(MainActivity.this, "无法打开文件选择器", Toast.LENGTH_SHORT).show();
                    return false;
                }
            }
        });
    }

    private void loadConfiguredServer() {
        AppConfig.ServerProfile active = AppConfig.getActiveProfile(this);
        if (active == null || active.url.isEmpty()) {
            urlLabel.setText("未配置服务");
            updateStatusDot(R.color.status_warn);
            showEmptyState("未配置服务地址", "请点击下方按钮添加 agy-remote 服务地址（支持 http:// 与 https://，可配置多个一键切换）");
            return;
        }
        urlLabel.setText(active.displayName());
        emptyOverlay.setVisibility(View.GONE);
        webView.loadUrl(active.url);
    }

    /**
     * 切换服务时彻底清理旧服务的 WebView 缓存、LocalStorage、Cookie、历史与旧服务通知。
     */
    private void switchToProfileAndResetState(AppConfig.ServerProfile target) {
        if (target == null) return;
        AppConfig.setActiveProfile(this, target.id);
        restartingService = false;
        btnRestart.setEnabled(true);
        updateStatusDot(R.color.status_warn);

        webView.stopLoading();
        if (ttsBridge != null) {
            ttsBridge.stop();
        }
        webView.clearHistory();
        webView.clearCache(true);
        WebStorage.getInstance().deleteAllData();
        CookieManager cm = CookieManager.getInstance();
        cm.removeAllCookies(null);
        cm.flush();
        webView.loadUrl("about:blank");

        RemoteMonitorService.syncState(this, true);
        cleanupPreviewCache();
        loadConfiguredServer();
        Toast.makeText(this, "已切换至：" + target.displayName(), Toast.LENGTH_SHORT).show();
    }

    private void reloadCurrentPage() {
        String url = AppConfig.getServerUrl(this);
        if (url.isEmpty()) {
            showConfigDialog();
            return;
        }
        emptyOverlay.setVisibility(View.GONE);
        String current = webView.getUrl();
        if (current != null && (current.startsWith("http://") || current.startsWith("https://"))) {
            webView.reload();
        } else {
            webView.loadUrl(url);
        }
        Toast.makeText(this, "正在刷新页面…", Toast.LENGTH_SHORT).show();
    }

    private void cleanupPreviewCache() {
        ioExecutor.execute(() -> {
            long now = System.currentTimeMillis();
            long maxAgeMs = 24L * 60L * 60L * 1000L;
            long maxBytes = 30L * 1024L * 1024L;
            File cacheRoot = getCacheDir();
            if (cacheRoot == null || !cacheRoot.isDirectory()) return;
            List<File> files = new ArrayList<>();
            collectCacheFiles(cacheRoot, files);
            long total = 0L;
            List<File> kept = new ArrayList<>();
            for (File f : files) {
                if (now - f.lastModified() > maxAgeMs) {
                    // 清理超过 24 小时的过期预览与 WebView 缓存文件
                    //noinspection ResultOfMethodCallIgnored
                    f.delete();
                } else {
                    kept.add(f);
                    total += f.length();
                }
            }
            if (total > maxBytes) {
                kept.sort(Comparator.comparingLong(File::lastModified));
                for (File f : kept) {
                    if (total <= maxBytes) break;
                    long len = f.length();
                    if (f.delete()) {
                        total -= len;
                    }
                }
            }
        });
    }

    private void collectCacheFiles(File dir, List<File> out) {
        File[] children = dir.listFiles();
        if (children == null) return;
        for (File child : children) {
            if (child.isDirectory()) {
                collectCacheFiles(child, out);
            } else if (child.isFile()) {
                out.add(child);
            }
        }
    }

    private void downloadMediaToDownloads(String urlStr, String contentDisposition, String mimeType) {
        if (urlStr == null || urlStr.trim().isEmpty()) return;
        final String fileName = URLUtil.guessFileName(
                urlStr,
                contentDisposition,
                (mimeType != null && !mimeType.isEmpty()) ? mimeType : "image/png"
        );
        final String safeMime = (mimeType != null && !mimeType.isEmpty()) ? mimeType : "image/*";
        final boolean allowSelfSigned = AppConfig.isAllowSelfSignedTls(this);
        Toast.makeText(this, "开始下载：" + fileName, Toast.LENGTH_SHORT).show();
        ioExecutor.execute(() -> {
            HttpURLConnection conn = null;
            try {
                conn = (HttpURLConnection) new URL(urlStr).openConnection();
                TlsHelper.applyIfNeeded(conn, allowSelfSigned);
                conn.setRequestMethod("GET");
                conn.setConnectTimeout(10_000);
                conn.setReadTimeout(20_000);
                int code = conn.getResponseCode();
                if (code < 200 || code >= 300) {
                    throw new RuntimeException("HTTP " + code);
                }
                try (InputStream in = conn.getInputStream()) {
                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                        ContentValues values = new ContentValues();
                        values.put(MediaStore.Downloads.DISPLAY_NAME, fileName);
                        values.put(MediaStore.Downloads.MIME_TYPE, safeMime);
                        values.put(MediaStore.Downloads.RELATIVE_PATH, Environment.DIRECTORY_DOWNLOADS + "/AgyRemote");
                        Uri uri = getContentResolver().insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values);
                        if (uri == null) throw new RuntimeException("无法创建下载文件");
                        try (OutputStream out = getContentResolver().openOutputStream(uri)) {
                            if (out == null) throw new RuntimeException("无法写入下载文件");
                            copyStream(in, out);
                        }
                    } else {
                        File dir = new File(Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS), "AgyRemote");
                        //noinspection ResultOfMethodCallIgnored
                        dir.mkdirs();
                        File dest = new File(dir, fileName);
                        try (OutputStream out = new FileOutputStream(dest)) {
                            copyStream(in, out);
                        }
                    }
                }
                runOnUiThread(() -> Toast.makeText(MainActivity.this, "已保存到下载/AgyRemote：" + fileName, Toast.LENGTH_LONG).show());
            } catch (Exception exc) {
                String msg = exc.getMessage() != null ? exc.getMessage() : "未知错误";
                runOnUiThread(() -> Toast.makeText(MainActivity.this, "下载失败：" + msg, Toast.LENGTH_LONG).show());
            } finally {
                if (conn != null) conn.disconnect();
            }
        });
    }

    private void copyStream(InputStream in, OutputStream out) throws Exception {
        byte[] buf = new byte[16 * 1024];
        int n;
        while ((n = in.read(buf)) != -1) {
            out.write(buf, 0, n);
        }
        out.flush();
    }

    private void showEmptyState(String title, String desc) {
        emptyTitle.setText(title);
        emptyDesc.setText(desc);
        emptyOverlay.setVisibility(View.VISIBLE);
    }

    private void updateStatusDot(int colorRes) {
        statusDot.setBackgroundColor(getColor(colorRes));
    }

    private void updateScreenTimeoutLabel() {
        int mins = AppConfig.getScreenTimeoutMinutes(this);
        btnScreenTimeout.setText(mins + "分钟");
    }

    private void resetScreenKeepOnTimer() {
        int mins = AppConfig.getScreenTimeoutMinutes(this);
        screenTimeoutHandler.removeCallbacks(releaseScreenOnTask);
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        screenTimeoutHandler.postDelayed(releaseScreenOnTask, mins * 60_000L);
    }

    private void clearScreenKeepOnTimer() {
        screenTimeoutHandler.removeCallbacks(releaseScreenOnTask);
        getWindow().clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
    }

    private void showScreenTimeoutDialog() {
        int current = AppConfig.getScreenTimeoutMinutes(this);
        CharSequence[] labels = new CharSequence[SCREEN_TIMEOUT_OPTIONS.length];
        int checkedIndex = 1;
        for (int i = 0; i < SCREEN_TIMEOUT_OPTIONS.length; i++) {
            int mins = SCREEN_TIMEOUT_OPTIONS[i];
            labels[i] = mins + " 分钟" + (mins == AppConfig.DEFAULT_SCREEN_TIMEOUT_MINUTES ? "（默认）" : "");
            if (mins == current) checkedIndex = i;
        }
        new AlertDialog.Builder(this)
                .setTitle("应用亮屏保持时间")
                .setSingleChoiceItems(labels, checkedIndex, (dialog, which) -> {
                    int selected = SCREEN_TIMEOUT_OPTIONS[which];
                    AppConfig.setScreenTimeoutMinutes(this, selected);
                    updateScreenTimeoutLabel();
                    resetScreenKeepOnTimer();
                    dialog.dismiss();
                    Toast.makeText(this, "已设置无操作 " + selected + " 分钟后息屏", Toast.LENGTH_SHORT).show();
                })
                .setNegativeButton("取消", null)
                .show();
    }

    private void confirmRestartService() {
        String url = AppConfig.getServerUrl(this);
        if (url.isEmpty()) {
            Toast.makeText(this, "请先配置服务地址", Toast.LENGTH_SHORT).show();
            showConfigDialog();
            return;
        }
        if (restartingService) {
            Toast.makeText(this, "服务正在重启中，请稍候…", Toast.LENGTH_SHORT).show();
            return;
        }
        new AlertDialog.Builder(this)
                .setTitle("重启 agy-remote 服务")
                .setMessage("确认向 " + AppConfig.formatDisplayHost(url) + " 发送重启指令？重启期间连接会短暂断开并自动重连。")
                .setPositiveButton("确认重启", (d, which) -> triggerRemoteRestart(url))
                .setNegativeButton("取消", null)
                .show();
    }

    private void triggerRemoteRestart(String baseUrl) {
        restartingService = true;
        btnRestart.setEnabled(false);
        updateStatusDot(R.color.status_warn);
        Toast.makeText(this, "已发送重启请求，正在等待服务恢复…", Toast.LENGTH_SHORT).show();

        final boolean allowSelfSigned = AppConfig.isAllowSelfSignedTls(this);
        ioExecutor.execute(() -> {
            String restartUrl = AppConfig.buildApiUrl(baseUrl, "/api/v1/service/restart");
            String healthUrl = AppConfig.buildApiUrl(baseUrl, "/api/v1/health");
            int code = -1;
            String errMsg = "";
            try {
                HttpURLConnection conn = (HttpURLConnection) new URL(restartUrl).openConnection();
                TlsHelper.applyIfNeeded(conn, allowSelfSigned);
                conn.setRequestMethod("POST");
                conn.setConnectTimeout(6_000);
                conn.setReadTimeout(6_000);
                conn.setDoOutput(true);
                conn.getOutputStream().close();
                code = conn.getResponseCode();
                conn.disconnect();
            } catch (Exception exc) {
                errMsg = exc.getMessage() != null ? exc.getMessage() : "网络请求失败";
            }

            if (code < 200 || code >= 300) {
                final String finalErr = errMsg.isEmpty() ? ("HTTP " + code) : errMsg;
                runOnUiThread(() -> {
                    restartingService = false;
                    btnRestart.setEnabled(true);
                    Toast.makeText(MainActivity.this, "重启请求失败：" + finalErr, Toast.LENGTH_LONG).show();
                });
                return;
            }

            // 等待旧进程退出并轮询 /api/v1/health 直至恢复
            boolean recovered = false;
            try {
                Thread.sleep(1_200);
            } catch (InterruptedException ignored) {
                Thread.currentThread().interrupt();
            }
            for (int i = 0; i < 20; i++) {
                try {
                    HttpURLConnection hc = (HttpURLConnection) new URL(healthUrl).openConnection();
                    TlsHelper.applyIfNeeded(hc, allowSelfSigned);
                    hc.setRequestMethod("GET");
                    hc.setConnectTimeout(2_000);
                    hc.setReadTimeout(2_000);
                    int hcCode = hc.getResponseCode();
                    hc.disconnect();
                    if (hcCode == 200) {
                        recovered = true;
                        break;
                    }
                } catch (Exception ignored) {
                    // 服务尚未就绪，继续等待
                }
                try {
                    Thread.sleep(700);
                } catch (InterruptedException ignored) {
                    Thread.currentThread().interrupt();
                    break;
                }
            }

            final boolean ok = recovered;
            runOnUiThread(() -> {
                restartingService = false;
                btnRestart.setEnabled(true);
                if (ok) {
                    updateStatusDot(R.color.status_ok);
                    RemoteMonitorService.syncState(MainActivity.this);
                    reloadCurrentPage();
                    Toast.makeText(MainActivity.this, "服务已重启并刷新", Toast.LENGTH_SHORT).show();
                } else {
                    updateStatusDot(R.color.status_err);
                    Toast.makeText(MainActivity.this, "等待服务恢复超时，请稍后手动刷新", Toast.LENGTH_LONG).show();
                }
            });
        });
    }

    private void showServerSwitcherDialog() {
        List<AppConfig.ServerProfile> profiles = AppConfig.listProfiles(this);
        if (profiles.isEmpty()) {
            showEditProfileDialog(null);
            return;
        }
        AppConfig.ServerProfile active = AppConfig.getActiveProfile(this);
        String activeId = active != null ? active.id : "";
        CharSequence[] items = new CharSequence[profiles.size()];
        for (int i = 0; i < profiles.size(); i++) {
            AppConfig.ServerProfile p = profiles.get(i);
            String prefix = p.id.equals(activeId) ? "✓ " : "   ";
            items[i] = prefix + p.displayName() + "\n   " + p.url;
        }

        new AlertDialog.Builder(this)
                .setTitle("切换服务（自动清理状态）")
                .setItems(items, (d, which) -> {
                    AppConfig.ServerProfile chosen = profiles.get(which);
                    if (chosen.id.equals(activeId)) {
                        reloadCurrentPage();
                    } else {
                        switchToProfileAndResetState(chosen);
                    }
                })
                .setPositiveButton("新增服务", (d, which) -> showEditProfileDialog(null))
                .setNeutralButton("编辑当前 / 通知", (d, which) -> showEditProfileDialog(active))
                .setNegativeButton("关闭", null)
                .show();
    }

    private void showEditProfileDialog(AppConfig.ServerProfile editing) {
        int pad = (int) (18 * getResources().getDisplayMetrics().density);
        LinearLayout box = new LinearLayout(this);
        box.setOrientation(LinearLayout.VERTICAL);
        box.setPadding(pad, pad / 2, pad, pad / 4);

        TextView nameHint = new TextView(this);
        nameHint.setText("服务名称（可选，如：家里主机 / 公司电脑）");
        nameHint.setTextSize(13f);
        box.addView(nameHint);

        EditText nameInput = new EditText(this);
        nameInput.setHint("留空则自动显示主机地址");
        nameInput.setSingleLine(true);
        nameInput.setText(editing != null ? editing.name : "");
        box.addView(nameInput);

        TextView hint = new TextView(this);
        hint.setText("服务地址（支持 http:// 与 https://）");
        hint.setTextSize(13f);
        box.addView(hint);

        EditText urlInput = new EditText(this);
        urlInput.setHint("例如：http://192.168.2.5:18765 或 https://agy.example.com");
        urlInput.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_URI);
        urlInput.setSingleLine(true);
        urlInput.setText(editing != null ? editing.url : "");
        box.addView(urlInput);

        CheckBox cbSelfSigned = new CheckBox(this);
        cbSelfSigned.setText("允许自签名 HTTPS 证书（仅局域网自建证书使用）");
        cbSelfSigned.setChecked(editing != null && editing.allowSelfSignedTls);
        box.addView(cbSelfSigned);

        CheckBox cbResident = new CheckBox(this);
        cbResident.setText("开启常驻通知与后台消息推送");
        cbResident.setChecked(AppConfig.isResidentEnabled(this));
        box.addView(cbResident);

        CheckBox cbForegroundNotify = new CheckBox(this);
        cbForegroundNotify.setText("应用在前台时也弹出系统消息通知");
        cbForegroundNotify.setChecked(AppConfig.isNotifyInForeground(this));
        box.addView(cbForegroundNotify);

        CheckBox cbBackgroundTts = new CheckBox(this);
        cbBackgroundTts.setText("切出应用未锁屏时持续播放新消息（锁屏后强制禁播）");
        cbBackgroundTts.setChecked(AppConfig.isBackgroundTtsEnabled(this));
        box.addView(cbBackgroundTts);

        CheckBox cbDisconnectOnLock = new CheckBox(this);
        cbDisconnectOnLock.setText("锁屏后自动断开后台连接（打开应用时自动重连省电）");
        cbDisconnectOnLock.setChecked(AppConfig.isDisconnectOnLockEnabled(this));
        box.addView(cbDisconnectOnLock);

        Button btnBubbleSettings = new Button(this);
        btnBubbleSettings.setText("打开系统通知与气泡设置");
        btnBubbleSettings.setOnClickListener(v -> {
            try {
                Intent i = new Intent(android.provider.Settings.ACTION_APP_NOTIFICATION_SETTINGS);
                i.putExtra(android.provider.Settings.EXTRA_APP_PACKAGE, getPackageName());
                startActivity(i);
            } catch (Exception exc) {
                Toast.makeText(this, "无法打开系统通知设置", Toast.LENGTH_SHORT).show();
            }
        });
        box.addView(btnBubbleSettings);

        AlertDialog.Builder builder = new AlertDialog.Builder(this)
                .setTitle(editing == null ? "新增服务配置" : "编辑服务与通知设置")
                .setView(box)
                .setPositiveButton("保存并切换", (d, which) -> {
                    String normalized = AppConfig.normalizeServerUrl(urlInput.getText().toString());
                    if (normalized.isEmpty()) {
                        Toast.makeText(this, "请输入有效的 http:// 或 https:// 地址", Toast.LENGTH_LONG).show();
                        return;
                    }
                    AppConfig.setResidentEnabled(this, cbResident.isChecked());
                    AppConfig.setNotifyInForeground(this, cbForegroundNotify.isChecked());
                    AppConfig.setBackgroundTtsEnabled(this, cbBackgroundTts.isChecked());
                    AppConfig.setDisconnectOnLockEnabled(this, cbDisconnectOnLock.isChecked());
                    AppConfig.ServerProfile saved = AppConfig.upsertProfile(
                            this,
                            editing != null ? editing.id : null,
                            nameInput.getText().toString(),
                            normalized,
                            cbSelfSigned.isChecked(),
                            true
                    );
                    if (saved != null) {
                        switchToProfileAndResetState(saved);
                    }
                })
                .setNegativeButton("取消", null);

        if (editing != null) {
            builder.setNeutralButton("删除该服务", (d, which) -> {
                AppConfig.deleteProfile(this, editing.id);
                AppConfig.ServerProfile next = AppConfig.getActiveProfile(this);
                if (next != null) {
                    switchToProfileAndResetState(next);
                } else {
                    RemoteMonitorService.syncState(this, true);
                    loadConfiguredServer();
                }
                Toast.makeText(this, "已删除服务配置", Toast.LENGTH_SHORT).show();
            });
        }
        builder.show();
    }

    private void showConfigDialog() {
        showServerSwitcherDialog();
    }
}
