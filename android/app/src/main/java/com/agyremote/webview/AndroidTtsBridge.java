package com.agyremote.webview;

import android.app.KeyguardManager;
import android.content.Context;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.PowerManager;
import android.os.VibrationEffect;
import android.os.Vibrator;
import android.os.VibratorManager;
import android.speech.tts.TextToSpeech;
import android.speech.tts.UtteranceProgressListener;
import android.speech.tts.Voice;
import android.webkit.JavascriptInterface;
import android.webkit.WebView;

import org.json.JSONArray;
import org.json.JSONObject;

import java.util.ArrayList;
import java.util.List;
import java.util.Locale;
import java.util.Set;

/**
 * 将 Android 原生 TextToSpeech 桥接给 WebView（挂载为 window.AgyAndroidTTS），
 * 解决 Android WebView 内核默认不提供 window.speechSynthesis 的问题。
 */
public final class AndroidTtsBridge {
    private static final int MAX_CHUNK_CHARS = 150;
    private final Context appContext;
    private final Handler mainHandler = new Handler(Looper.getMainLooper());
    private final WebView webView;
    private volatile TextToSpeech tts;
    private volatile boolean ready = false;
    private volatile boolean userStopped = false;

    public AndroidTtsBridge(Context context, WebView webView) {
        this.appContext = context.getApplicationContext();
        this.webView = webView;
        this.tts = new TextToSpeech(this.appContext, status -> {
            if (status == TextToSpeech.SUCCESS) {
                TextToSpeech engine = this.tts;
                if (engine != null) {
                    int langResult = engine.setLanguage(Locale.CHINA);
                    if (langResult == TextToSpeech.LANG_MISSING_DATA || langResult == TextToSpeech.LANG_NOT_SUPPORTED) {
                        engine.setLanguage(Locale.CHINESE);
                    }
                    engine.setOnUtteranceProgressListener(new UtteranceProgressListener() {
                        @Override
                        public void onStart(String utteranceId) {}

                        @Override
                        public void onDone(String utteranceId) {
                            if (utteranceId != null && !utteranceId.contains("#part")) {
                                dispatchJsEvent(utteranceId, "done", "");
                            }
                        }

                        @Override
                        @Deprecated
                        public void onError(String utteranceId) {
                            dispatchJsEvent(stripPartSuffix(utteranceId), "error", "Android TTS 播报异常");
                        }

                        @Override
                        public void onError(String utteranceId, int errorCode) {
                            dispatchJsEvent(stripPartSuffix(utteranceId), "error", "Android TTS 错误码: " + errorCode);
                        }

                        @Override
                        public void onStop(String utteranceId, boolean interrupted) {
                            if (interrupted && !userStopped) {
                                dispatchJsEvent(stripPartSuffix(utteranceId), "stopped", "");
                            }
                        }
                    });
                    ready = true;
                }
            }
        });
    }

    @JavascriptInterface
    public boolean isReady() {
        return ready && tts != null;
    }

    @JavascriptInterface
    public boolean isForeground() {
        return MainActivity.isForeground;
    }

    @JavascriptInterface
    public boolean isScreenUnlocked() {
        return isDeviceScreenUnlocked(appContext);
    }

    @JavascriptInterface
    public boolean isBackgroundTtsEnabled() {
        return AppConfig.isBackgroundTtsEnabled(appContext);
    }

