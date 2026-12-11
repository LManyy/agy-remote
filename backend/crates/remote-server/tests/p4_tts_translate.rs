//! P4 本地 Mock HTTP 验收；所有测试数据仅存放于项目 .tmp。

use std::{collections::HashMap, fs, net::{SocketAddr, IpAddr, Ipv4Addr}, path::PathBuf, sync::{Arc, atomic::{AtomicUsize, Ordering}}, time::Duration};

use agy_ext::{AgentExtension, NoopExtension};
use axum::{Router, Json, body::{Body, to_bytes}, extract::{ConnectInfo, Query, State}, http::{Request, StatusCode}, routing::{get, post}, response::{IntoResponse, Response}};
use remote_server::{config::{AppConfig, CliArgs, EnvOverrides}, http_client::{HttpClient, HttpClientError, percent_encode_query}, routes::build_router, session::SessionManager, state::{AppState, ServiceState}, storage::Storage, tts::{normalize_for_tts, split_tts_segments}, ws::WsHub};
use serde_json::{Value, json};
use tokio::{net::TcpListener, task::JoinHandle};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

struct Fixture {
  path: PathBuf,
  state: Arc<AppState>,
  app: Router,
}

impl Fixture {
  fn new(url: Option<&str>) -> Self {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../.tmp")
      .join(format!("p4-test-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&path).expect("test directory");
    fs::write(path.join("config.json"), json!({ "allowed_ips": ["127.0.0.1/32"] }).to_string()).expect("config");
    let config = Arc::new(AppConfig::load_with_env(&CliArgs {
      data_dir: Some(path.clone()), static_dir: Some(path.join("no-static")),
      tts_url: Some(url.unwrap_or("").into()), translate_url: Some(url.unwrap_or("off").into()),
      ..Default::default()
    }, &EnvOverrides::default()).expect("load config"));
    let storage = Arc::new(Storage::open(config.db_path()).expect("database"));
    storage.migrate().expect("migrate");
    let hub = Arc::new(WsHub::new(16));
    let extension: Arc<dyn AgentExtension> = Arc::new(NoopExtension);
    let sessions = Arc::new(SessionManager::new(storage.clone(), hub.clone(), extension.clone()));
    let state = Arc::new(AppState::new(config, storage, hub, sessions, extension, CancellationToken::new(), CancellationToken::new()));
    state.transition_service_state(ServiceState::Running).expect("running");
    Self { path, app: build_router(state.clone()), state }
  }
}

impl Drop for Fixture {
  fn drop(&mut self) { fs::remove_dir_all(&self.path).expect("remove test directory"); }
}

async fn request(app: &Router, method: &str, path: &str, value: Value) -> (StatusCode, Vec<u8>) {
  let mut req = Request::builder().method(method).uri(path).header("content-type", "application/json")
    .body(if method == "GET" { Body::empty() } else { Body::from(value.to_string()) }).expect("request");
  req.extensions_mut().insert(ConnectInfo(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 42000)));
  let response = app.clone().oneshot(req).await.expect("response");
  let status = response.status();
  let bytes = to_bytes(response.into_body(), 20 * 1024 * 1024).await.expect("body");
  (status, bytes.to_vec())
}

async fn json_request(app: &Router, method: &str, path: &str, value: Value) -> (StatusCode, Value) {
  let (status, bytes) = request(app, method, path, value).await;
  (status, serde_json::from_slice(&bytes).expect("JSON response"))
}

#[derive(Default)]
struct MockState {
  translations: AtomicUsize,
  warmups: AtomicUsize,
  active: AtomicUsize,
  peak: AtomicUsize,
  synth_active: AtomicUsize,
  synth_peak: AtomicUsize,
}

struct Mock {
  url: String,
  state: Arc<MockState>,
  task: JoinHandle<()>,
}

impl Mock {
  async fn new() -> Self {
    let state = Arc::new(MockState::default());
    let router = Router::new()
      .route("/api/engines", get(|| async { Json(json!(["google"])) }))
      .route("/api/voices", get(|| async { Json(json!({ "data": [
        { "name": "zh-b", "locale": "zh-CN", "installed": true },
        { "name": "en", "locale": "en-US", "installed": true },
        { "name": "zh-missing", "locale": "zh-CN", "features": ["notInstalled"] },
        { "name": "zh-a", "locale": "zh-CN", "localeName": "中文", "features": [] }
      ] })) }))
      .route("/api/tts", get(mock_synthesize))
      .route("/health", get(|| async { Json(json!({ "status": "ok" })) }))
      .route("/status", get(mock_translate_status))
      .route("/warmup", post(mock_translate_warmup))
      .route("/translate", post(mock_translate))
      .route("/slow", get(|| async { tokio::time::sleep(Duration::from_millis(100)).await; "late" }))
      .route("/oversize", get(|| async { vec![0u8; 16 * 1024 * 1024 + 1] }))
      .with_state(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("mock listener");
    let url = format!("http://{}", listener.local_addr().expect("mock address"));
    let task = tokio::spawn(async move { axum::serve(listener, router).await.expect("mock server"); });
    Self { url, state, task }
  }
}

impl Drop for Mock {
  fn drop(&mut self) { self.task.abort(); }
}

async fn mock_synthesize(State(state): State<Arc<MockState>>, Query(query): Query<HashMap<String, String>>) -> Response {
  assert_eq!(query.get("engine").map(String::as_str), Some("com.google.android.tts"));
  let text = query.get("text").expect("text");
  if text == "参数校验" {
    assert_eq!(query["rate"], "70");
    assert_eq!(query["pitch"], "300");
    assert_eq!(query["voice"], "中文 音色&");
  }
  let active = state.synth_active.fetch_add(1, Ordering::SeqCst) + 1;
  state.synth_peak.fetch_max(active, Ordering::SeqCst);
  tokio::time::sleep(Duration::from_millis(10)).await;
  state.synth_active.fetch_sub(1, Ordering::SeqCst);
  if text == "invalid" { "invalid".into_response() } else { b"RIFFmockWAVE".to_vec().into_response() }
}

async fn mock_translate_status(State(state): State<Arc<MockState>>) -> Response {
  let warmed = state.warmups.load(Ordering::SeqCst) > 0;
  Json(json!({
    "state": if warmed { "ready" } else { "unloaded" },
    "current_model": if warmed { Value::String("q4".to_string()) } else { Value::Null },
    "default_model": "q4",
    "idle_timeout_seconds": 120,
    "unload_in_seconds": if warmed { Value::from(118.5) } else { Value::Null },
  }))
    .into_response()
}

async fn mock_translate_warmup(State(state): State<Arc<MockState>>, Json(body): Json<Value>) -> Response {
  let prev = state.warmups.fetch_add(1, Ordering::SeqCst);
  assert_eq!(body["wait"], json!(false));
  (
    StatusCode::ACCEPTED,
    Json(json!({
      "status": if prev > 0 { "ready" } else { "loading" },
      "model": body.get("model").and_then(|v| v.as_str()).unwrap_or("q4"),
      "already_loaded": prev > 0,
    })),
  )
    .into_response()
}

async fn mock_translate(State(state): State<Arc<MockState>>, Json(body): Json<Value>) -> Response {
  state.translations.fetch_add(1, Ordering::SeqCst);
  let text = body["text"].as_str().expect("text");
  if text == "queue full" { return (StatusCode::TOO_MANY_REQUESTS, "full").into_response(); }
  if text == "unavailable" { return (StatusCode::SERVICE_UNAVAILABLE, "offline").into_response(); }
  let active = state.active.fetch_add(1, Ordering::SeqCst) + 1;
  state.peak.fetch_max(active, Ordering::SeqCst);
  if text.starts_with("parallel") { tokio::time::sleep(Duration::from_millis(40)).await; }
  state.active.fetch_sub(1, Ordering::SeqCst);
  Json(json!({ "translation": format!("译文：{text}"), "model": body.get("model").cloned().unwrap_or(json!("q4")), "short_circuited": false })).into_response()
}

#[test]
fn p4_u1_config_tts_and_translate_overrides() {
  // 五项配置的逐级覆盖已由 config.rs 单测覆盖；此处验证代理默认禁用与翻译显式关闭。
  let fixture = Fixture::new(None);
  assert!(!fixture.state.tts.is_enabled());
  assert!(!fixture.state.translate.is_enabled());
}

#[test]
fn p4_u2_tts_text_normalize_and_split() {
  let raw = "# 标题\n```rust\nlet secret = 1;\n```\n![图片](http://image) [链接文字](https://example.com) https://example.com 🚀 → ─ **中 文** `code` 12.5%";
  let normalized = normalize_for_tts(raw);
  for excluded in ["secret", "http", "图片", "🚀", "→", "─", "*", "`"] { assert!(!normalized.contains(excluded), "{excluded}"); }
  assert!(normalized.contains("链接文字") && normalized.contains("中文") && normalized.contains("12.5%"));
  let segments = split_tts_segments(&format!("{raw}\n{}。{}，{}！", "中文".repeat(200), "长句".repeat(120), "内容".repeat(40)), 180);
  assert!(segments.len() > 3);
  assert!(segments.iter().all(|s| s.chars().count() <= 180 && !s.contains("secret")));
  assert!(split_tts_segments("```\nonly code\n```", 180).is_empty());
  assert_eq!(split_tts_segments("中文", 0), vec!["中", "文"]);
  assert_eq!(percent_encode_query("中 文&?~"), "%E4%B8%AD%20%E6%96%87%26%3F~");
}

#[tokio::test]
async fn p4_u3_tts_proxy_status_voices_and_synthesize() {
  let mock = Mock::new().await;
  let f = Fixture::new(Some(&mock.url));
  let (_, status) = json_request(&f.app, "GET", "/api/v1/tts/status", Value::Null).await;
  assert_eq!(status["online"], true);
  let (_, voices) = json_request(&f.app, "GET", "/api/v1/tts/voices", Value::Null).await;
  assert_eq!(voices["voices"].as_array().expect("voices").len(), 2);
  assert_eq!(voices["voices"][0]["name"], "zh-a");
  let (status, bytes) = request(&f.app, "POST", "/api/v1/tts/synthesize", json!({ "text": "参数校验", "speed": 9, "pitch": 999, "voice": "中文 音色&" })).await;
  assert_eq!(status, StatusCode::OK);
  assert!(bytes.starts_with(b"RIFF"));
  let (bad, _) = json_request(&f.app, "POST", "/api/v1/tts/synthesize", json!({ "text": "invalid" })).await;
  assert_eq!(bad, StatusCode::SERVICE_UNAVAILABLE);
  let (empty, _) = json_request(&f.app, "POST", "/api/v1/tts/synthesize", json!({ "text": "```code```" })).await;
  assert_eq!(empty, StatusCode::BAD_REQUEST);
  let (_, prepared) = json_request(&f.app, "POST", "/api/v1/tts/prepare", json!({ "text": "中文内容", "max_chars": 2 })).await;
  assert_eq!(prepared["segments"], json!(["中文", "内容"]));
  let mut tasks = tokio::task::JoinSet::new();
  for _ in 0..4 { let app = f.app.clone(); tasks.spawn(async move { request(&app, "POST", "/api/v1/tts/synthesize", json!({ "text": "串行测试" })).await.0 }); }
  while let Some(result) = tasks.join_next().await { assert_eq!(result.expect("synthesis"), StatusCode::OK); }
  assert_eq!(mock.state.synth_peak.load(Ordering::SeqCst), 1);
  mock.task.abort();
  let (_, offline) = json_request(&f.app, "GET", "/api/v1/tts/status", Value::Null).await;
  assert_eq!(offline["online"], false);
  let (_, voices) = json_request(&f.app, "GET", "/api/v1/tts/voices", Value::Null).await;
  assert_eq!(voices["voices"], json!([]));
  let disabled = Fixture::new(None);
  assert_eq!(request(&disabled.app, "POST", "/api/v1/tts/synthesize", json!({"text":"文本"})).await.0, StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn p4_u4_translate_concurrent_requests_and_lru_cache() {
  let mock = Mock::new().await;
  let f = Fixture::new(Some(&mock.url));
  let (_, status) = json_request(&f.app, "GET", "/api/v1/translate/status", Value::Null).await;
  assert_eq!(status["online"], true);
  let mut tasks = tokio::task::JoinSet::new();
  for i in 0..12 { let app = f.app.clone(); tasks.spawn(async move { json_request(&app, "POST", "/api/v1/translate", json!({"text":format!("parallel {i}")})).await }); }
  while let Some(result) = tasks.join_next().await { assert_eq!(result.expect("translation").0, StatusCode::OK); }
  let peak = mock.state.peak.load(Ordering::SeqCst);
  assert!(peak > 1 && peak <= 8, "concurrency={peak}");
  let count = mock.state.translations.load(Ordering::SeqCst);
  let (_, cached) = json_request(&f.app, "POST", "/api/v1/translate", json!({"text":"parallel 0"})).await;
  assert_eq!(cached["cached"], true);
  assert_eq!(mock.state.translations.load(Ordering::SeqCst), count);
  for text in ["", "纯中文 123"] {
    let (_, short) = json_request(&f.app, "POST", "/api/v1/translate", json!({"text":text})).await;
    assert_eq!(short["short_circuited"], true);
  }
  assert_eq!(mock.state.translations.load(Ordering::SeqCst), count);
  for i in 0..256 {
    json_request(&f.app, "POST", "/api/v1/translate", json!({"text":format!("entry {i}")})).await;
  }
  let (_, evicted) = json_request(&f.app, "POST", "/api/v1/translate", json!({"text":"parallel 0"})).await;
  assert_eq!(evicted["cached"], false);
  let (_, model) = json_request(&f.app, "POST", "/api/v1/translate", json!({"text":"model test", "model":"q8"})).await;
  assert_eq!(model["model"], "q8");
  for (text, expected) in [("queue full", StatusCode::TOO_MANY_REQUESTS), ("unavailable", StatusCode::SERVICE_UNAVAILABLE)] {
    assert_eq!(json_request(&f.app, "POST", "/api/v1/translate", json!({"text":text})).await.0, expected);
  }
  assert_eq!(json_request(&f.app, "POST", "/api/v1/translate", json!({"text":"a".repeat(16001)})).await.0, StatusCode::BAD_REQUEST);
  mock.task.abort();
  assert_eq!(json_request(&f.app, "POST", "/api/v1/translate", json!({"text":"offline test"})).await.0, StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn p4_u5_service_restart_triggers_shutdown_token() {
  let f = Fixture::new(None);
  let (status, body) = json_request(&f.app, "POST", "/api/v1/service/restart", json!({})).await;
  assert_eq!(status, StatusCode::ACCEPTED);
  assert_eq!(body["status"], "restarting");
  assert!(!f.state.shutdown_token.is_cancelled());
  tokio::time::timeout(Duration::from_secs(1), f.state.shutdown_token.cancelled()).await.expect("shutdown triggered");
  f.state.transition_service_state(ServiceState::Draining).expect("draining");
  assert_eq!(json_request(&f.app, "POST", "/api/v1/service/restart", json!({})).await.0, StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn p4_u6_http_timeout_and_body_limit() {
  let mock = Mock::new().await;
  let client = HttpClient::new();
  assert!(matches!(client.get_bytes(&format!("{}/slow", mock.url), Duration::from_millis(10)).await, Err(HttpClientError::Timeout(_))));
  assert!(client.get_bytes(&format!("{}/oversize", mock.url), Duration::from_secs(1)).await.is_err());
  assert!(matches!(client.get_bytes("https://localhost", Duration::from_secs(1)).await, Err(HttpClientError::InvalidUrl(_))));
}

#[tokio::test]
async fn p4_u7_translate_status_and_warmup() {
  let mock = Mock::new().await;
  let f = Fixture::new(Some(&mock.url));
  let (code1, st1) = json_request(&f.app, "GET", "/api/v1/translate/status", Value::Null).await;
  assert_eq!(code1, StatusCode::OK);
  assert_eq!(st1["online"], true);
  assert_eq!(st1["state"], "unloaded");
  assert_eq!(st1["idle_timeout_seconds"], 120);

  let (wcode, wbody) = json_request(&f.app, "POST", "/api/v1/translate/warmup", json!({})).await;
  assert_eq!(wcode, StatusCode::OK);
  assert_eq!(wbody["status"], "loading");
  assert_eq!(mock.state.warmups.load(Ordering::SeqCst), 1);

  let (code2, st2) = json_request(&f.app, "GET", "/api/v1/translate/status", Value::Null).await;
  assert_eq!(code2, StatusCode::OK);
  assert_eq!(st2["state"], "ready");
  assert_eq!(st2["unload_in_seconds"], 118.5);
}
