package com.agyremote.webview;

import android.net.Uri;
import android.util.Base64;

import java.io.BufferedInputStream;
import java.io.ByteArrayOutputStream;
import java.io.EOFException;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.InetSocketAddress;
import java.net.Socket;
import java.nio.charset.StandardCharsets;
import java.security.SecureRandom;

import javax.net.ssl.SSLSocket;
import javax.net.ssl.SSLSocketFactory;

/**
 * 轻量纯 Java RFC6455 WebSocket 客户端，支持 ws:// 与 wss://（含可选自签证书）。
 */
public final class SimpleWebSocketClient {
    public interface Listener {
        void onOpen();

        void onMessage(String text);

        void onClosed(String reason);
    }

    private final String wsUrl;
    private final boolean allowSelfSignedTls;
    private final Listener listener;
    private final SecureRandom random = new SecureRandom();
    private final Object writeLock = new Object();

    private volatile boolean closed = false;
    private volatile Socket socket;
    private volatile OutputStream out;

    public SimpleWebSocketClient(String wsUrl, boolean allowSelfSignedTls, Listener listener) {
        this.wsUrl = wsUrl;
        this.allowSelfSignedTls = allowSelfSignedTls;
        this.listener = listener;
    }

    public void connectBlocking() {
        try {
            Uri uri = Uri.parse(wsUrl);
            String scheme = uri.getScheme() == null ? "ws" : uri.getScheme().toLowerCase();
            boolean isWss = "wss".equals(scheme);
            String host = uri.getHost();
            if (host == null || host.isEmpty()) {
                throw new IOException("无效的 WebSocket 主机地址");
            }
            int port = uri.getPort();
            if (port <= 0) {
                port = isWss ? 443 : 80;
            }
            String path = uri.getEncodedPath();
            if (path == null || path.isEmpty()) {
                path = "/ws";
            }
            if (uri.getEncodedQuery() != null && !uri.getEncodedQuery().isEmpty()) {
                path = path + "?" + uri.getEncodedQuery();
            }

            Socket sock;
            if (isWss) {
                SSLSocketFactory factory = allowSelfSignedTls
                        ? TlsHelper.createTrustAllSocketFactory()
                        : (SSLSocketFactory) SSLSocketFactory.getDefault();
                SSLSocket ssl = (SSLSocket) factory.createSocket();
                ssl.connect(new InetSocketAddress(host, port), 10_000);
                ssl.startHandshake();
                sock = ssl;
            } else {
                sock = new Socket();
                sock.connect(new InetSocketAddress(host, port), 10_000);
            }
            sock.setSoTimeout(45_000);
            this.socket = sock;
            this.out = sock.getOutputStream();
            BufferedInputStream in = new BufferedInputStream(sock.getInputStream());

            byte[] nonce = new byte[16];
            random.nextBytes(nonce);
            String secKey = Base64.encodeToString(nonce, Base64.NO_WRAP);
            String hostHeader = ((isWss && port == 443) || (!isWss && port == 80)) ? host : (host + ":" + port);

            String handshake = "GET " + path + " HTTP/1.1\r\n"
                    + "Host: " + hostHeader + "\r\n"
                    + "Upgrade: websocket\r\n"
                    + "Connection: Upgrade\r\n"
                    + "Sec-WebSocket-Key: " + secKey + "\r\n"
                    + "Sec-WebSocket-Version: 13\r\n\r\n";
            synchronized (writeLock) {
                out.write(handshake.getBytes(StandardCharsets.US_ASCII));
                out.flush();
            }

            String statusLine = readHttpHeaderBlock(in);
            if (!statusLine.contains(" 101 ")) {
                throw new IOException("WebSocket 握手失败: " + statusLine);
            }
            listener.onOpen();
            readLoop(in);
        } catch (Exception exc) {
            if (!closed) {
                listener.onClosed(exc.getMessage() != null ? exc.getMessage() : "连接中断");
            }
        } finally {
            closeQuietly();
        }
    }

    public boolean sendText(String text) {
        if (closed || out == null) return false;
        try {
            sendFrame(0x1, text.getBytes(StandardCharsets.UTF_8));
            return true;
        } catch (IOException exc) {
            closeQuietly();
            return false;
        }
    }

    public void close() {
        closed = true;
        closeQuietly();
    }

    private void closeQuietly() {
        Socket s = this.socket;
        this.socket = null;
        this.out = null;
        if (s != null) {
            try {
                s.close();
            } catch (IOException ignored) {
                // ignore
            }
        }
    }

