package com.agyremote.webview;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Person;
import android.app.Service;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.pm.ServiceInfo;
import android.content.pm.ShortcutInfo;
import android.content.pm.ShortcutManager;
import android.graphics.drawable.Icon;
import android.media.AudioAttributes;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.IBinder;
import android.speech.tts.TextToSpeech;

import org.json.JSONObject;

import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.regex.Pattern;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.Executors;
import java.util.concurrent.ScheduledExecutorService;
import java.util.concurrent.ScheduledFuture;
import java.util.concurrent.TimeUnit;

/**
 * 后台常驻监控服务：维持常驻通知与 WebSocket 长连接，推送会话消息及审批通知。
 */
public final class RemoteMonitorService extends Service {
    public static final String ACTION_RECONNECT = "com.agyremote.webview.ACTION_RECONNECT";
    public static final String ACTION_RESUME_FROM_UI = "com.agyremote.webview.ACTION_RESUME_FROM_UI";
    public static final String ACTION_SWITCH_SERVER = "com.agyremote.webview.ACTION_SWITCH_SERVER";
    public static final String ACTION_STOP = "com.agyremote.webview.ACTION_STOP";
    public static final String ACTION_STATUS_BROADCAST = "com.agyremote.webview.STATUS_CHANGED";
    public static final String EXTRA_CONNECTED = "connected";
    public static final String EXTRA_STATUS_TEXT = "status_text";

    private static final String CHANNEL_RESIDENT = "agy_remote_resident";
    private static final String CHANNEL_MESSAGES_LEGACY = "agy_remote_messages";
    private static final String CHANNEL_MESSAGES_V2 = "agy_remote_messages_v2";
    private static final String CHANNEL_MESSAGES_V3 = "agy_remote_messages_v3";
    private static final String CHANNEL_MESSAGES = "agy_remote_messages_v4";
    private static final String CHANNEL_APPROVAL = "agy_remote_approval";
    private static final Pattern BG_TTS_SYMBOL_RE = Pattern.compile(
            "[-~$_:/\\\\|=+*#@^&<>\\[\\]{}()'\"`—–…·•"
                    + "【】「」『』（）《》“”‘’〔〕〖〗〘〙〚〛〝〞〟‟‹›«»〈〉｛｝［］"
                    + "±×÷≠≈≤≥∞√∑∫§¶†‡°℃℉№™®©▸▹❯›"
                    + "\\u2190-\\u21FF\\u2500-\\u27BF\\x{1F300}-\\x{1FAFF}]+"
    );
    private static final Pattern BG_TTS_CJK_SPACE_RE = Pattern.compile("(?<=[\\u4e00-\\u9fff])\\s+(?=[\\u4e00-\\u9fff])");
    private static volatile RemoteMonitorService activeInstance = null;
    private static final int RESIDENT_NOTIFICATION_ID = 1001;
    private static final int MAX_COMPACT_BODY_CHARS = 80;
    private static final int MAX_EXPANDED_BODY_CHARS = 220;

    private final ScheduledExecutorService scheduler = Executors.newSingleThreadScheduledExecutor();
    private final Map<Long, String> notifiedBodyByTurnId = new LinkedHashMap<Long, String>(64, 0.75f, true) {
        @Override
        protected boolean removeEldestEntry(Map.Entry<Long, String> eldest) {
            return size() > 100;
        }
    };

    private final Map<String, String> sessionTitleById = new ConcurrentHashMap<>();
    private final Map<Long, Boolean> spokenTurnIds = new LinkedHashMap<Long, Boolean>(100, 0.75f, true) {
        @Override
        protected boolean removeEldestEntry(Map.Entry<Long, Boolean> eldest) {
            return size() > 100;
        }
    };

    private volatile boolean stopping = false;
    private volatile boolean connected = false;
    private volatile boolean pausedByLock = false;
    private volatile SimpleWebSocketClient activeClient;
    private volatile Thread wsThread;
    private volatile ScheduledFuture<?> pingTask;
    private volatile int retryAttempt = 0;
    private volatile TextToSpeech bgTts;
    private volatile boolean bgTtsReady = false;

