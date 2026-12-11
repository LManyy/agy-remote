# agy-remote P4 阶段详细设计文档：语音播报、本地翻译、部署集成与 Android 适配

> **文档状态**：定稿（交付实现 Agent / Codex 执行依据）  
> **前置文档**：实施前必须先阅读 [p1-framework-design.md](p1-framework-design.md)、[p2-acp-design.md](p2-acp-design.md)、[p3-design.md](p3-design.md) 以及现有源码，严格沿用现有架构分层与编码风格。

---

## 1. 阶段目标与架构边界

### 1.1 P4 交付范围

本阶段在 P1–P3 已验收的纯 ACP 架构之上，补齐以下 4 大能力模块：

1. **后端配置扩展与共享 HTTP 客户端**：在启动配置中接入 `tts_url` / `tts_engine` / `tts_voice` / `translate_url` / `translate_model`，基于工作区已有 `hyper` / `hyper-util` 实现零新增外部依赖的轻量 HTTP 客户端。
2. **Waydroid TTS 代理与前端语音播报调度**：后端代理本机 Waydroid `tts-server-android` 服务并提供朗读文本预处理与分段接口；前端完整恢复 PC 端 WAV 分段预取播报（`SegmentAudioPlayer`）与移动端/Android 原生系统播报（`SystemSpeechPlayer`）。
3. **本地混元翻译网关对接**：后端对接 `../local-translate/` 提供的 `HY-MT1.5-1.8B` HTTP 网关（默认 `http://127.0.0.1:8787`），支持并发发起翻译请求、内存 LRU 去重缓存与冷启动超时容错；前端接入思考摘要自动翻译与译文展示。
4. **部署脚本、systemd 用户单元与 Android 客户端适配**：提供 `install.sh`（严格不自动启停服务）、`systemd/agy-remote.service`、后端 `POST /api/v1/service/restart` 远程重启端点，以及 Android `RemoteMonitorService.java` 全面迁移至新版 ACP WebSocket 事件并完成 APK 离线构建。

### 1.2 非目标与红线约束

- **不涉及 P5 内容**：账号 5h/7d 配额采集与外部手动终端只读监控留在 P5，`GET /api/v1/quota` 与 `GET /api/v1/queue` 维持现有占位行为。
- **零新增外部网络依赖（强制）**：
  - 后端禁止引入 `reqwest` 等不在 `backend/Cargo.lock` 中的新 crate，必须复用工作区已锁定的 `http`、`http-body-util`、`hyper`、`hyper-util`、`bytes`；确保 `cargo test --offline` 与 `cargo clippy --offline` 通过。
  - 前端禁止新增 npm 依赖。
- **代码风格锁死（强制）**：
  - Rust 统一 **2 空格缩进**（禁止执行 `cargo fmt` 全量重排）；链式调用 `>= 3` 节点跨行对齐；枚举/结构体字段带 `///` 中文文档注释；`match` 分支使用 `// --- 分支说明 ---` 分隔；禁止在业务代码中使用 `unwrap()` / `expect()`。
  - 遵循 5 层全链路日志规范：关键入口与结果打 `info!`，请求/上游详细参数打 `debug!`（使用 `crate::logging::truncate_log` 截断超长文本），上游异常/降级/超时打 `warn!` 或 `error!`。
  - 严禁使用黑话与非正式口语词（如「清洗」「落地」「赋能」「抓手」「闭环」「结案」「刷盘」「背压」「强杀」「卡死」「落库」等），统一使用正式技术词汇（`normalize` / `filter` / `prepare` / `terminate` / `blocked` 等）。
  - 严禁写入 `~/.gemini/` 或系统 `/tmp/`。

---

## 2. 总体架构与核心时序

### 2.1 P4 模块关系图

```mermaid
flowchart LR
  Web["Web 前端 / Android WebView"]
  AndroidSvc["Android RemoteMonitorService"]
  Server["remote-server (Axum)"]
  HttpCli["Shared HttpClient (hyper-util)"]
  TtsMod["tts.rs (文本预处理 + 串行许可)"]
  TransMod["translate.rs (LRU 缓存 + 并发许可)"]
  Waydroid["Waydroid tts-server-android\n(默认配置 tts_url)"]
  LocalTrans["local-translate 网关\n(默认 127.0.0.1:8787)"]

  Web -->|"REST: /api/v1/tts/*, /api/v1/translate*"| Server
  Web <-->|"WS: turn_finished / approval_requested"| Server
  AndroidSvc <-->|"WS: session_updated / turn_* / approval_*"| Server
  Server --> TtsMod
  Server --> TransMod
  TtsMod --> HttpCli
  TransMod --> HttpCli
  HttpCli -->|"GET /api/engines, /api/voices, /api/tts"| Waydroid
  HttpCli -->|"GET /health, POST /translate (并发提交)"| LocalTrans
```

### 2.2 PC 端 TTS 分段预取与播放时序