    private static String readHttpHeaderBlock(InputStream in) throws IOException {
        ByteArrayOutputStream buf = new ByteArrayOutputStream();
        int prev1 = -1, prev2 = -1, prev3 = -1;
        while (true) {
            int b = in.read();
            if (b == -1) throw new EOFException("握手阶段连接意外关闭");
            buf.write(b);
            if (buf.size() > 16 * 1024) throw new IOException("响应头过大");
            if (prev3 == '\r' && prev2 == '\n' && prev1 == '\r' && b == '\n') {
                break;
            }
            prev3 = prev2;
            prev2 = prev1;
            prev1 = b;
        }
        String headers = buf.toString(StandardCharsets.US_ASCII.name());
        int nl = headers.indexOf("\r\n");
        return nl > 0 ? headers.substring(0, nl) : headers;
    }

    private void readLoop(InputStream in) throws IOException {
        ByteArrayOutputStream fragmented = new ByteArrayOutputStream();
        int fragmentedOpcode = 0;

        while (!closed) {
            int b0 = in.read();
            if (b0 == -1) break;
            int b1 = in.read();
            if (b1 == -1) break;

            boolean fin = (b0 & 0x80) != 0;
            int opcode = b0 & 0x0F;
            boolean masked = (b1 & 0x80) != 0;
            long len = b1 & 0x7F;
            if (len == 126) {
                int hi = readByteOrEof(in);
                int lo = readByteOrEof(in);
                len = ((hi & 0xFFL) << 8) | (lo & 0xFFL);
            } else if (len == 127) {
                len = 0;
                for (int i = 0; i < 8; i++) {
                    len = (len << 8) | (readByteOrEof(in) & 0xFFL);
                }
            }
            if (len > 4 * 1024 * 1024) {
                throw new IOException("WebSocket 帧长度超限");
            }
            byte[] maskKey = null;
            if (masked) {
                maskKey = new byte[4];
                readFully(in, maskKey);
            }
            byte[] payload = new byte[(int) len];
            readFully(in, payload);
            if (masked && maskKey != null) {
                for (int i = 0; i < payload.length; i++) {
                    payload[i] = (byte) (payload[i] ^ maskKey[i & 3]);
                }
            }

            if (opcode == 0x8) { // Close
                listener.onClosed("服务端关闭连接");
                break;
            } else if (opcode == 0x9) { // Ping -> Pong
                sendFrame(0xA, payload);
            } else if (opcode == 0xA) { // Pong
                // ignore
            } else if (opcode == 0x1 || opcode == 0x0) {
                if (opcode == 0x1) {
                    fragmented.reset();
                    fragmentedOpcode = 0x1;
                }
                if (fragmentedOpcode == 0x1) {
                    fragmented.write(payload);
                    if (fin) {
                        String msg = fragmented.toString(StandardCharsets.UTF_8.name());
                        fragmented.reset();
                        fragmentedOpcode = 0;
                        listener.onMessage(msg);
                    }
                }
            }
        }
    }

    private void sendFrame(int opcode, byte[] payload) throws IOException {
        OutputStream stream = this.out;
        if (stream == null) throw new IOException("连接已断开");
        byte[] mask = new byte[4];
        random.nextBytes(mask);
        ByteArrayOutputStream frame = new ByteArrayOutputStream(payload.length + 14);
        frame.write(0x80 | (opcode & 0x0F));
        int len = payload.length;
        if (len <= 125) {
            frame.write(0x80 | len);
        } else if (len <= 65535) {
            frame.write(0x80 | 126);
            frame.write((len >>> 8) & 0xFF);
            frame.write(len & 0xFF);
        } else {
            frame.write(0x80 | 127);
            for (int i = 7; i >= 0; i--) {
                frame.write((int) ((len >>> (i * 8)) & 0xFF));
            }
        }
        frame.write(mask);
        for (int i = 0; i < payload.length; i++) {
            frame.write(payload[i] ^ mask[i & 3]);
        }
        synchronized (writeLock) {
            stream.write(frame.toByteArray());
            stream.flush();
        }
    }

    private static int readByteOrEof(InputStream in) throws IOException {
        int b = in.read();
        if (b == -1) throw new EOFException("数据流提前结束");
        return b;
    }

    private static void readFully(InputStream in, byte[] buf) throws IOException {
        int offset = 0;
        while (offset < buf.length) {
            int n = in.read(buf, offset, buf.length - offset);
            if (n == -1) throw new EOFException("数据帧读取不完整");
            offset += n;
        }
    }
}
