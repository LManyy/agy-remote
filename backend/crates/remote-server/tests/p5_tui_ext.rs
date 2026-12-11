//! P5 验收测试：TUI 精确采集框架、配额双实现、`/rename` 校验与冲突、命令白名单、外部删会话首轮对账，以及真机 `400x100` / `320x80` 验证。

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use agy_ext::tui::quota::{collect_usage_from_session, collect_via_cli_json};
use agy_ext::tui::{
  TUI_RUNTIME_GEOMETRY, TUI_VERIFY_GEOMETRY, TuiFrame, TuiSession, rename_conversation_via_tui,
};
use agy_ext::{AgentExtension, ExtensionError, ExtensionEvent, NoopExtension};
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use ipnet::IpNet;
use remote_server::config::AppConfig;
use remote_server::routes::build_router;
use remote_server::session::SessionManager;
use remote_server::state::{AppState, ServiceState};
use remote_server::storage::{Storage, StoredSession};
use remote_server::ws::WsHub;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use uuid::Uuid;

fn make_test_config(data_dir: PathBuf) -> Arc<AppConfig> {
  Arc::new(AppConfig {
    host: "127.0.0.1".to_string(),
    port: 0,
    data_dir,
    static_dir: PathBuf::from("nonexistent_static_dir"),
    allowed_ips: vec!["127.0.0.1/32".parse::<IpNet>().expect("valid cidr")],
    trusted_proxies: Vec::new(),
    shutdown_timeout_secs: 10,
    process_stop_grace_secs: 2,
    max_log_rows: 1_000,
    max_log_bytes: 1_000_000,
    tts_url: None,
    tts_engine: "com.google.android.tts".to_string(),
    tts_voice: None,
    translate_url: None,
    translate_model: None,
  })
}

fn make_app(extension: Arc<dyn AgentExtension>) -> (Arc<AppState>, axum::Router, PathBuf) {
  let root = std::env::current_dir()
    .expect("cwd")
    .join(".tmp")
    .join(format!("p5-test-{}", Uuid::new_v4()));
  std::fs::create_dir_all(&root).expect("create temp dir");
  let config = make_test_config(root.clone());
  let storage = Arc::new(Storage::open(config.db_path()).expect("open sqlite"));
  storage.migrate().expect("migrate sqlite");
  let ws_hub = Arc::new(WsHub::new(64));
  let sessions = Arc::new(SessionManager::new(
    Arc::clone(&storage),
    Arc::clone(&ws_hub),
    Arc::clone(&extension),
  ));
  let state = Arc::new(AppState::new(
    config,
    storage,
    ws_hub,
    sessions,
    extension,
    CancellationToken::new(),
    CancellationToken::new(),
  ));
  state
    .transition_service_state(ServiceState::Running)
    .expect("running state");
  let router = build_router(Arc::clone(&state));
  (state, router, root)
}

async fn send_req(
  router: &axum::Router,
  method: &str,
  uri: &str,
  body: Option<Value>,
) -> (StatusCode, Value) {
  let mut req = Request::builder().method(method).uri(uri);
  let body = if let Some(val) = body {
    req = req.header("content-type", "application/json");
    Body::from(serde_json::to_vec(&val).expect("serialize body"))
  } else {
    Body::empty()
  };
  let mut request = req.body(body).expect("build request");
  request
    .extensions_mut()
    .insert(ConnectInfo(SocketAddr::new(
      IpAddr::V4(Ipv4Addr::LOCALHOST),
      40000,
    )));
  let resp = router.clone().oneshot(request).await.expect("oneshot");
  let status = resp.status();
  let bytes = resp.into_body().collect().await.expect("body").to_bytes();
  let val = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
  (status, val)
}

fn seed_session(storage: &Storage, session_id: &str, pinned: bool, state: &str) {
  let now = chrono::Utc::now().to_rfc3339();
  storage
    .upsert_session(&StoredSession {
      session_id: session_id.to_string(),
      cwd: ".".to_string(),
      title: "初始标题".to_string(),
      custom_title: false,
      pinned,
      sort_order: 0,
      auto_play: true,
      approval_sound: true,
      mode_id: "auto".to_string(),
      model_id: "gemini-4-neon".to_string(),
      config_options_json: "[]".to_string(),
      available_commands_json: "[]".to_string(),
      sandbox: false,
      skip_permissions: false,
      usage_used: 0,
      usage_size: 0,
      run_state: state.to_string(),
      created_at: now.clone(),
      updated_at: now,
    })
    .expect("seed session");
}

