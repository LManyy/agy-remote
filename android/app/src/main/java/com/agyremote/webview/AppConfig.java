package com.agyremote.webview;

import android.content.Context;
import android.content.SharedPreferences;
import android.net.Uri;

import org.json.JSONArray;
import org.json.JSONObject;

import java.util.ArrayList;
import java.util.List;
import java.util.UUID;

/**
 * 持久化管理多组 agy-remote 服务配置（支持 http/https 与独立自签证书选项）及通知设置。
 */
public final class AppConfig {
    private static final String PREFS_NAME = "agy_remote_prefs";
    private static final String KEY_SERVER_URL = "server_url";
    private static final String KEY_ALLOW_SELF_SIGNED = "allow_self_signed_tls";
    private static final String KEY_PROFILES_JSON = "server_profiles_json";
    private static final String KEY_ACTIVE_PROFILE_ID = "active_profile_id";
    private static final String KEY_RESIDENT_ENABLED = "resident_notification_enabled";
    private static final String KEY_NOTIFY_IN_FOREGROUND = "notify_in_foreground";
    private static final String KEY_BACKGROUND_TTS = "background_tts_enabled";
    private static final String KEY_DISCONNECT_ON_LOCK = "disconnect_on_lock";
    private static final String KEY_SCREEN_TIMEOUT_MIN = "screen_timeout_minutes";
    public static final int DEFAULT_SCREEN_TIMEOUT_MINUTES = 10;

    public static final class ServerProfile {
        public final String id;
        public final String name;
        public final String url;
        public final boolean allowSelfSignedTls;

        public ServerProfile(String id, String name, String url, boolean allowSelfSignedTls) {
            this.id = id;
            this.name = name == null ? "" : name.trim();
            this.url = normalizeServerUrl(url);
            this.allowSelfSignedTls = allowSelfSignedTls;
        }

        public String displayName() {
            if (!name.isEmpty()) return name;
            return formatDisplayHost(url);
        }
    }

    private AppConfig() {}