    private final BroadcastReceiver screenOffReceiver = new BroadcastReceiver() {
        @Override
        public void onReceive(Context context, Intent intent) {
            if (Intent.ACTION_SCREEN_OFF.equals(intent.getAction())) {
                // 锁屏/息屏后立即清空后续队列，绝不在锁屏后继续播放新消息
                stopBackgroundTtsInternal();
                if (AppConfig.isDisconnectOnLockEnabled(RemoteMonitorService.this)) {
                    pausedByLock = true;
                    cancelPing();
                    closeActiveClient();
                    updateResidentStatus(false, "已休眠（锁屏省电，打开应用自动重连）");
                }
            }
        }
    };

    public static void resumeIfPausedByLock(Context context) {
        if (!AppConfig.isResidentEnabled(context)) return;
        RemoteMonitorService inst = activeInstance;
        if (inst != null && (inst.pausedByLock || !inst.connected)) {
            Intent intent = new Intent(context, RemoteMonitorService.class);
            intent.setAction(ACTION_RESUME_FROM_UI);
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                context.startForegroundService(intent);
            } else {
                context.startService(intent);
            }
        }
    }

    public static void stopBackgroundTts() {
        RemoteMonitorService inst = activeInstance;
        if (inst != null) {
            inst.stopBackgroundTtsInternal();
        }
    }

    private void stopBackgroundTtsInternal() {
        TextToSpeech engine = this.bgTts;
        if (engine != null) {
            try {
                engine.stop();
            } catch (Exception ignored) {
                // ignore
            }
        }
    }

    public static void syncState(Context context) {
        syncState(context, false);
    }

    public static void syncState(Context context, boolean resetNotifications) {
        String url = AppConfig.getServerUrl(context);
        if (AppConfig.isResidentEnabled(context) && !url.isEmpty()) {
            Intent intent = new Intent(context, RemoteMonitorService.class);
            intent.setAction(resetNotifications ? ACTION_SWITCH_SERVER : ACTION_RECONNECT);
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                context.startForegroundService(intent);
            } else {
                context.startService(intent);
            }
        } else {
            Intent stop = new Intent(context, RemoteMonitorService.class);
            stop.setAction(ACTION_STOP);
            context.stopService(stop);
        }
    }

    @Override
    public void onCreate() {
        super.onCreate();
        activeInstance = this;
        ensureNotificationChannels();
        initBackgroundTts();
        IntentFilter filter = new IntentFilter(Intent.ACTION_SCREEN_OFF);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            registerReceiver(screenOffReceiver, filter, Context.RECEIVER_NOT_EXPORTED);
        } else {
            registerReceiver(screenOffReceiver, filter);
        }
    }

    private void initBackgroundTts() {
        this.bgTts = new TextToSpeech(getApplicationContext(), status -> {
            if (status == TextToSpeech.SUCCESS) {
                TextToSpeech engine = this.bgTts;
                if (engine != null) {
                    int r = engine.setLanguage(Locale.CHINA);
                    if (r == TextToSpeech.LANG_MISSING_DATA || r == TextToSpeech.LANG_NOT_SUPPORTED) {
                        engine.setLanguage(Locale.CHINESE);
                    }
                    bgTtsReady = true;
                }
            }
        });
    }

    private void speakInBackgroundIfAllowed(String rawBody) {
        if (MainActivity.isForeground) return;
        if (!AppConfig.isBackgroundTtsEnabled(this)) return;
        // 锁屏/息屏后无论如何禁止播放新消息
        if (!AndroidTtsBridge.isDeviceScreenUnlocked(this)) return;
        TextToSpeech engine = this.bgTts;
        if (!bgTtsReady || engine == null || rawBody == null || rawBody.trim().isEmpty()) return;
        String clean = BG_TTS_SYMBOL_RE.matcher(rawBody).replaceAll(" ").replaceAll("\\s+", " ").trim();
        clean = BG_TTS_CJK_SPACE_RE.matcher(clean).replaceAll("");
        if (clean.isEmpty()) return;
        try {
            engine.setSpeechRate(1.2f);
            List<String> chunks = AndroidTtsBridge.splitForEngine(clean);
            Bundle params = new Bundle();
            params.putFloat(TextToSpeech.Engine.KEY_PARAM_VOLUME, 1.0f);
            for (int i = 0; i < chunks.size(); i++) {
                if (!AndroidTtsBridge.isDeviceScreenUnlocked(this) || MainActivity.isForeground) break;
                engine.speak(chunks.get(i), TextToSpeech.QUEUE_ADD, params, "bg-" + System.currentTimeMillis() + "-" + i);
            }
        } catch (Exception ignored) {
            // ignore
        }
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        String action = intent != null ? intent.getAction() : null;
        if (ACTION_STOP.equals(action) || !AppConfig.isResidentEnabled(this)) {
            clearTransientNotifications();
            stopSelf();
            return START_NOT_STICKY;
        }
        AppConfig.ServerProfile active = AppConfig.getActiveProfile(this);
        if (active == null || active.url.isEmpty()) {
            clearTransientNotifications();
            stopSelf();
            return START_NOT_STICKY;
        }
        if (ACTION_SWITCH_SERVER.equals(action)) {
            clearTransientNotifications();
        }
        pausedByLock = false;
        startAsForeground("正在连接 " + active.displayName());
        restartConnection();
        return START_STICKY;
    }

    @Override
    public void onDestroy() {
        activeInstance = null;
        stopping = true;
        try {
            unregisterReceiver(screenOffReceiver);
        } catch (IllegalArgumentException ignored) {
            // ignore
        }
        if (bgTts != null) {
            try {
                bgTts.stop();
                bgTts.shutdown();
            } catch (Exception ignored) {
                // ignore
            }
            bgTts = null;
            bgTtsReady = false;
        }
        cancelPing();
        closeActiveClient();
        scheduler.shutdownNow();
        broadcastStatus(false, "已停止后台连接");
        super.onDestroy();
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }

    private void startAsForeground(String statusText) {
        Notification notification = buildResidentNotification(statusText);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            startForeground(
                    RESIDENT_NOTIFICATION_ID,
                    notification,
                    ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC
            );
        } else {
            startForeground(RESIDENT_NOTIFICATION_ID, notification);
        }
    }

    private void ensureNotificationChannels() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return;
        NotificationManager nm = getSystemService(NotificationManager.class);
        if (nm == null) return;
        nm.deleteNotificationChannel(CHANNEL_MESSAGES_LEGACY);
        nm.deleteNotificationChannel(CHANNEL_MESSAGES_V2);
        nm.deleteNotificationChannel(CHANNEL_MESSAGES_V3);

        NotificationChannel resident = new NotificationChannel(
                CHANNEL_RESIDENT,
                getString(R.string.channel_resident_name),
                NotificationManager.IMPORTANCE_LOW
        );
        resident.setDescription(getString(R.string.channel_resident_desc));
        resident.setShowBadge(false);
        nm.createNotificationChannel(resident);

        // 普通会话消息通道：保留系统默认铃声，方便用户在系统通知类别中自由自定义
        NotificationChannel messages = new NotificationChannel(
                CHANNEL_MESSAGES,
                getString(R.string.channel_message_name),
                NotificationManager.IMPORTANCE_HIGH
        );
        messages.setDescription(getString(R.string.channel_message_desc));
        messages.enableVibration(true);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            messages.setAllowBubbles(true);
        }
        nm.createNotificationChannel(messages);

        // 审批专用通道：使用与网页端一致的 agy-remote 默认提示音
        NotificationChannel approval = new NotificationChannel(
                CHANNEL_APPROVAL,
                getString(R.string.channel_approval_name),
                NotificationManager.IMPORTANCE_HIGH
        );
        approval.setDescription(getString(R.string.channel_approval_desc));
        approval.enableVibration(true);
        Uri chimeUri = Uri.parse("android.resource://" + getPackageName() + "/" + R.raw.agy_chime);
        AudioAttributes audioAttrs = new AudioAttributes.Builder()
                .setUsage(AudioAttributes.USAGE_NOTIFICATION)
                .setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION)
                .build();
        approval.setSound(chimeUri, audioAttrs);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            approval.setAllowBubbles(true);
        }
        nm.createNotificationChannel(approval);
    }

    private Notification buildResidentNotification(String statusText) {
        Intent openIntent = new Intent(this, MainActivity.class);
        openIntent.addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_CLEAR_TOP);
        PendingIntent openPi = PendingIntent.getActivity(
                this,
                0,
                openIntent,
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE
        );

        Intent reconnectIntent = new Intent(this, RemoteMonitorService.class);
        reconnectIntent.setAction(ACTION_RECONNECT);
        PendingIntent reconnectPi = PendingIntent.getService(
                this,
                1,
                reconnectIntent,
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE
        );

        Notification.Builder builder = Build.VERSION.SDK_INT >= Build.VERSION_CODES.O
                ? new Notification.Builder(this, CHANNEL_RESIDENT)
                : new Notification.Builder(this);

        return builder
                .setSmallIcon(R.drawable.ic_notify)
                .setContentTitle("agy-remote 运行中")
                .setContentText(statusText)
                .setOngoing(true)
                .setOnlyAlertOnce(true)
                .setContentIntent(openPi)
                .addAction(new Notification.Action.Builder(null, "重连", reconnectPi).build())
                .build();
    }

    private void updateResidentStatus(boolean isConnected, String statusText) {
        this.connected = isConnected;
        NotificationManager nm = getSystemService(NotificationManager.class);
        if (nm != null) {
            nm.notify(RESIDENT_NOTIFICATION_ID, buildResidentNotification(statusText));
        }
        broadcastStatus(isConnected, statusText);
    }

    private void broadcastStatus(boolean isConnected, String statusText) {
        Intent intent = new Intent(ACTION_STATUS_BROADCAST);
        intent.setPackage(getPackageName());
        intent.putExtra(EXTRA_CONNECTED, isConnected);
        intent.putExtra(EXTRA_STATUS_TEXT, statusText);
        sendBroadcast(intent);
    }

    private void clearTransientNotifications() {
        sessionTitleById.clear();
        synchronized (spokenTurnIds) {
            spokenTurnIds.clear();
        }
        synchronized (notifiedBodyByTurnId) {
            notifiedBodyByTurnId.clear();
        }
        NotificationManager nm = getSystemService(NotificationManager.class);
        if (nm != null && Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
            try {
                for (android.service.notification.StatusBarNotification sbn : nm.getActiveNotifications()) {
                    if (sbn.getId() != RESIDENT_NOTIFICATION_ID) {
                        nm.cancel(sbn.getId());
                    }
                }
            } catch (Exception ignored) {
                // ignore
            }
        }
    }

    private void restartConnection() {
        cancelPing();
        closeActiveClient();
        retryAttempt = 0;
        connectNow();
    }

    private void closeActiveClient() {
        SimpleWebSocketClient old = this.activeClient;
        this.activeClient = null;
        if (old != null) {
            old.close();
        }
        Thread oldThread = this.wsThread;
        this.wsThread = null;
        if (oldThread != null && oldThread != Thread.currentThread()) {
            oldThread.interrupt();
        }
    }

    private void cancelPing() {
        ScheduledFuture<?> old = this.pingTask;
        this.pingTask = null;
        if (old != null) {
            old.cancel(true);
        }
    }

    private void connectNow() {
        if (stopping) return;
        AppConfig.ServerProfile active = AppConfig.getActiveProfile(this);
        String baseUrl = active != null ? active.url : "";
        String wsUrl = AppConfig.buildWsUrl(baseUrl);
        if (wsUrl.isEmpty()) {
            updateResidentStatus(false, "未配置服务地址");
            return;
        }
        final String hostLabel = active != null ? active.displayName() : AppConfig.formatDisplayHost(baseUrl);
        final boolean allowSelfSigned = active != null && active.allowSelfSignedTls;

        SimpleWebSocketClient client = new SimpleWebSocketClient(wsUrl, allowSelfSigned, new SimpleWebSocketClient.Listener() {
            @Override
            public void onOpen() {
                retryAttempt = 0;
                updateResidentStatus(true, "已连接 · " + hostLabel);
                startPingLoop();
            }

            @Override
            public void onMessage(String text) {
                if ("pong".equals(text)) return;
                handleWsPayload(text);
            }

            @Override
            public void onClosed(String reason) {
                cancelPing();
                if (stopping || pausedByLock) return;
                updateResidentStatus(false, "已断开，正在重连 · " + hostLabel);
                scheduleReconnect();
            }
        });
        this.activeClient = client;
        Thread t = new Thread(client::connectBlocking, "agy-remote-ws");
        t.setDaemon(true);
        this.wsThread = t;
        t.start();
    }

    private void startPingLoop() {
        cancelPing();
        pingTask = scheduler.scheduleAtFixedRate(() -> {
            SimpleWebSocketClient c = activeClient;
            if (c != null && connected) {
                c.sendText("ping");
            }
        }, 25, 25, TimeUnit.SECONDS);
    }

    private void scheduleReconnect() {
        if (stopping) return;
        int delaySec = Math.min(15, 2 << Math.min(retryAttempt, 3));
        retryAttempt++;
        scheduler.schedule(() -> {
            if (!stopping) {
                connectNow();
            }
        }, delaySec, TimeUnit.SECONDS);
    }

    private void handleWsPayload(String rawJson) {
        try {
            JSONObject evt = new JSONObject(rawJson);
            String type = evt.optString("type", "");
            JSONObject data = evt.optJSONObject("data");
            if (data == null) return;

            if ("session_updated".equals(type)) {
                String sessionId = data.optString("session_id", "");
                if (sessionId.isEmpty()) return;
                String cwd = data.optString("cwd", "").replaceAll("/+$", "");
                int separator = cwd.lastIndexOf('/');
                String project = cwd.isEmpty() ? "~" : cwd.substring(separator + 1);
                if (project.isEmpty()) project = "~";
                sessionTitleById.put(sessionId, "【" + project + "】" + data.optString("title", ""));
            } else if ("session_deleted".equals(type)) {
                sessionTitleById.remove(data.optString("session_id", ""));
            } else if ("turn_finished".equals(type)) {
                handleTurnNotification(data);
            } else if ("approval_requested".equals(type)) {
                String sessionId = data.optString("session_id", "");
                String requestId = data.optString("request_id", "");
                String tool = data.optString("tool_name", "操作确认");
                String title = data.optString("title", "有新的待审批请求，请点击查看");
                if (tool.trim().isEmpty()) tool = "操作确认";
                if (title.trim().isEmpty()) title = "有新的待审批请求，请点击查看";
                String sessionTitle = sessionTitleById.get(sessionId);
                String body = sessionTitle == null ? title : sessionTitle + " " + title;
                int notifyId = notificationIdForConversation(sessionId, title);
                postAlertNotification(notifyId, sessionId, "[需审批] " + tool, body, true);
            }
        } catch (Exception ignored) {
            // 忽略非预期消息格式。
        }
    }

    private void handleTurnNotification(JSONObject turn) {
        long turnId = turn.optLong("id", -1L);
        String sessionId = turn.optString("session_id", "");
        String status = turn.optString("status", "");
        String body = turn.optString("response_text", "").trim();
        if (turnId < 0) return;

        boolean isDoneWithBody = "done".equals(status) && !body.isEmpty();
        boolean isError = "error".equals(status);
        if (!isDoneWithBody && !isError) return;

        String notifyBody = !body.isEmpty() ? body : "会话轮次异常中止";

        // 仅在完整正文到达或错误中止时弹出一次通知（提问与流式摘要/半截正文不弹）。
        if (!MainActivity.isForeground || AppConfig.isNotifyInForeground(this)) {
            boolean notify;
            synchronized (notifiedBodyByTurnId) {
                notify = !notifiedBodyByTurnId.containsKey(turnId);
                if (notify) notifiedBodyByTurnId.put(turnId, notifyBody);
            }
            if (notify) {
                String title = sessionTitleById.get(sessionId);
                if (title == null) title = "新会话消息";
                if (isError) title = "[异常] " + title;
                postAlertNotification(notificationIdForConversation(sessionId, title), sessionId, title, notifyBody, false);
            }
        }

        // 后台语音独立于通知去重，仅在完整轮次结束且存在正文时提交一次。
        if (!body.isEmpty()) {
            synchronized (spokenTurnIds) {
                if (spokenTurnIds.containsKey(turnId)) return;
                spokenTurnIds.put(turnId, Boolean.TRUE);
            }
            speakInBackgroundIfAllowed(body);
        }
    }

    private static String truncate(String text, int maxChars) {
        if (text == null) return "";
        String cleaned = text.trim();
        if (cleaned.length() <= maxChars) return cleaned;
        return cleaned.substring(0, Math.max(1, maxChars - 1)) + "…";
    }

    private static int notificationIdForConversation(String conversationId, String fallbackKey) {
        String key = (conversationId != null && !conversationId.trim().isEmpty())
                ? conversationId.trim()
                : (fallbackKey != null ? fallbackKey : "default");
        return 3000 + Math.abs(key.hashCode() % 1000);
    }

    private void postAlertNotification(int notifyId, String conversationId, String title, String rawBody, boolean isApproval) {
        NotificationManager nm = getSystemService(NotificationManager.class);
        if (nm == null) return;

        Intent openIntent = new Intent(this, MainActivity.class);
        openIntent.addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_CLEAR_TOP);
        PendingIntent openPi = PendingIntent.getActivity(
                this,
                notifyId,
                openIntent,
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE
        );

        String compactBody = truncate(rawBody, MAX_COMPACT_BODY_CHARS);
        String expandedBody = truncate(rawBody, MAX_EXPANDED_BODY_CHARS);
        String channelId = isApproval ? CHANNEL_APPROVAL : CHANNEL_MESSAGES;

        Notification.Builder builder = Build.VERSION.SDK_INT >= Build.VERSION_CODES.O
                ? new Notification.Builder(this, channelId)
                : new Notification.Builder(this);

        builder.setSmallIcon(R.drawable.ic_notify)
                .setContentTitle(title)
                .setContentText(compactBody)
                .setAutoCancel(true)
                .setOnlyAlertOnce(!isApproval)
                .setContentIntent(openPi);

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            try {
                String safeKey = (conversationId != null && !conversationId.trim().isEmpty())
                        ? conversationId.trim()
                        : ("msg_" + Math.abs(title.hashCode()));
                String shortcutId = "agy_conv_" + safeKey.substring(0, Math.min(28, safeKey.length()));
                Icon avatarIcon = Icon.createWithResource(this, R.mipmap.ic_launcher);
                Person sender = new Person.Builder()
                        .setName(title)
                        .setKey(shortcutId)
                        .setIcon(avatarIcon)
                        .setImportant(true)
                        .build();

                ShortcutManager sm = getSystemService(ShortcutManager.class);
                if (sm != null) {
                    Intent shortcutIntent = new Intent(this, MainActivity.class);
                    shortcutIntent.setAction(Intent.ACTION_VIEW);
                    ShortcutInfo shortcut = new ShortcutInfo.Builder(this, shortcutId)
                            .setShortLabel(truncate(title, 24))
                            .setLongLived(true)
                            .setIcon(avatarIcon)
                            .setPerson(sender)
                            .setIntent(shortcutIntent)
                            .build();
                    sm.pushDynamicShortcut(shortcut);
                }

                Intent bubbleIntent = new Intent(this, BubbleActivity.class);
                bubbleIntent.putExtra(BubbleActivity.EXTRA_CONVERSATION_ID, safeKey);
                int bubbleFlags = PendingIntent.FLAG_UPDATE_CURRENT
                        | (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S ? PendingIntent.FLAG_MUTABLE : 0);
                PendingIntent bubblePi = PendingIntent.getActivity(this, notifyId + 5000, bubbleIntent, bubbleFlags);

                Notification.BubbleMetadata bubbleMeta = new Notification.BubbleMetadata.Builder(bubblePi, avatarIcon)
                        .setDesiredHeight(620)
                        .setSuppressNotification(false)
                        .build();

                Person me = new Person.Builder().setName("我").setKey("agy_me").build();
                Notification.MessagingStyle style = new Notification.MessagingStyle(me)
                        .setConversationTitle(title)
                        .addMessage(expandedBody, System.currentTimeMillis(), sender);

                builder.setStyle(style)
                        .setCategory(Notification.CATEGORY_MESSAGE)
                        .setShortcutId(shortcutId)
                        .setBubbleMetadata(bubbleMeta);
            } catch (Exception ignored) {
                builder.setStyle(new Notification.BigTextStyle().bigText(expandedBody));
            }
        } else {
            builder.setStyle(new Notification.BigTextStyle().bigText(expandedBody));
        }

        String notifyTag = (conversationId != null && !conversationId.trim().isEmpty())
                ? conversationId.trim()
                : ("msg_" + Math.abs(title.hashCode()));
        nm.notify(notifyTag, 3001, builder.build());
    }
}