#[tokio::test]
async fn p5_u6_rename_validation_command_whitelist_and_queue_removed() {
  let (state, router, root) = make_app(Arc::new(NoopExtension));
  seed_session(&state.storage, "sess-p5-1", true, "idle");

  // 1. 废弃的 /api/v1/queue 应返回 404
  let (status, _) = send_req(&router, "GET", "/api/v1/queue", None).await;
  assert_eq!(status, StatusCode::NOT_FOUND);

  // 2. /api/v1/quota 正常返回 200（NoopExtension 下返回空 quota）
  let (status, body) = send_req(&router, "GET", "/api/v1/quota", None).await;
  assert_eq!(status, StatusCode::OK);
  assert!(body.get("quota").is_some());

  // 3. /rename 含换行符或超长标题返回 400
  let (status, _) = send_req(
    &router,
    "PATCH",
    "/api/v1/sessions/sess-p5-1",
    Some(json!({ "title": "bad\ntitle" })),
  )
  .await;
  assert_eq!(status, StatusCode::BAD_REQUEST);

  let (status, _) = send_req(
    &router,
    "PATCH",
    "/api/v1/sessions/sess-p5-1",
    Some(json!({ "title": "x".repeat(121) })),
  )
  .await;
  assert_eq!(status, StatusCode::BAD_REQUEST);

  // 4. 合法重命名成功并更新数据库
  let (status, body) = send_req(
    &router,
    "PATCH",
    "/api/v1/sessions/sess-p5-1",
    Some(json!({ "title": "  规范新标题  " })),
  )
  .await;
  assert_eq!(status, StatusCode::OK);
  assert_eq!(body["session"]["title"], "规范新标题");

  // 5. /prompt 非白名单斜杠命令返回 400 拦截
  let (status, body) = send_req(
    &router,
    "POST",
    "/api/v1/sessions/sess-p5-1/prompt",
    Some(json!({ "text": "/unknown_cmd", "input_kind": "command" })),
  )
  .await;
  assert_eq!(status, StatusCode::BAD_REQUEST);
  assert_eq!(body["command"], "/unknown_cmd");

  // 6. $ 开头文本不被斜杠白名单拦截（因未注册活跃路由返回 404/500 而非 400 命令拦截）
  let (status, _) = send_req(
    &router,
    "POST",
    "/api/v1/sessions/sess-p5-1/prompt",
    Some(json!({ "text": "$helper_cmd" })),
  )
  .await;
  assert_ne!(status, StatusCode::BAD_REQUEST);

  let _ = std::fs::remove_dir_all(root);
}

struct StubSummariesExt {
  valid_ids: HashSet<String>,
}

impl AgentExtension for StubSummariesExt {
  fn name(&self) -> &str {
    "stub-summaries"
  }

  fn subscribe_session(&self, _session_id: &str) -> mpsc::Receiver<ExtensionEvent> {
    let (_tx, rx) = mpsc::channel(1);
    rx
  }

  fn summaries_signature(&self) -> Option<(u128, u64, u128, u64)> {
    Some((12345, 4096, 0, 0))
  }

  fn list_valid_session_ids(&self) -> Result<Option<HashSet<String>>, ExtensionError> {
    Ok(Some(self.valid_ids.clone()))
  }
}

#[tokio::test]
async fn p5_u7_reaper_initial_pass_prunes_deleted_pinned_session() {
  let mut valid = HashSet::new();
  valid.insert("sess-alive".to_string());
  let ext: Arc<dyn AgentExtension> = Arc::new(StubSummariesExt { valid_ids: valid });
  let (state, _router, root) = make_app(ext);

  seed_session(&state.storage, "sess-alive", true, "faulted");
  seed_session(&state.storage, "sess-deleted-pinned", true, "faulted");

  let mut ws_rx = state.ws_hub.subscribe();
  let reaper = state
    .sessions
    .spawn_external_deletion_reaper(Duration::from_secs(30), state.shutdown_token.clone());

  // 即使 summaries.db 签名未再变更，首轮对账也应立即清理停机期间外部删除的固定会话。
  tokio::time::sleep(Duration::from_millis(120)).await;
  assert!(
    state
      .storage
      .get_session("sess-deleted-pinned")
      .expect("query")
      .is_none()
  );
  assert!(
    state
      .storage
      .get_session("sess-alive")
      .expect("query")
      .is_some()
  );

  let evt = tokio::time::timeout(Duration::from_secs(1), ws_rx.recv())
    .await
    .expect("ws event")
    .expect("envelope");
  let serialized = serde_json::to_value(evt).expect("json");
  assert_eq!(serialized["type"], "session_deleted");
  assert_eq!(serialized["data"]["session_id"], "sess-deleted-pinned");

  state.shutdown_token.cancel();
  let _ = reaper.await;
  let _ = std::fs::remove_dir_all(root);
}