    @JavascriptInterface
    public void vibrate(int durationMs) {
        int clamped = Math.max(15, Math.min(300, durationMs));
        try {
            Vibrator vibrator = null;
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                VibratorManager vm = (VibratorManager) appContext.getSystemService(Context.VIBRATOR_MANAGER_SERVICE);
                if (vm != null) {
                    vibrator = vm.getDefaultVibrator();
                }
            } else {
                vibrator = (Vibrator) appContext.getSystemService(Context.VIBRATOR_SERVICE);
            }
            if (vibrator == null || !vibrator.hasVibrator()) return;
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                vibrator.vibrate(VibrationEffect.createOneShot(clamped, VibrationEffect.DEFAULT_AMPLITUDE));
            } else {
                //noinspection deprecation
                vibrator.vibrate(clamped);
            }
        } catch (Exception ignored) {
            // 忽略无震动权限或硬件不支持异常
        }
    }

    public static boolean isDeviceScreenUnlocked(Context context) {
        try {
            PowerManager pm = (PowerManager) context.getSystemService(Context.POWER_SERVICE);
            if (pm != null && !pm.isInteractive()) {
                return false;
            }
            KeyguardManager km = (KeyguardManager) context.getSystemService(Context.KEYGUARD_SERVICE);
            if (km != null && km.isKeyguardLocked()) {
                return false;
            }
            return true;
        } catch (Exception ignored) {
            return true;
        }
    }

    private static String stripPartSuffix(String utteranceId) {
        if (utteranceId == null) return "";
        int idx = utteranceId.indexOf("#part");
        return idx >= 0 ? utteranceId.substring(0, idx) : utteranceId;
    }

    public static List<String> splitForEngine(String text) {
        List<String> chunks = new ArrayList<>();
        String clean = text == null ? "" : text.trim();
        if (clean.isEmpty()) return chunks;
        if (clean.length() <= MAX_CHUNK_CHARS) {
            chunks.add(clean);
            return chunks;
        }
        int start = 0;
        int len = clean.length();
        while (start < len) {
            int end = Math.min(len, start + MAX_CHUNK_CHARS);
            if (end < len) {
                int splitAt = -1;
                for (int i = end; i > start + 40; i--) {
                    char c = clean.charAt(i - 1);
                    if (c == '。' || c == '！' || c == '？' || c == '；' || c == '，' || c == ',' || c == ';' || c == ' ') {
                        splitAt = i;
                        break;
                    }
                }
                if (splitAt > start) end = splitAt;
            }
            String part = clean.substring(start, end).trim();
            if (!part.isEmpty()) chunks.add(part);
            start = end;
        }
        return chunks;
    }

    @JavascriptInterface
    public String listVoices() {
        JSONArray arr = new JSONArray();
        TextToSpeech engine = this.tts;
        if (!ready || engine == null) return "[]";
        try {
            Set<Voice> all = engine.getVoices();
            if (all == null) return "[]";
            List<Voice> zhVoices = new ArrayList<>();
            List<Voice> others = new ArrayList<>();
            for (Voice v : all) {
                if (v == null || v.getName() == null) continue;
                Locale loc = v.getLocale();
                if (loc != null && "zh".equalsIgnoreCase(loc.getLanguage())) {
                    zhVoices.add(v);
                } else {
                    others.add(v);
                }
            }
            List<Voice> chosen = zhVoices.isEmpty() ? others : zhVoices;
            for (Voice v : chosen) {
                JSONObject item = new JSONObject();
                Locale loc = v.getLocale();
                String tag = loc != null ? loc.toLanguageTag() : "zh-CN";
                item.put("name", v.getName());
                item.put("locale", tag);
                item.put("locale_name", loc != null ? loc.getDisplayName(Locale.CHINA) : "Android 语音");
                arr.put(item);
                if (arr.length() >= 24) break;
            }
        } catch (Exception ignored) {
            return "[]";
        }
        return arr.toString();
    }

    @JavascriptInterface
    public boolean speak(String utteranceId, String text, float rate, float volume, String voiceName) {
        TextToSpeech engine = this.tts;
        if (!ready || engine == null || text == null || text.trim().isEmpty()) {
            return false;
        }
        try {
            float safeRate = Math.min(2.0f, Math.max(0.5f, Float.isFinite(rate) ? rate : 1.2f));
            float safeVol = Math.min(1.0f, Math.max(0.0f, Float.isFinite(volume) ? volume : 1.0f));
            engine.setSpeechRate(safeRate);
            if (voiceName != null && !voiceName.trim().isEmpty()) {
                Set<Voice> voices = engine.getVoices();
                if (voices != null) {
                    for (Voice v : voices) {
                        if (v != null && voiceName.trim().equals(v.getName())) {
                            engine.setVoice(v);
                            break;
                        }
                    }
                }
            }
            Bundle params = new Bundle();
            params.putFloat(TextToSpeech.Engine.KEY_PARAM_VOLUME, safeVol);
            List<String> chunks = splitForEngine(text.trim());
            if (chunks.isEmpty()) return false;
            userStopped = false;
            int res = TextToSpeech.SUCCESS;
            for (int i = 0; i < chunks.size(); i++) {
                boolean isLast = (i == chunks.size() - 1);
                String partId = isLast ? utteranceId : (utteranceId + "#part" + i);
                int queueMode = (i == 0) ? TextToSpeech.QUEUE_FLUSH : TextToSpeech.QUEUE_ADD;
                res = engine.speak(chunks.get(i), queueMode, params, partId);
                if (res != TextToSpeech.SUCCESS) return false;
            }
            return res == TextToSpeech.SUCCESS;
        } catch (Exception exc) {
            return false;
        }
    }

    @JavascriptInterface
    public void stop() {
        userStopped = true;
        TextToSpeech engine = this.tts;
        if (engine != null) {
            try {
                engine.stop();
            } catch (Exception ignored) {
                // ignore
            }
        }
    }

    public void shutdown() {
        ready = false;
        TextToSpeech engine = this.tts;
        this.tts = null;
        if (engine != null) {
            try {
                engine.stop();
                engine.shutdown();
            } catch (Exception ignored) {
                // ignore
            }
        }
    }

    private void dispatchJsEvent(String utteranceId, String eventType, String message) {
        String js = "window.__agyAndroidTTSEvent && window.__agyAndroidTTSEvent("
                + JSONObject.quote(utteranceId != null ? utteranceId : "") + ","
                + JSONObject.quote(eventType) + ","
                + JSONObject.quote(message != null ? message : "") + ");";
        mainHandler.post(() -> {
            try {
                webView.evaluateJavascript(js, null);
            } catch (Exception ignored) {
                // WebView 已销毁时忽略
            }
        });
    }
}