    private static SharedPreferences prefs(Context context) {
        return context.getApplicationContext().getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE);
    }

    public static List<ServerProfile> listProfiles(Context context) {
        SharedPreferences sp = prefs(context);
        List<ServerProfile> result = new ArrayList<>();
        String raw = sp.getString(KEY_PROFILES_JSON, "");
        if (raw != null && !raw.trim().isEmpty()) {
            try {
                JSONArray arr = new JSONArray(raw);
                for (int i = 0; i < arr.length(); i++) {
                    JSONObject obj = arr.optJSONObject(i);
                    if (obj == null) continue;
                    String url = normalizeServerUrl(obj.optString("url", ""));
                    if (url.isEmpty()) continue;
                    String id = obj.optString("id", "").trim();
                    if (id.isEmpty()) id = UUID.randomUUID().toString();
                    String name = obj.optString("name", "").trim();
                    boolean selfSigned = obj.optBoolean("allow_self_signed_tls", false);
                    result.add(new ServerProfile(id, name, url, selfSigned));
                }
            } catch (Exception ignored) {
                // 损坏数据时回退迁移旧字段
            }
        }
        // 兼容旧单地址字段自动迁移
        if (result.isEmpty()) {
            String legacyUrl = normalizeServerUrl(sp.getString(KEY_SERVER_URL, ""));
            if (!legacyUrl.isEmpty()) {
                boolean legacyTls = sp.getBoolean(KEY_ALLOW_SELF_SIGNED, false);
                ServerProfile migrated = new ServerProfile(UUID.randomUUID().toString(), "", legacyUrl, legacyTls);
                result.add(migrated);
                saveProfiles(context, result, migrated.id);
            }
        }
        return result;
    }

    public static ServerProfile getActiveProfile(Context context) {
        List<ServerProfile> profiles = listProfiles(context);
        if (profiles.isEmpty()) return null;
        String activeId = prefs(context).getString(KEY_ACTIVE_PROFILE_ID, "");
        for (ServerProfile p : profiles) {
            if (p.id.equals(activeId)) {
                return p;
            }
        }
        ServerProfile first = profiles.get(0);
        prefs(context).edit().putString(KEY_ACTIVE_PROFILE_ID, first.id).apply();
        return first;
    }

    public static ServerProfile upsertProfile(
            Context context,
            String idOrNull,
            String name,
            String url,
            boolean allowSelfSignedTls,
            boolean setActive
    ) {
        String normalized = normalizeServerUrl(url);
        if (normalized.isEmpty()) return null;
        List<ServerProfile> profiles = listProfiles(context);
        String id = (idOrNull != null && !idOrNull.trim().isEmpty())
                ? idOrNull.trim()
                : UUID.randomUUID().toString();
        ServerProfile updated = new ServerProfile(id, name, normalized, allowSelfSignedTls);
        boolean replaced = false;
        for (int i = 0; i < profiles.size(); i++) {
            if (profiles.get(i).id.equals(id)) {
                profiles.set(i, updated);
                replaced = true;
                break;
            }
        }
        if (!replaced) {
            profiles.add(updated);
        }
        String nextActive = setActive ? id : prefs(context).getString(KEY_ACTIVE_PROFILE_ID, id);
        if (nextActive == null || nextActive.isEmpty()) nextActive = id;
        saveProfiles(context, profiles, nextActive);
        return updated;
    }

    public static void setActiveProfile(Context context, String profileId) {
        List<ServerProfile> profiles = listProfiles(context);
        for (ServerProfile p : profiles) {
            if (p.id.equals(profileId)) {
                prefs(context).edit()
                        .putString(KEY_ACTIVE_PROFILE_ID, p.id)
                        .putString(KEY_SERVER_URL, p.url)
                        .putBoolean(KEY_ALLOW_SELF_SIGNED, p.allowSelfSignedTls)
                        .apply();
                return;
            }
        }
    }

    public static void deleteProfile(Context context, String profileId) {
        List<ServerProfile> profiles = listProfiles(context);
        List<ServerProfile> next = new ArrayList<>();
        for (ServerProfile p : profiles) {
            if (!p.id.equals(profileId)) {
                next.add(p);
            }
        }
        String currentActive = prefs(context).getString(KEY_ACTIVE_PROFILE_ID, "");
        String nextActive = currentActive.equals(profileId)
                ? (next.isEmpty() ? "" : next.get(0).id)
                : currentActive;
        saveProfiles(context, next, nextActive);
    }

    private static void saveProfiles(Context context, List<ServerProfile> profiles, String activeId) {
        JSONArray arr = new JSONArray();
        ServerProfile active = null;
        for (ServerProfile p : profiles) {
            try {
                JSONObject obj = new JSONObject();
                obj.put("id", p.id);
                obj.put("name", p.name);
                obj.put("url", p.url);
                obj.put("allow_self_signed_tls", p.allowSelfSignedTls);
                arr.put(obj);
                if (p.id.equals(activeId)) active = p;
            } catch (Exception ignored) {
                // ignore
            }
        }
        if (active == null && !profiles.isEmpty()) {
            active = profiles.get(0);
            activeId = active.id;
        }
        SharedPreferences.Editor ed = prefs(context).edit();
        ed.putString(KEY_PROFILES_JSON, arr.toString());
        ed.putString(KEY_ACTIVE_PROFILE_ID, active != null ? activeId : "");
        ed.putString(KEY_SERVER_URL, active != null ? active.url : "");
        ed.putBoolean(KEY_ALLOW_SELF_SIGNED, active != null && active.allowSelfSignedTls);
        ed.apply();
    }

    public static String getServerUrl(Context context) {
        ServerProfile active = getActiveProfile(context);
        return active != null ? active.url : "";
    }

    public static boolean isAllowSelfSignedTls(Context context) {
        ServerProfile active = getActiveProfile(context);
        return active != null && active.allowSelfSignedTls;
    }

    public static boolean isResidentEnabled(Context context) {
        return prefs(context).getBoolean(KEY_RESIDENT_ENABLED, true);
    }

    public static void setResidentEnabled(Context context, boolean enabled) {
        prefs(context).edit().putBoolean(KEY_RESIDENT_ENABLED, enabled).apply();
    }

    public static boolean isNotifyInForeground(Context context) {
        return prefs(context).getBoolean(KEY_NOTIFY_IN_FOREGROUND, false);
    }

    public static void setNotifyInForeground(Context context, boolean enabled) {
        prefs(context).edit().putBoolean(KEY_NOTIFY_IN_FOREGROUND, enabled).apply();
    }

    public static boolean isBackgroundTtsEnabled(Context context) {
        return prefs(context).getBoolean(KEY_BACKGROUND_TTS, false);
    }

    public static void setBackgroundTtsEnabled(Context context, boolean enabled) {
        prefs(context).edit().putBoolean(KEY_BACKGROUND_TTS, enabled).apply();
    }

    public static boolean isDisconnectOnLockEnabled(Context context) {
        return prefs(context).getBoolean(KEY_DISCONNECT_ON_LOCK, true);
    }

    public static void setDisconnectOnLockEnabled(Context context, boolean enabled) {
        prefs(context).edit().putBoolean(KEY_DISCONNECT_ON_LOCK, enabled).apply();
    }

    public static int getScreenTimeoutMinutes(Context context) {
        int val = prefs(context).getInt(KEY_SCREEN_TIMEOUT_MIN, DEFAULT_SCREEN_TIMEOUT_MINUTES);
        if (val < 5 || val > 30) return DEFAULT_SCREEN_TIMEOUT_MINUTES;
        return val;
    }

    public static void setScreenTimeoutMinutes(Context context, int minutes) {
        int clamped = Math.max(5, Math.min(30, minutes));
        prefs(context).edit().putInt(KEY_SCREEN_TIMEOUT_MIN, clamped).apply();
    }

    /**
     * 规范化服务地址：自动补全 http://，校验协议仅为 http/https 且 host 非空，去除末尾斜杠。
     */
    public static String normalizeServerUrl(String raw) {
        if (raw == null) return "";
        String trimmed = raw.trim();
        if (trimmed.isEmpty()) return "";
        if (!trimmed.startsWith("http://") && !trimmed.startsWith("https://")) {
            trimmed = "http://" + trimmed;
        }
        Uri uri = Uri.parse(trimmed);
        String scheme = uri.getScheme();
        String host = uri.getHost();
        if (scheme == null || host == null || host.trim().isEmpty()) {
            return "";
        }
        String lowerScheme = scheme.toLowerCase();
        if (!"http".equals(lowerScheme) && !"https".equals(lowerScheme)) {
            return "";
        }
        while (trimmed.endsWith("/")) {
            trimmed = trimmed.substring(0, trimmed.length() - 1);
        }
        return trimmed;
    }

    public static String buildApiUrl(String baseUrl, String path) {
        String normalized = normalizeServerUrl(baseUrl);
        if (normalized.isEmpty()) return "";
        String suffix = path.startsWith("/") ? path : "/" + path;
        return normalized + suffix;
    }

    public static String buildWsUrl(String baseUrl) {
        String normalized = normalizeServerUrl(baseUrl);
        if (normalized.isEmpty()) return "";
        if (normalized.startsWith("https://")) {
            return "wss://" + normalized.substring("https://".length()) + "/ws";
        }
        return "ws://" + normalized.substring("http://".length()) + "/ws";
    }

    public static String formatDisplayHost(String baseUrl) {
        String normalized = normalizeServerUrl(baseUrl);
        if (normalized.isEmpty()) return "未配置服务地址";
        Uri uri = Uri.parse(normalized);
        String host = uri.getHost();
        int port = uri.getPort();
        if (host == null) return normalized;
        return port > 0 ? host + ":" + port : host;
    }
}
