package com.agyremote.webview;

import java.net.HttpURLConnection;
import java.security.SecureRandom;
import java.security.cert.X509Certificate;

import javax.net.ssl.HostnameVerifier;
import javax.net.ssl.HttpsURLConnection;
import javax.net.ssl.SSLContext;
import javax.net.ssl.SSLSocketFactory;
import javax.net.ssl.TrustManager;
import javax.net.ssl.X509TrustManager;

/**
 * 局域网自签名 HTTPS 证书可选支持（仅在用户主动勾选开关时启用）。
 */
public final class TlsHelper {
    private TlsHelper() {}

    public static SSLSocketFactory createTrustAllSocketFactory() throws Exception {
        TrustManager[] trustAll = new TrustManager[]{
                new X509TrustManager() {
                    @Override
                    public void checkClientTrusted(X509Certificate[] chain, String authType) {}

                    @Override
                    public void checkServerTrusted(X509Certificate[] chain, String authType) {}

                    @Override
                    public X509Certificate[] getAcceptedIssuers() {
                        return new X509Certificate[0];
                    }
                }
        };
        SSLContext ctx = SSLContext.getInstance("TLS");
        ctx.init(null, trustAll, new SecureRandom());
        return ctx.getSocketFactory();
    }

    public static HostnameVerifier createTrustAllHostnameVerifier() {
        return (hostname, session) -> true;
    }

    public static void applyIfNeeded(HttpURLConnection conn, boolean allowSelfSigned) {
        if (!allowSelfSigned || !(conn instanceof HttpsURLConnection)) {
            return;
        }
        try {
            HttpsURLConnection https = (HttpsURLConnection) conn;
            https.setSSLSocketFactory(createTrustAllSocketFactory());
            https.setHostnameVerifier(createTrustAllHostnameVerifier());
        } catch (Exception ignored) {
            // 回退系统默认 TLS 校验
        }
    }
}