```mermaid
sequenceDiagram
  participant User as 用户 / 自动播报
  participant Store as remoteStore.ts
  participant Player as SegmentAudioPlayer
  participant API as remote-server (/api/v1/tts/*)
  participant TTS as Waydroid tts-server-android

  User->>Store: 触发朗读 (turn_finished 或点击按钮)
  Store->>Store: 本地切分或过滤空段落 (segments[0..N])
  Store->>API: POST /api/v1/tts/synthesize (segment[0])
  API->>API: 获取 Semaphore(1) 许可
  API->>TTS: GET /api/tts?engine=...&rate=...&pitch=100&text=...
  TTS-->>API: 200 OK (RIFF WAV bytes)
  API-->>Store: 200 OK (audio/wav Blob)
  Store->>Player: playBlob(blob[0], volume)
  par 播放当前段的同时预取下一段
    Store->>API: POST /api/v1/tts/synthesize (segment[1])
    API->>TTS: GET /api/tts?text=segment[1]
    TTS-->>API: 200 OK (WAV)
    API-->>Store: 缓存 blob[1]
  end
  Player-->>Store: onEnded()
  Store->>Player: 立即播放已预取的 blob[1]
```

### 2.3 本地翻译并发发起与去重缓存时序

```mermaid
sequenceDiagram
  participant Feed as MessageFeed / remoteStore
  participant API as remote-server (/api/v1/translate)
  participant Svc as TranslateService
  participant GW as local-translate (127.0.0.1:8787)

  Feed->>API: 并发发起 N 条非中文思考摘要翻译
  API->>Svc: translate(text, target_lang, model)
  alt 命中内存 LRU 缓存
    Svc-->>API: 直接返回 cached=true
  else 未命中缓存
    Svc->>Svc: 获取并发许可 Semaphore(8)
    Svc->>GW: POST /translate (timeout=90s)
    Note right of GW: 网关内部 TranslationScheduler\n按优先级队列排队并串行/槽位推理\n首次冷启动自动加载模型，闲时卸载
    GW-->>Svc: 200 OK { translation, model, short_circuited }
    Svc->>Svc: 写入 LRU 缓存 (上限 256 条)
    Svc-->>API: 返回译文 (cached=false)
  end
  API-->>Feed: 200 OK { translation, cached }
```

---

## 3. 后端详细设计

### 3.1 工作区依赖调整

仅启用 `backend/Cargo.lock` 中已存在的 crate，不新增任何外部包：