#[test]
fn p5_u8_valid_session_ids_uses_cli_conversations_db_and_pb_entities() {
  let root = std::env::current_dir()
    .expect("cwd")
    .join(".tmp")
    .join(format!("p5-entity-check-{}", Uuid::new_v4()));
  let anti = root.join("antigravity");
  let cli_conv = root.join("antigravity-cli").join("conversations");
  let tmp_dir = root.join("tmp");
  std::fs::create_dir_all(&anti).expect("mkdir anti");
  std::fs::create_dir_all(&cli_conv).expect("mkdir cli conv");
  std::fs::create_dir_all(&tmp_dir).expect("mkdir tmp");

  let db_path = anti.join("conversation_summaries.db");
  let conn = rusqlite::Connection::open(&db_path).expect("open db");
  conn
    .execute_batch(
      "CREATE TABLE conversation_summaries (
         conversation_id TEXT PRIMARY KEY,
         title TEXT,
         preview TEXT,
         project_id TEXT,
         workspace_uris TEXT,
         last_modified_time TEXT,
         parent_conversation_id TEXT
       );
       INSERT INTO conversation_summaries VALUES ('sess-with-db', 'ok', '', '', '[]', '2026-12-15', '');
       INSERT INTO conversation_summaries VALUES ('sess-orphan-no-file', '', '', '', '[]', '2026-12-12', '');",
    )
    .expect("seed summaries");
  drop(conn);

  std::fs::write(cli_conv.join("sess-with-db.db"), b"sqlite-data").expect("write db");
  std::fs::write(cli_conv.join("sess-with-pb-only.pb"), b"pb-data").expect("write pb");
  std::fs::write(cli_conv.join("sess-not-in-summaries.db"), b"sqlite-data").expect("write new db");

  let ext = agy_ext::AgyExtension::with_paths(root.clone(), tmp_dir, Duration::from_secs(2));
  let valid = ext
    .list_valid_session_ids()
    .expect("list valid")
    .expect("some");
  assert!(valid.contains("sess-with-db"));
  assert!(valid.contains("sess-with-pb-only"));
  assert!(valid.contains("sess-not-in-summaries"));
  assert!(!valid.contains("sess-orphan-no-file"));

  let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn p5_u9_reaper_syncs_external_annotation_title_change() {
  let root = std::env::current_dir()
    .expect("cwd")
    .join(".tmp")
    .join(format!("p5-ann-sync-{}", Uuid::new_v4()));
  let ann_dir = root.join("antigravity-cli").join("annotations");
  let tmp_dir = root.join("tmp");
  std::fs::create_dir_all(&ann_dir).expect("mkdir ann");
  std::fs::create_dir_all(&tmp_dir).expect("mkdir tmp");
  std::fs::write(ann_dir.join("sess-ann-1.pbtxt"), r#"title:"外部新标题""#).expect("write pbtxt");

  let ext: Arc<dyn AgentExtension> =
    Arc::new(agy_ext::AgyExtension::with_paths(root.clone(), tmp_dir, Duration::from_secs(2)));
  let (state, _router, app_root) = make_app(ext);
  seed_session(&state.storage, "sess-ann-1", false, "faulted");

  let reaper = state
    .sessions
    .spawn_external_deletion_reaper(Duration::from_secs(30), state.shutdown_token.clone());
  tokio::time::sleep(Duration::from_millis(120)).await;

  let updated = state
    .storage
    .get_session("sess-ann-1")
    .expect("query")
    .expect("exists");
  assert_eq!(updated.title, "外部新标题");

  state.shutdown_token.cancel();
  let _ = reaper.await;
  let _ = std::fs::remove_dir_all(root);
  let _ = std::fs::remove_dir_all(app_root);
}

#[tokio::test]
#[ignore = "requires live local agy login and tmux"]
async fn p5_e1_real_tui_quota_400x100_and_320x80() {
  let crate_dir = std::env::current_dir().expect("cwd");
  let cwd = crate_dir
    .parent()
    .and_then(|p| p.parent())
    .and_then(|p| p.parent())
    .map(PathBuf::from)
    .unwrap_or(crate_dir);
  let diag_dir = cwd.join(".tmp").join("tui_diag_e2e");

  // 1. 主运行尺寸 400x100 + 复核尺寸 320x80 真实采集 /usage 并验证恢复空闲
  for (cols, rows) in [TUI_RUNTIME_GEOMETRY, TUI_VERIFY_GEOMETRY] {
    let mut sess = TuiSession::spawn_with_geometry(cols, rows, &cwd, "agy", &[], diag_dir.clone())
      .await
      .expect("spawn TUI");
    sess
      .wait_frame_progressive(
        "startup clean idle",
        Duration::from_secs(25),
        TuiFrame::is_clean_idle,
      )
      .await
      .expect("idle ready");
    let quota = collect_usage_from_session(&sess)
      .await
      .expect("collect /usage");
    assert!(quota.five_hour_pct.is_some());
    assert!(quota.weekly_pct.is_some());
    sess.shutdown().await;
  }

  // 2. 顺带验证备用 CLI JSON 路径可正常解析
  let cli_quota = collect_via_cli_json(&cwd, "agy")
    .await
    .expect("collect backup CLI JSON");
  assert!(cli_quota.five_hour_pct.is_some());
  assert!(cli_quota.weekly_pct.is_some());

  // 3. 验证短生命周期 TUI /rename API（仅在提供 AGY_TEST_RENAME_SID 时执行避免污染历史）
  if let Ok(sid) = std::env::var("AGY_TEST_RENAME_SID") {
    let renamed = rename_conversation_via_tui(&sid, &cwd, "P5真机重命名验证", &diag_dir)
      .await
      .expect("rename via TUI");
    assert_eq!(renamed, "P5真机重命名验证");
  }
}