- [backend/Cargo.toml](file:///work/Projects/agy-remote/backend/Cargo.toml) `[workspace.dependencies]` 增加：
  - `bytes = "1"`
  - `http = "1"`
  - `http-body-util = "0.1"`
  - `hyper = { version = "1", features = ["client", "http1"] }`
  - `hyper-util = { version = "0.1", features = ["client-legacy", "http1", "tokio"] }`
- [backend/crates/remote-server/Cargo.toml](file:///work/Projects/agy-remote/backend/crates/remote-server/Cargo.toml) `[dependencies]` 引用上述 5 个 `.workspace = true`。

### 3.2 启动配置扩展（`backend/crates/remote-server/src/config.rs`）

优先级保持不变：`CLI 参数 > 环境变量 > <data_dir>/config.json > 默认值`。

在 `CliArgs`、`FileConfig`、`EnvOverrides`、`AppConfig` 中同步新增以下 5 项：

1. `tts_url: Option<String>`
   - CLI：`--tts-url <URL>`
   - 环境变量：`AGY_REMOTE_TTS_URL`
   - `config.json`：`tts_url`
   - 默认值：`None`（未配置或空字符串视为未启用 TTS；配置时自动去除尾部 `/`）
2. `tts_engine: String`
   - CLI：`--tts-engine <ENGINE>`
   - 环境变量：`AGY_REMOTE_TTS_ENGINE`
   - `config.json`：`tts_engine`
   - 默认值：`"com.google.android.tts"`
3. `tts_voice: Option<String>`
   - CLI：`--tts-voice <VOICE>`
   - 环境变量：`AGY_REMOTE_TTS_VOICE`
   - `config.json`：`tts_voice`
   - 默认值：`None`（留空则透传前端所选音色或使用上游默认音色）
4. `translate_url: Option<String>`
   - CLI：`--translate-url <URL>`
   - 环境变量：`AGY_REMOTE_TRANSLATE_URL`
   - `config.json`：`translate_url`
   - 默认值：`Some("http://127.0.0.1:8787".to_string())`（显式配置为空字符串 `""` 或 `"off"` 时关闭本地翻译；自动去除尾部 `/`）
5. `translate_model: Option<String>`
   - CLI：`--translate-model <MODEL>`
   - 环境变量：`AGY_REMOTE_TRANSLATE_MODEL`
   - `config.json`：`translate_model`
   - 默认值：`None`（留空由 `local-translate` 网关使用其默认模型，如 `q4`）

校验规则：
- 若 `tts_url` 非空，必须以 `http://` 开头（Waydroid 内网 HTTP 服务），否则配置加载报错快速失败。
- 若 `translate_url` 非空，必须以 `http://` 开头，否则配置加载报错快速失败。
- `config.rs` 单元测试补充上述 5 项的默认值、文件读取、环境变量覆盖与 CLI 覆盖断言。

### 3.3 共享轻量 HTTP 客户端（`backend/crates/remote-server/src/http_client.rs`）

新建独立模块 `http_client.rs`，供 `tts.rs` 与 `translate.rs` 复用：

- 底层类型：`hyper_util::client::legacy::Client<HttpConnector, Full<Bytes>>`（使用 `TokioExecutor::new()`，自动维护 HTTP/1.1 连接池）。
- 统一错误枚举 `HttpClientError`（使用 `thiserror::Error`）：
  - `InvalidUrl(String)`
  - `Timeout(Duration)`
  - `Transport(String)`
  - `UpstreamStatus { status: u16, body: String }`
  - `Decode(String)`
- 提供 3 个核心异步方法：
  1. `pub async fn get_bytes(&self, url: &str, timeout: Duration) -> Result<Bytes, HttpClientError>`
  2. `pub async fn get_json<T: DeserializeOwned>(&self, url: &str, timeout: Duration) -> Result<T, HttpClientError>`
  3. `pub async fn post_json<B: Serialize, T: DeserializeOwned>(&self, url: &str, body: &B, timeout: Duration) -> Result<T, HttpClientError>`
- 响应体读取上限保护：`MAX_UPSTREAM_BODY_BYTES = 16 * 1024 * 1024`（16 MiB，足以容纳单段 WAV 音频，防止异常上游耗尽内存）。
- 额外提供简单安全的 URL Query 百分号编码辅助函数 `pub fn percent_encode_query(input: &str) -> String`（遵循 RFC 3986，保留 `A-Z a-z 0-9 - _ . ~`，其余字节编码为 `%XX`），避免手动拼接中文文本参数出错。

### 3.4 Waydroid TTS 服务层与路由（`tts.rs` & `routes/tts.rs`）

#### 3.4.1 协议核对（已实测 `~/bin/waydroid-tts/tts_client.py`）

- 健康检查：`GET {tts_url}/api/engines`，HTTP 200 且响应非空即在线（超时 `3s`）。
- 音色列表：`GET {tts_url}/api/voices?engine={engine}`（超时 `5s`），返回 JSON 数组（或 `{"data": [...]}` 兼容提取），每项提取 `name`、`locale`、`localeName`、`installed`（或 `features` 不含 `notInstalled`）；优先筛选 `locale` 以 `zh` 开头且已安装的音色，按 `name` 排序；若筛选为空则回退返回全部已安装音色。
- 音频合成：`GET {tts_url}/api/tts?engine={engine}&rate={rate}&pitch={pitch}&text={encoded_text}[&voice={encoded_voice}]`（超时 `30s`）。
  - 语速映射：`speed` clamp 到 `[1.0, 2.0]`（未传默认 `1.2`），`rate = (50.0 + speed * 10.0).round() as i32`（范围 `60 ~ 70`）。
  - 音调：`pitch` clamp 到 `[1, 300]`（未传默认 `100`）。
  - 返回校验：字节流必须非空且以 `b"RIFF"` 开头，否则视为上游响应异常返回错误。
- 串行调度：`TtsService` 持有 `synth_gate: Arc<Semaphore>`（初始许可 `1`），仅包裹 `/api/tts` 合成调用，保证 Waydroid `tts-server-android` 不会并发冲突；若前端中止请求（`AbortController`），Axum 取消 Future 自动释放许可。

#### 3.4.2 文本朗读预处理与分段函数（`tts.rs`）

- `pub fn normalize_for_tts(raw: &str) -> String`：
  1. 剔除围栏代码块（`` ```...``` ``）并替换为简短提示或空格；
  2. 剔除 Markdown 图片 `![alt](url)`，将链接 `[label](url)` 保留为 `label`；
  3. 剔除裸 URL（`http://...` / `https://...`）；
  4. 去除 Markdown 标题 `#`、引用 `>`、列表前缀 `- ` / `* `、反引号 `` ` ``、粗斜体 `*`/`_`；
  5. 过滤装饰符号、框线、箭头与 Emoji，保留中文、英文字母、数字、小数点、百分号及常用中文/英文标点；
  6. 压缩连续空白并去除中文汉字之间多余空格。
- `pub fn split_tts_segments(raw: &str, max_chars: usize) -> Vec<String>`（默认 `max_chars = 180`）：
  1. 先按换行切分段落，对每段调用 `normalize_for_tts` 过滤空行；
  2. 对超长段落按句末标点（`。！？；.!?;`）切分，若单句仍超过 `max_chars` 则按逗号（`，、,`）或字符数安全切分（严格按 `char` 边界，不破坏 UTF-8 多字节字符）；
  3. 合并过短相邻片段（例如 `< 20` 字且合并后不超过 `max_chars`），减少无谓的 HTTP 往返次数。

#### 3.4.3 后端 REST 端点（`routes/tts.rs`）

替换 `routes/system.rs` 中的 `compat_tts_status_handler` / `compat_tts_voices_handler`，在 `routes/mod.rs` 挂载：

1. `GET /api/v1/tts/status`
   - 返回 `200 OK` JSON：
     ```json
     {
       "enabled": true,
       "online": true,
       "base_url": "http://192.168.240.2:35555",
       "source_dir": "",
       "error": ""
     }
     ```
   - 未配置 `tts_url` 时返回 `enabled: false, online: false, base_url: "", error: "TTS 未配置"`。
   - 已配置但探活失败时返回 `enabled: true, online: false, base_url: "...", error: "<具体原因>"`。
2. `GET /api/v1/tts/voices`
   - 未配置或探测失败时返回 `200 OK` `{"voices": []}`（记录 `warn!` 日志，不抛 500 阻断首屏）。
   - 在线时返回 `{"voices": [{"name": "...", "locale": "zh-CN", "locale_name": "...", "installed": true}]}`。
3. `POST /api/v1/tts/prepare`
   - 请求体：`{"text": String, "max_chars"?: usize}`
   - 响应体：`200 OK` `{"segments": Vec<String>}`
4. `POST /api/v1/tts/synthesize`
   - 请求体：`{"text": String, "speed"?: f64, "voice"?: String, "pitch"?: i32}`
   - 校验：调用 `normalize_for_tts` 后若为空返回 `400 Bad Request` `{"error": "待合成文本为空"}`；未配置 `tts_url` 返回 `503 Service Unavailable` `{"error": "TTS 服务未配置"}`。
   - 成功响应：`200 OK`，`Content-Type: audio/wav`，`Cache-Control: no-store`，Body 为原始 WAV 字节流。
   - 错误映射：`Timeout` -> `504 Gateway Timeout`；`Transport` / `UpstreamStatus` -> `503 Service Unavailable`。

### 3.5 本地翻译服务层与路由（`translate.rs` & `routes/translate.rs`）

#### 3.5.1 协议核对（已实测 `../local-translate/hy_gateway.py`）

- 健康检查：`GET {translate_url}/health`（超时 `2s`），HTTP 200 且 `status == "ok"` 即在线。
- 单条翻译：`POST {translate_url}/translate`（超时 `90s`，兼容首次冷启动加载 `HY-MT1.5-1.8B` 模型与排队等待）：
  - 请求体：`{"text": String, "target_lang": "zh", "model"?: String}`（`model` 为 `None` 时省略该字段，使用网关默认模型）。
  - 响应体：`{"translation": String, "model"?: String, "short_circuited"?: bool, "load_ms"?: f64, "infer_ms"?: f64}`。

#### 3.5.2 并发发起、串行推理适配与缓存设计

本地翻译网关底层推理为串行/有限槽位，但 HTTP 网关层具备 `TranslationScheduler` 队列支持**并发发起请求**。`TranslateService` 设计如下：

1. **允许并发发起，不加全局串行锁**：使用 `Arc<Semaphore>` 限制最大在途并发数为 `8`（防止极端情况下打满本地连接，同时充分支持前端对多条思考摘要并发发起翻译）。
2. **内存 LRU 缓存（上限 256 条）**：
   - 使用 `tokio::sync::Mutex<VecDeque<(String, String)>>` 或 `HashMap` + 顺序队列维护最近 256 条翻译结果，缓存键为 `format!("{target_lang}|{model_key}|{text}")`。
   - 命中缓存直接返回 `cached: true`，不访问网关。
3. **短文本与纯中文快速跳过（可选但推荐）**：
   - 若 `text.trim().is_empty()` 直接返回空串（`short_circuited: true`）。
   - 若不包含任何英文字母（`!text.chars().any(|c| c.is_ascii_alphabetic())`），直接原样返回（`short_circuited: true`），避免不必要的网络往返。
4. **超时与错误映射**：
   - 网关返回 `429`（队列满） -> 透传 `429 Too Many Requests`；
   - 网关返回 `503` 或连接拒绝 -> `503 Service Unavailable`；
   - 超过 `90s` 超时 -> `504 Gateway Timeout`。

#### 3.5.3 后端 REST 端点（`routes/translate.rs`）

1. `GET /api/v1/translate/status`
   - 返回 `200 OK` `{"enabled": bool, "online": bool, "base_url": String, "error": String}`。
2. `POST /api/v1/translate`
   - 请求体：`{"text": String, "target_lang"?: String, "model"?: String}`（`target_lang` 默认 `"zh"`，单次文本上限 `16_000` 字符，超限返回 `400`）。
   - 响应体：`200 OK` `{"translation": String, "cached": bool, "short_circuited": bool, "model": Option<String>}`。

### 3.6 远程重启端点（适配 Android 客户端）

在 `routes/system.rs` 新增并在 `routes/mod.rs` 挂载 `POST /api/v1/service/restart`：

- 调用 `ensure_accepting_new_work(&state)`，若已处于 `Draining` 则返回 `503 service_draining`。
- 记录 `warn!("received remote service restart request, scheduling graceful shutdown")`。
- 立即返回 `202 Accepted` `{"ok": true, "status": "restarting"}`。
- 异步 spawn 任务等待 `150ms`（确保 HTTP 响应完整发送给客户端）后调用 `state.shutdown_token.cancel()`，由现有 P1 两级优雅退出机制排空会话并退出进程，交由 `systemd --user`（`Restart=always`）自动拉起新进程。

### 3.7 `AppState` 与 `health` 更新

- `AppState`（[state.rs](file:///work/Projects/agy-remote/backend/crates/remote-server/src/state.rs)）新增：
  - `pub tts: Arc<TtsService>`
  - `pub translate: Arc<TranslateService>`
- `GET /api/v1/health`（[health.rs](file:///work/Projects/agy-remote/backend/crates/remote-server/src/routes/health.rs)）响应新增 `tts_enabled: state.tts.is_enabled()`、`translate_enabled: state.translate.is_enabled()`。

---

## 4. 前端详细设计

### 4.1 API 客户端扩展（`frontend/src/api/client.ts`）

新增 3 个方法（复用 `resolveTimeout` 与 `AbortController` 超时封装）：

1. `synthesizeTTS(payload: { text: string; speed?: number; voice?: string; pitch?: number }, signal?: AbortSignal): Promise<Blob>`
   - 发送 `POST /api/v1/tts/synthesize`，超时 `35_000ms`；校验 `resp.ok`，失败解析 JSON `error` 抛出，成功返回 `await resp.blob()`。
2. `getTranslateStatus(): Promise<{ enabled: boolean; online: boolean; base_url: string; error?: string }>`
   - 发送 `GET /api/v1/translate/status`，超时 `10_000ms`。
3. `translateText(payload: { text: string; target_lang?: string; model?: string }, signal?: AbortSignal): Promise<{ translation: string; cached: boolean; short_circuited: boolean; model?: string }>`
   - 发送 `POST /api/v1/translate`，超时 `95_000ms`（对齐后端 90s 冷启动容错）。

### 4.2 语音播放调度器（`frontend/src/stores/remoteStore.ts`）

利用已保留在 [audioPlayer.ts](file:///work/Projects/agy-remote/frontend/src/utils/audioPlayer.ts) 中的 `SegmentAudioPlayer`、`SystemSpeechPlayer`、`normalizeForTTS`、`isSystemTTSSupported`、`listSystemTTSVoices`：

1. **状态与引擎选择**：
   - `usingSystemTTS`：移动端 / Android WebView 为 `true`（使用 `SystemSpeechPlayer`），PC 浏览器为 `false`（使用 `SegmentAudioPlayer` + 后端 WAV 代理）。
   - `ttsEnabled`：
     - 当 `usingSystemTTS.value === true` 时：`isSystemTTSSupported()`；
     - 当 `usingSystemTTS.value === false` 时：`Boolean(pcTtsSwitch.value && ttsStatus.value.enabled && ttsStatus.value.online)`。
   - `togglePcTts()`：
     - 开启时将 `pcTtsSwitch = true`、`pcTtsConnState = 'connecting'`，启动 5 秒超时保护并调用 `refreshTTS()`；若 5 秒内未连通或 `online === false`，自动将 `pcTtsSwitch` 复位为 `false`、`pcTtsConnState = 'error'` 并通过 `reportError` 提示。
     - 关闭时立即调用 `stopPlayback()` 停止播放并复位状态。
   - `refreshTTS()`：
     - 移动端模式：直接调用 `listSystemTTSVoices()` 填充 `voices`，设置 `ttsStatus = { enabled: isSystemTTSSupported(), online: isSystemTTSSupported(), base_url: 'system', source_dir: '', error: '' }`；
     - PC 端模式：并行请求 `api.getTTSStatus()` 与 `api.listTTSVoices()`，同步 `pcTtsConnState`。
2. **播放队列与预取**：
   - 队列数据结构：`PlayQueueItem = { key: string; sessionId: string; title: string; segments: string[] }`。
   - 新增状态：`playQueue`、`currentQueueIndex`、`currentSegmentIndex`、`progress`（`{ currentTime, duration }`）、`autoplayBlocked`。
   - 分段提取工具 `splitSegmentsForPlay(raw: string): string[]`：移除代码块、链接、URL、Markdown 标记，调用 `normalizeForTTS` 并按中文句末标点切成 `<= 180` 字片段数组。
   - 核心控制方法：
     - `playTurn(turn: StoredTurn, sessionId: string)`：根据 `settings` 提取待朗读文本（默认朗读 `response_text`，若 `include_thinking` 且有译文则优先取译文），立即清空或切到该条开始播报。
     - `playSegments(segments: string[], meta?: { key?: string; sessionId?: string; title?: string })`：供产物抽屉等场景直接调用。
     - `enqueueTurnIfAutoPlay(turn: StoredTurn)`：在 `turn_finished` 事件触发且 `turn.status === 'done'`、`ttsEnabled.value`、`settings.value.global_auto_play` 且目标会话 `auto_play !== false` 时自动入队（按 `turn.id` 去重，不重复入队）。
     - `togglePlayPause()` / `stopPlayback()` / `playPrev()` / `playNext()` / `setVolume(v)`：完整驱动 `SegmentAudioPlayer` 或 `SystemSpeechPlayer`；PC 端播放第 `i` 段时异步预取第 `i + 1` 段 WAV Blob（切换/停止时用 `AbortController` 立即中止在途合成请求并清理预取缓存）。
   - `TopBar.vue` 已有完整的播放按钮、自动/手动切换、上一条/下一条、进度条、音量、音色与语速下拉，直接复用现有 store 属性与方法名，核对属性名完全一致：
     - 确认 `TopBar.vue` 调用的方法名与响应式属性（`ttsEnabled`, `usingSystemTTS`, `pcTtsSwitch`, `pcTtsConnState`, `isPlaying`, `isPaused`, `isSynthesizing`, `progress`, `volume`, `voices`, `pendingQueueCount` 或队列长度, `togglePcTts`, `togglePlayPause`, `playPrev`, `playNext`, `stopPlayback`, `setVolume`, `refreshTTS`）。

### 4.3 本地思考摘要翻译（`remoteStore.ts` + `MessageFeed.vue` + `SettingsModal.vue`）

1. **自动并发翻译逻辑（`remoteStore.ts`）**：
   - 新增状态：
     - `thinkingTranslations: Ref<Record<number, string>>`（key 为 `turn.id`）
     - `translatingTurnIds: Ref<Set<number>>`
     - `translatedSourceByTurnId: Map<number, string>`（记录已翻译的源文本，流式更新完且文本变化时才重新翻译，避免重复请求）
   - 触发时机：
     - 当 `settings.value.translate_non_zh_summary` 为 `true`，且某条 `StoredTurn` 的 `thinking_text` 非空、包含足够英文字母（例如英文字符占比或连续英文词存在，且尚未翻译该源文本）时，在 `turn_finished` 或展开思考摘要时**并发**调用 `api.translateText({ text: turn.thinking_text, target_lang: 'zh' })`。
     - 翻译失败时仅记录轻量警告日志（不阻断对话、不覆盖原文），保留原文展示。
2. **界面展示（`MessageFeed.vue` & `SettingsModal.vue`）**：
   - [MessageFeed.vue](file:///work/Projects/agy-remote/frontend/src/components/MessageFeed.vue)：
     - 思考摘要区域：若 `store.thinkingTranslations[turn.id]` 存在，优先展示译文并提供「查看原文 / 查看译文」切换按钮；翻译中显示轻量「翻译中…」状态标签；
     - 回复操作栏：在 `store.ttsEnabled` 时提供「朗读」按钮（点击调用 `store.playTurn(turn, effectiveSid)`），正在播报该轮时高亮显示停止/暂停图标；
     - 产物抽屉：确认现有 `v-if="store.ttsEnabled && openArtifact.segments.length"` 朗读按钮正确调用 `store.playSegments(...)`。
   - [SettingsModal.vue](file:///work/Projects/agy-remote/frontend/src/components/SettingsModal.vue)：
     - 将第 24 行文案 `非中文思考摘要自动翻译（Google 翻译）` 更新为 `非中文思考摘要自动翻译（本地翻译）`。

---

## 5. 部署脚本与 systemd 用户服务单元设计

### 5.1 `systemd/agy-remote.service`

创建 [systemd/agy-remote.service](file:///work/Projects/agy-remote/systemd/agy-remote.service)：

```ini
[Unit]
Description=agy-remote ACP Remote Service
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
WorkingDirectory=%h/.local/share/agy-remote
ExecStart=%h/.local/bin/agy-remote --data-dir %h/.local/share/agy-remote --static-dir %h/.local/share/agy-remote/frontend/dist
Restart=always
RestartSec=2
TimeoutStopSec=45
KillMode=mixed
Environment=RUST_LOG=info,remote_server=debug,acp_core=debug,agy_ext=debug
Environment=PATH=%h/.local/bin:/usr/local/bin:/usr/bin:/bin

[Install]
WantedBy=default.target
```

要点说明：
- `TimeoutStopSec=45` 严格大于后端默认 `shutdown_timeout_secs = 30`，留足会话排空与子进程清理余量。
- `Restart=always` + `RestartSec=2` 与后端 `POST /api/v1/service/restart` 协同实现远程平滑重启。

### 5.2 `install.sh`（根目录）

创建可执行安装脚本 `install.sh`（`chmod +x`），严格遵循工程规范：

1. **安装与启停解耦（红线）**：禁止在脚本中调用 `systemctl --user start`、`restart`、`enable` 或后台拉起进程；仅安装产物并输出手动管理命令。
2. **使用相对路径与 `install` 命令**：基于 `SCRIPT_DIR` 定位项目目录；使用 `install -Dm755` / `install -Dm644` 完成创建目录、复制与权限设置。
3. **支持参数**：
   - `--skip-build`：跳过 Cargo 与 npm 构建，仅安装已有产物（便于校验脚本逻辑）；
   - `--offline`：向 Cargo 传递 `--offline`。
4. **安装清单**：
   - 构建后端 release 二进制：`cargo build --manifest-path "${PROJECT_ROOT}/backend/Cargo.toml" --release`（支持 `--offline`）；
   - 构建前端静态资源：`npm --prefix "${PROJECT_ROOT}/frontend" run build`；
   - 安装二进制：`install -Dm755 "${PROJECT_ROOT}/backend/target/release/remote-server" "${HOME}/.local/bin/agy-remote"`；
   - 同步静态资源：先清理旧的 `${HOME}/.local/share/agy-remote/frontend/dist` 再逐文件使用 `install -Dm644` 安装新 `frontend/dist/` 全部产物；
   - 安装 systemd 单元：`install -Dm644 "${PROJECT_ROOT}/systemd/agy-remote.service" "${HOME}/.config/systemd/user/agy-remote.service"`；
   - 初始化默认配置（仅当 `${HOME}/.local/share/agy-remote/config.json` **不存在**时写入，已存在则保留原文件不动）：
     ```json
     {
       "host": "0.0.0.0",
       "port": 18765,
       "allowed_ips": ["127.0.0.1/32", "192.168.0.0/16", "10.0.0.0/8", "172.16.0.0/12"],
       "tts_url": "http://192.168.240.2:35555",
       "tts_engine": "com.google.android.tts",
       "translate_url": "http://127.0.0.1:8787"
     }
     ```
   - 末尾打印清晰的手动操作说明：
     ```text
     [INFO] 安装完成（未自动启动服务）。
     [INFO] 如需加载并启动用户级服务，请手动执行：
       systemctl --user daemon-reload
       systemctl --user enable --now agy-remote.service
     [INFO] 如需重启已运行服务：
       systemctl --user restart agy-remote.service
     ```

---

## 6. Android 客户端详细适配设计

### 6.1 `RemoteMonitorService.java` 事件迁移

文件路径：[RemoteMonitorService.java](file:///work/Projects/agy-remote/android/app/src/main/java/com/agyremote/webview/RemoteMonitorService.java)

当前监听的旧事件（`message_created`、`message_updated`、`approval_pending`、`approval_alert`）已废弃，需全面迁移至新版 ACP WebSocket 事件（以 [ws.rs](file:///work/Projects/agy-remote/backend/crates/remote-server/src/ws.rs) 为唯一事实来源）：

1. **会话标题缓存**：
   - 新增 `private final Map<String, String> sessionTitleById = new ConcurrentHashMap<>();`
   - 收到 `session_updated` 时，解析 `session_id`、`cwd`、`title`，格式化为 `【<basename(cwd) 或 ~>】<title>` 存入 `sessionTitleById`；
   - 收到 `session_deleted` 时，从 `sessionTitleById` 移除。
2. **对话轮次通知与后台播报（`turn_updated` / `turn_finished`）**：
   - 解析 `data` 中的 `id`（`long`）、`session_id`（`String`）、`response_text`（`String`）、`status`（`String`）；
   - 过滤空 `response_text`（仅有 `thinking_text` 而无正文时不弹消息通知，延续原行为）；
   - 通知去重：维护 `notifiedBodyByTurnId`（按 `turn.id` 去重，同一轮次在正文首次到达时推送一次通知；若 `turn_finished` 到达时此前未推送过则补推一次）；
   - 后台 TTS 去重：维护 `spokenTurnIds`（LRU 上限 100），仅在收到 `turn_finished` 且 `status` 为 `"done"` 或 `"error"` 且未播报过该 `turn.id` 时，调用 `speakInBackgroundIfAllowed(body)`；
   - 通知标题优先取 `sessionTitleById.get(sessionId)`，缺失时回退 `"新会话消息"`。
3. **权限审批强提醒（`approval_requested`）**：
   - 解析 `data` 中的 `session_id`、`request_id`（兼容字符串或数字，用 `optString("request_id", "")`）、`tool_name`（默认 `"操作确认"`）、`title`（默认 `"有新的待审批请求，请点击查看"`）；
   - 标题：`"[需审批] " + toolName`，正文：`title`（若存在会话标题可拼接前缀），`isApproval = true`；
   - 通知 ID 基于 `(session_id + ":" + request_id)` 生成，避免同一会话并发多条审批互相覆盖。
4. **移除旧事件分支**：删除已废弃的 `message_created`、`message_updated`、`approval_pending`、`approval_alert` 处理逻辑，不留历史包袱。

### 6.2 `MainActivity.java` 核对

- 远程重启按钮：`triggerRemoteRestart` 调用 `POST /api/v1/service/restart` 并轮询 `GET /api/v1/health`，与 3.6 节后端新增端点完全对齐，无需改写协议。
- JS 桥接：`AgyAndroidTTS`、`AgyAndroidUI` 与新版前端 `audioPlayer.ts` / `TopBar.vue` 接口签名一致，核对无编译告警即可。

### 6.3 Android 离线构建

遵循 `/work/Projects/Android/Toolchains/README.md` 规范，直接运行 [android/build.sh](file:///work/Projects/agy-remote/android/build.sh)（内部已设置 `GRADLE_USER_HOME`、`GRADLE_RO_DEP_CACHE`、`ANDROID_USER_HOME`、`TMPDIR` 等项目内隔离路径），输出 `dist/agy-remote-android-debug.apk`。

---

## 7. 测试与验收矩阵

### 7.1 后端单元测试与集成测试（`backend/crates/remote-server/tests/p4_tts_translate.rs`）

全部使用本地临时 `axum` Mock HTTP Server（绝不依赖外部网络或真实 Waydroid/混元进程），通过 `cargo test --offline --manifest-path backend/Cargo.toml --workspace` 验证：

1. `p4_u1_config_tts_and_translate_overrides`：校验 `tts_url`、`tts_engine`、`tts_voice`、`translate_url`、`translate_model` 的默认值、文件配置、环境变量与 CLI 优先级，以及非法协议 URL 报错。
2. `p4_u2_tts_text_normalize_and_split`：校验代码块、URL、Markdown 标记、Emoji 过滤，以及超长中文文本按标点安全分段且不破坏 UTF-8。
3. `p4_u3_tts_proxy_status_voices_and_synthesize`：启动本地 Mock Waydroid HTTP Server，验证 `GET /api/v1/tts/status`（在线/离线）、`GET /api/v1/tts/voices`（中文音色过滤）、`POST /api/v1/tts/synthesize`（校验 `rate` 映射与 `RIFF` WAV 返回、非 `RIFF` 返回 503）。
4. `p4_u4_translate_concurrent_requests_and_lru_cache`：启动带人为延迟的本地 Mock 翻译网关，并发发起 4 个翻译请求验证全部成功返回；再次请求相同文本验证命中缓存（`cached: true`，上游计数不增加）；验证纯中文短文本短路与网关离线返回 503。
5. `p4_u5_service_restart_triggers_shutdown_token`：验证 `POST /api/v1/service/restart` 返回 `202 Accepted` 并在短延迟后触发 `shutdown_token.is_cancelled() == true`；`Draining` 态返回 `503`。

### 7.2 前端验收

- 类型检查与生产构建：`npm --prefix frontend run build` 零错误通过；
- Playwright 隔离真机 E2E：`npm --prefix frontend run test:e2e` 既有 8 个用例全通过，并补充 P4 用例验证：
  - `SettingsModal` 翻译文案已更新为「本地翻译」；
  - Mock/实际 TTS 离线与在线状态切换无 `console.error`。

### 7.3 部署脚本与 Android 验收

- `bash -n install.sh` 语法零错误，检查不含 `systemctl --user start/restart/enable`；
- `./android/build.sh` 离线编译成功并产出 `dist/agy-remote-android-debug.apk`。

---

## 8. Codex 分批派单实施清单（遵循 `~/.gemini/CODEX_AGENTS.md` 1~2 文件原则）

1. **Batch 1（后端配置与共享 HTTP 客户端）**：`backend/Cargo.toml`、`backend/crates/remote-server/Cargo.toml`、`config.rs`、`http_client.rs`。
2. **Batch 2（后端 TTS 服务与路由）**：`tts.rs`、`routes/tts.rs`。
3. **Batch 3（后端本地翻译服务与路由）**：`translate.rs`、`routes/translate.rs`。
4. **Batch 4（后端装配、重启端点与主路由）**：`state.rs`、`main.rs`、`routes/mod.rs`、`routes/health.rs`、`routes/system.rs`。
5. **Batch 5（后端 P4 集成测试）**：`backend/crates/remote-server/tests/p4_tts_translate.rs`。
6. **Batch 6（前端 API 与语音/翻译 Store）**：`frontend/src/api/client.ts`、`frontend/src/stores/remoteStore.ts`。
7. **Batch 7（前端组件接入与文案更新）**：`frontend/src/components/MessageFeed.vue`、`frontend/src/components/SettingsModal.vue`（及按需微调 `TopBar.vue`）。
8. **Batch 8（部署脚本与 systemd 单元）**：`systemd/agy-remote.service`、`install.sh`。
9. **Batch 9（Android 后台监控服务迁移）**：`android/app/src/main/java/com/agyremote/webview/RemoteMonitorService.java`。
