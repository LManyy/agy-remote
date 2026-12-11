//! P3 后端自动化测试集（P3-U1 至 P3-U7）。
//!
//! 全部测试目录隔离在项目内 `.tmp/p3-test-<uuid>/`，严禁写入 `/tmp/` 与 `~/.gemini/`。

use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use acp_core::{AcpClient, AcpError, AcpEvent, ManagedProcess, ProcessSpec, SessionLaunchOptions};
use agy_ext::{AgentExtension, AgyExtension};
use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, StatusCode};
use remote_server::config::{AppConfig, CliArgs, EnvOverrides};
use remote_server::logging::cleanup_old_log_files;
use remote_server::routes::build_router;
use remote_server::session::SessionManager;
use remote_server::state::{AppState, ServiceState};
use remote_server::storage::{NewServiceLog, Storage, StoredSession, StoredTurn};
use remote_server::ws::{WsEvent, WsHub};
use rusqlite::Connection;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use uuid::Uuid;

struct P3TempDir {
  path: PathBuf,
}

impl P3TempDir {
  fn new() -> Self {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let project_root = manifest_dir
      .parent()
      .and_then(|p| p.parent())
      .and_then(|p| p.parent())
      .expect("resolve project root");
    let path = project_root
      .join(".tmp")
      .join(format!("p3-test-{}", Uuid::new_v4()));
    fs::create_dir_all(&path).expect("create p3 temp dir");
    Self { path }
  }
}

impl Drop for P3TempDir {
  fn drop(&mut self) {
    // 恢复可能设过只读权限的子目录以便清理。
    let _ = restore_writable(&self.path);
    let _ = fs::remove_dir_all(&self.path);
  }
}

fn restore_writable(dir: &Path) -> std::io::Result<()> {
  if dir.is_dir() {
    let mut perms = fs::metadata(dir)?.permissions();
    perms.set_mode(0o755);
    let _ = fs::set_permissions(dir, perms);
    for entry in fs::read_dir(dir)? {
      let p = entry?.path();
      if p.is_dir() {
        let _ = restore_writable(&p);
      }
    }
  }
  Ok(())
}

fn build_p3_state(temp: &P3TempDir, gemini_dir: PathBuf) -> Arc<AppState> {
  let config_path = temp.path.join("config.json");
  fs::write(&config_path, r#"{"allowed_ips":["127.0.0.1/32"]}"#).expect("write cfg");
  let cli = CliArgs {
    data_dir: Some(temp.path.clone()),
    config: Some(config_path),
    static_dir: Some(temp.path.join("no-static")),
    ..CliArgs::default()
  };
  let config = Arc::new(AppConfig::load_with_env(&cli, &EnvOverrides::default()).expect("cfg"));
  let storage = Arc::new(Storage::open(config.db_path()).expect("db"));
  storage.migrate().expect("migrate");
  let ws_hub = Arc::new(WsHub::new(128));
  let extension: Arc<dyn AgentExtension> = Arc::new(AgyExtension::with_paths(
    gemini_dir,
    config.temp_dir(),
    Duration::from_millis(80),
  ));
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
    .expect("running");
  state
}

async fn send_json(
  app: &axum::Router,
  method: Method,
  uri: &str,
  body: Option<Value>,
) -> (StatusCode, Value) {
  let payload = body
    .map(|v| Body::from(v.to_string()))
    .unwrap_or_else(Body::empty);
  let mut req = Request::builder()
    .method(method)
    .uri(uri)
    .header("content-type", "application/json")
    .body(payload)
    .expect("req");
  req.extensions_mut()
    .insert(ConnectInfo(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 43000)));
  let resp = app.clone().oneshot(req).await.expect("oneshot");
  let status = resp.status();
  let bytes = to_bytes(resp.into_body(), 2 * 1024 * 1024)
    .await
    .expect("bytes");
  let val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
  (status, val)
}

fn create_mock_summaries_db(gemini_dir: &Path, rows: &[(&str, &str, &str)]) {
  let ag_dir = gemini_dir.join("antigravity");
  fs::create_dir_all(&ag_dir).expect("mkdir antigravity");
  let db_path = ag_dir.join("conversation_summaries.db");
  let conn = Connection::open(&db_path).expect("open summaries");
  conn
    .execute_batch(
      "PRAGMA journal_mode = WAL;
       CREATE TABLE IF NOT EXISTS conversation_summaries (
         conversation_id TEXT PRIMARY KEY,
         title TEXT NOT NULL DEFAULT '',
         preview TEXT NOT NULL DEFAULT '',
         project_id TEXT NOT NULL DEFAULT '',
         workspace_uris TEXT NOT NULL DEFAULT '[]',
         last_modified_time TEXT NOT NULL DEFAULT '',
         parent_conversation_id TEXT NOT NULL DEFAULT ''
       );
       DELETE FROM conversation_summaries;",
    )
    .expect("init summaries");
  for (cid, title, cwd) in rows {
    let uris_json = json!([format!("file://{cwd}")]).to_string();
    conn
      .execute(
        "INSERT INTO conversation_summaries (conversation_id, title, project_id, workspace_uris, last_modified_time, parent_conversation_id)
         VALUES (?1, ?2, '', ?3, '2026-12-11T10:00:00Z', '')",
        rusqlite::params![cid, title, uris_json],
      )
      .expect("insert summary");
  }
}

// --- P3-U1: agy-ext 只读红线与 artifacts 路径穿越 403 ---
#[tokio::test]
async fn p3_u1_agy_ext_readonly_and_artifact_traversal_blocked() {
  let temp = P3TempDir::new();
  let gemini = temp.path.join("mock_gemini");
  let proj_dir = gemini.join("config/projects");
  fs::create_dir_all(&proj_dir).expect("mkdir projects");
  let work_cwd = temp.path.join("demo_repo");
  fs::create_dir_all(&work_cwd).expect("mkdir repo");
  fs::write(
    proj_dir.join("demo.json"),
    json!({
      "id": "demo",
      "name": "DemoRepo",
      "projectResources": {
        "resources": [
          { "folderUri": format!("file://{}", work_cwd.display()) }
        ]
      }
    })
    .to_string(),
  )
  .expect("write project json");

  create_mock_summaries_db(
    &gemini,
    &[("cid-1", "Hello Session", &work_cwd.to_string_lossy())],
  );

  // 将模拟 antigravity 目录设为 0o555 只读，验证零写入
  let ag_dir = gemini.join("antigravity");
  let before_files: Vec<_> = fs::read_dir(&ag_dir)
    .expect("read_dir")
    .flatten()
    .map(|e| e.file_name())
    .collect();
  let mut perms = fs::metadata(&ag_dir).expect("meta").permissions();
  perms.set_mode(0o555);
  fs::set_permissions(&ag_dir, perms).expect("chmod 555");

  let state = build_p3_state(&temp, gemini.clone());
  let app = build_router(Arc::clone(&state));

  let (status, body) = send_json(&app, Method::GET, "/api/v1/projects", None).await;
  assert_eq!(status, StatusCode::OK);
  assert_eq!(body["projects"][0]["name"], json!("DemoRepo"));
  assert_eq!(body["projects"][0]["sessions"][0]["conversation_id"], json!("cid-1"));

  let after_files: Vec<_> = fs::read_dir(&ag_dir)
    .expect("read_dir")
    .flatten()
    .map(|e| e.file_name())
    .collect();
  assert_eq!(before_files, after_files, "readonly gemini dir must have zero new files");

  // 路径穿越测试（访问白名单之外的文件必须返回 403）
  let outside_file = temp.path.join("secret.md");
  fs::write(&outside_file, "top secret").expect("write outside");
  let uri = format!("/api/v1/artifacts?path={}", outside_file.display());
  let (st_forbidden, _) = send_json(&app, Method::GET, &uri, None).await;
  assert_eq!(st_forbidden, StatusCode::FORBIDDEN);
}

// --- P3-U2: Swarm 签名变化触发 ExtensionEvent ---
#[tokio::test]
async fn p3_u2_swarm_watcher_pushes_metadata_event() {
  let temp = P3TempDir::new();
  let gemini = temp.path.join("mock_gemini");
  let swarm_dir = gemini.join("antigravity-cli/brain/sess-swarm/.system_generated/swarm");
  fs::create_dir_all(&swarm_dir).expect("mkdir swarm");
  fs::write(swarm_dir.join("members.json"), r#"[{"name":"worker-1","state":"working"}]"#)
    .expect("write members");

  let ext = AgyExtension::with_paths(gemini, temp.path.join("tmp"), Duration::from_millis(50));
  let mut rx = ext.subscribe_session("sess-swarm");

  let ev = tokio::time::timeout(Duration::from_secs(2), rx.recv())
    .await
    .expect("timeout")
    .expect("event");
  match ev {
    agy_ext::ExtensionEvent::MetadataUpdated {
      session_id,
      kind,
      payload,
    } => {
      assert_eq!(session_id, "sess-swarm");
      assert_eq!(kind, "swarm");
      assert_eq!(payload["members"][0]["name"], json!("worker-1"));
    }
  }
}

// --- P3-U3: 只读 !Shell 守卫、非 0 退出码与未知 session_id 返回 404 ---
#[tokio::test]
async fn p3_u3_readonly_shell_guard_and_nonzero_exit() {
  let temp = P3TempDir::new();
  let state = build_p3_state(&temp, temp.path.join("mock_gemini"));
  let app = build_router(Arc::clone(&state));

  // R4: 未知 session_id 必须返回 404，严禁回退服务端工作目录
  let (s_missing, body_missing) = send_json(
    &app,
    Method::POST,
    "/api/v1/sessions/unknown-session/shell",
    Some(json!({ "command": "!pwd" })),
  )
  .await;
  assert_eq!(s_missing, StatusCode::NOT_FOUND);
  assert_eq!(body_missing["error"], json!("session_not_found"));

  // 写入测试会话 s1
  let now = chrono::Utc::now().to_rfc3339();
  state
    .storage
    .upsert_session(&StoredSession {
      session_id: "s1".to_string(),
      cwd: temp.path.to_string_lossy().to_string(),
      title: "s1".to_string(),
      custom_title: false,
      pinned: false,
      sort_order: 0,
      auto_play: true,
      approval_sound: true,
      mode_id: "default".to_string(),
      model_id: String::new(),
      config_options_json: "[]".to_string(),
      available_commands_json: "[]".to_string(),
      sandbox: false,
      skip_permissions: false,
      usage_used: 0,
      usage_size: 0,
      run_state: "idle".to_string(),
      created_at: now.clone(),
      updated_at: now,
    })
    .expect("upsert s1");

  // 合法只读命令 -> 200 & exit_code == 0
  let (s_ok, body_ok) = send_json(
    &app,
    Method::POST,
    "/api/v1/sessions/s1/shell",
    Some(json!({ "command": "!pwd" })),
  )
  .await;
  assert_eq!(s_ok, StatusCode::OK);
  assert_eq!(body_ok["exit_code"], json!(0));

  // 非 0 退出码的只读命令 -> 仍返回 200 并保留 exit_code 与 stderr
  let (s_fail, body_fail) = send_json(
    &app,
    Method::POST,
    "/api/v1/sessions/s1/shell",
    Some(json!({ "command": "!ls /nonexistent_p3_test_path_xyz" })),
  )
  .await;
  assert_eq!(s_fail, StatusCode::OK);
  assert_ne!(body_fail["exit_code"], json!(0));
  assert!(!body_fail["stderr"].as_str().unwrap_or("").is_empty());

  // 危险命令与元字符一律 400
  for bad in ["!ls; rm -rf x", "!echo a > b", "!rm foo", "!git push"] {
    let (s_bad, body_bad) = send_json(
      &app,
      Method::POST,
      "/api/v1/sessions/s1/shell",
      Some(json!({ "command": bad })),
    )
    .await;
    assert_eq!(s_bad, StatusCode::BAD_REQUEST, "cmd {bad} must be rejected");
    assert_eq!(body_bad["error"], json!("disallowed_shell_command"));
  }
}

// --- P3-U4: 全量 Web 核心接口（snapshot / turns 5+1 / patch / reorder / delete / compat） ---
#[tokio::test]
async fn p3_u4_web_core_endpoints_and_compat_stubs() {
  let temp = P3TempDir::new();
  let state = build_p3_state(&temp, temp.path.join("mock_gemini"));
  let app = build_router(Arc::clone(&state));

  // 插入测试会话与 7 轮历史
  let now = chrono::Utc::now().to_rfc3339();
  let sess = StoredSession {
    session_id: "sess-web".to_string(),
    cwd: temp.path.to_string_lossy().to_string(),
    title: "Orig".to_string(),
    custom_title: false,
    pinned: false,
    sort_order: 0,
    auto_play: true,
    approval_sound: true,
    mode_id: "default".to_string(),
    model_id: "gemini-4-neon".to_string(),
    config_options_json: "[]".to_string(),
    available_commands_json: "[]".to_string(),
    sandbox: false,
    skip_permissions: false,
    usage_used: 0,
    usage_size: 0,
    run_state: "idle".to_string(),
    created_at: now.clone(),
    updated_at: now.clone(),
  };
  state.storage.upsert_session(&sess).expect("upsert");

  for idx in 0..7 {
    let t = StoredTurn {
      id: 0,
      session_id: "sess-web".to_string(),
      turn_index: idx,
      user_text: format!("q-{idx}"),
      user_images_json: "[]".to_string(),
      thinking_text: String::new(),
      response_text: format!("a-{idx}"),
      tool_calls: Vec::new(),
      plan_steps: Vec::new(),
      stop_reason: Some("end_turn".to_string()),
      usage: None,
      status: "done".to_string(),
      created_at: now.clone(),
      updated_at: now.clone(),
    };
    state.storage.upsert_turn(&t).expect("turn");
  }

  // /snapshot 默认 5 轮 + has_more=true + total=7
  let (st_snap, snap) = send_json(&app, Method::GET, "/api/v1/snapshot?session_id=sess-web", None).await;
  assert_eq!(st_snap, StatusCode::OK);
  assert_eq!(snap["turns"].as_array().expect("turns").len(), 5);
  assert_eq!(snap["has_more"], json!(true));
  assert_eq!(snap["total"], json!(7));

  // /turns?limit=1&before_turn_index=2 逐条向前分页
  let (st_t, page) = send_json(
    &app,
    Method::GET,
    "/api/v1/sessions/sess-web/turns?limit=1&before_turn_index=2",
    None,
  )
  .await;
  assert_eq!(st_t, StatusCode::OK);
  assert_eq!(page["turns"][0]["turn_index"], json!(1));
  assert_eq!(page["has_more"], json!(true));

  // PATCH / PUT reorder / settings / compat stubs
  let (st_p, p_body) = send_json(
    &app,
    Method::PATCH,
    "/api/v1/sessions/sess-web",
    Some(json!({ "title": "Renamed", "pinned": true })),
  )
  .await;
  assert_eq!(st_p, StatusCode::OK);
  assert_eq!(p_body["session"]["title"], json!("Renamed"));
  assert_eq!(p_body["session"]["custom_title"], json!(true));

  let (st_r, _) = send_json(
    &app,
    Method::PUT,
    "/api/v1/sessions/reorder",
    Some(json!({ "ordered_ids": ["sess-web"] })),
  )
  .await;
  assert_eq!(st_r, StatusCode::OK);

  let (st_set, set_body) = send_json(
    &app,
    Method::PATCH,
    "/api/v1/settings",
    Some(json!({ "global_auto_play": false })),
  )
  .await;
  assert_eq!(st_set, StatusCode::OK);
  assert_eq!(set_body["global_auto_play"], json!(false));

  for compat_path in [
    "/api/v1/tts/status",
    "/api/v1/tts/voices",
    "/api/v1/quota",
  ] {
    let (st, _) = send_json(&app, Method::GET, compat_path, None).await;
    assert_eq!(st, StatusCode::OK, "{compat_path} must return 200");
  }

  // R8-1: 验证 POST /upload-images 上传图片写入 <data_dir>/uploads/<id>/
  let boundary = "----P3TestBoundary";
  let multipart_body = format!(
    "--{boundary}\r\nContent-Disposition: form-data; name=\"files\"; filename=\"dot.png\"\r\nContent-Type: image/png\r\n\r\nPNGDATA\r\n--{boundary}--\r\n"
  );
  let mut up_req = Request::builder()
    .method(Method::POST)
    .uri("/api/v1/sessions/sess-web/upload-images")
    .header(
      "content-type",
      format!("multipart/form-data; boundary={boundary}"),
    )
    .body(Body::from(multipart_body))
    .expect("upload req");
  up_req
    .extensions_mut()
    .insert(ConnectInfo(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 43001)));
  let up_resp = app.clone().oneshot(up_req).await.expect("upload resp");
  assert_eq!(up_resp.status(), StatusCode::OK);
  let up_bytes = to_bytes(up_resp.into_body(), 1024 * 1024).await.expect("bytes");
  let up_json: Value = serde_json::from_slice(&up_bytes).expect("json");
  let saved_path = up_json["images"][0]["path"].as_str().expect("saved path");
  assert!(Path::new(saved_path).is_file(), "uploaded image must exist on disk");

  let (st_del, _) = send_json(&app, Method::DELETE, "/api/v1/sessions/sess-web", None).await;
  assert_eq!(st_del, StatusCode::OK);
  assert!(state.storage.get_session("sess-web").expect("get").is_none());
  assert!(!Path::new(saved_path).exists(), "uploads dir must be cleaned on delete");
}

// --- P3-U5: service_logs 定容自动清理与旧磁盘日志清理 ---
#[test]
fn p3_u5_service_logs_pruning_and_disk_cleanup() {
  let temp = P3TempDir::new();
  let storage = Storage::open(temp.path.join("logs.db")).expect("open");
  storage.migrate().expect("migrate");

  let mut batch = Vec::new();
  for i in 0..30 {
    let level = if i % 5 == 0 { "error" } else { "info" };
    batch.push(NewServiceLog {
      level: level.to_string(),
      target: "test".to_string(),
      session_id: None,
      message: format!("log-entry-{i}"),
      unread: level != "info",
      created_at: chrono::Utc::now().to_rfc3339(),
    });
  }
  storage
    .insert_service_logs_batch(&batch, 20, 1024 * 1024)
    .expect("batch insert");

  let all = storage.list_service_logs(None, 100).expect("list");
  assert!(all.len() < 30, "oldest logs should be pruned");
  assert_eq!(all[0].message, "log-entry-29", "newest log must be kept");

  let unread = storage.unread_error_count().expect("unread");
  assert!(unread > 0);
  storage.ack_errors().expect("ack");
  assert_eq!(storage.unread_error_count().expect("unread after ack"), 0);

  // 磁盘日志总大小超限清理
  let log_dir = temp.path.join("disk_logs");
  fs::create_dir_all(&log_dir).expect("mkdir");
  fs::write(log_dir.join("a.log"), vec![b'x'; 200]).expect("write a");
  fs::write(log_dir.join("b.log"), vec![b'y'; 200]).expect("write b");
  cleanup_old_log_files(&log_dir, 3600, 250);
  let remaining = fs::read_dir(&log_dir).expect("read").count();
  assert!(remaining <= 1);
}

// --- P3-U6: 外部删会话 30s mtime 轮询协程自动清理 ---
#[tokio::test]
async fn p3_u6_external_deletion_reaper_cleans_stale_session() {
  let temp = P3TempDir::new();
  let gemini = temp.path.join("mock_gemini");
  create_mock_summaries_db(&gemini, &[("keep-1", "Keep", "/tmp"), ("gone-1", "Gone", "/tmp")]);

  let state = build_p3_state(&temp, gemini.clone());
  let mut ws_rx = state.ws_hub.subscribe();
  let now = chrono::Utc::now().to_rfc3339();
  for sid in ["keep-1", "gone-1"] {
    state
      .storage
      .upsert_session(&StoredSession {
        session_id: sid.to_string(),
        cwd: temp.path.to_string_lossy().to_string(),
        title: sid.to_string(),
        custom_title: false,
        pinned: false,
        sort_order: 0,
        auto_play: true,
        approval_sound: true,
        mode_id: "default".to_string(),
        model_id: String::new(),
        config_options_json: "[]".to_string(),
        available_commands_json: "[]".to_string(),
        sandbox: false,
        skip_permissions: false,
        usage_used: 0,
        usage_size: 0,
        run_state: "idle".to_string(),
        created_at: now.clone(),
        updated_at: now.clone(),
      })
      .expect("upsert");
  }

  let stop = CancellationToken::new();
  let _reaper = state
    .sessions
    .spawn_external_deletion_reaper(Duration::from_millis(80), stop.clone());

  tokio::time::sleep(Duration::from_millis(120)).await;
  // 从 summaries.db 删除 gone-1
  create_mock_summaries_db(&gemini, &[("keep-1", "Keep", "/tmp")]);

  let deleted_id = tokio::time::timeout(Duration::from_secs(2), async {
    loop {
      if let Ok(env) = ws_rx.recv().await
        && let WsEvent::SessionDeleted { session_id } = env.event
      {
        return session_id;
      }
    }
  })
  .await
  .expect("reaper must broadcast SessionDeleted");

  assert_eq!(deleted_id, "gone-1");
  assert!(state.storage.get_session("gone-1").expect("get").is_none());
  assert!(state.storage.get_session("keep-1").expect("get").is_some());
  stop.cancel();

  // R8-2: Mock 返回 -32002 时自动删库、返回 404 并广播 session_deleted
  let mock_32002 = temp.path.join("mock_32002.py");
  fs::write(
    &mock_32002,
    r#"#!/usr/bin/env python3
import json, sys
for raw in sys.stdin:
    msg = json.loads(raw)
    m = msg.get("method")
    rid = msg.get("id")
    if m == "initialize":
        sys.stdout.write(json.dumps({"jsonrpc":"2.0","id":rid,"result":{"protocolVersion":1,"agentInfo":{"name":"m","version":"1"}}})+"\n")
    elif m in ("session/load", "session/resume"):
        sys.stdout.write(json.dumps({"jsonrpc":"2.0","id":rid,"error":{"code":-32002,"message":"Session not found"}})+"\n")
    sys.stdout.flush()
"#,
  )
  .expect("write mock 32002");
  let mut perms = fs::metadata(&mock_32002).expect("meta").permissions();
  perms.set_mode(0o755);
  fs::set_permissions(&mock_32002, perms).expect("chmod");

  let app = build_router(Arc::clone(&state));
  let (st_404, body_404) = send_json(
    &app,
    Method::POST,
    "/api/v1/sessions/open",
    Some(json!({
      "cwd": temp.path,
      "session_id": "keep-1",
      "program": mock_32002,
    })),
  )
  .await;
  assert_eq!(st_404, StatusCode::NOT_FOUND);
  assert_eq!(body_404["error"], json!("session_not_found_in_agent"));
  assert!(state.storage.get_session("keep-1").expect("get").is_none());
}

// --- P3-U7: 拉起失败与 ACP 控制面短超时 ---
#[tokio::test]
async fn p3_u7_spawn_failure_and_rpc_timeout() {
  let temp = P3TempDir::new();
  // 1. 不存在的 program 返回 SpawnFailed
  let bad_opts = SessionLaunchOptions {
    cwd: temp.path.clone(),
    sandbox: false,
    dangerously_skip_permissions: false,
    program: Some("nonexistent_acp_binary_xyz".to_string()),
    agent: None,
  };
  let err = ManagedProcess::spawn(bad_opts.to_process_spec("agy", Duration::from_secs(1)))
    .err()
    .expect("must fail");
  assert!(matches!(err, AcpError::SpawnFailed { .. }));

  // 2. 无响应子进程（sleep 静默挂起）在短超时 200ms 内返回 AcpError::Timeout
  let mut spec = ProcessSpec::new("sh", vec!["-c".to_string(), "sleep 5".to_string()]);
  spec.cwd = Some(temp.path.clone());
  let mut proc = ManagedProcess::spawn(spec).expect("spawn cat");
  let (tx, _rx) = mpsc::channel::<AcpEvent>(16);
  let client = AcpClient::attach(&mut proc, tx).expect("attach");
  let res = client
    .initialize_with_timeout(Duration::from_millis(200))
    .await;
  assert!(matches!(res, Err(AcpError::Timeout(_))));
  drop(client);
  let _ = proc.graceful_terminate(Duration::from_millis(300)).await;
}

// --- P3-U8: Send Immediately（运行中立即发送新消息，旧句柄提前返回不误切 Idle） ---
#[tokio::test]
async fn p3_u8_send_immediately_supersedes_running_turn_without_early_idle() {
  let temp = P3TempDir::new();
  let mock_steer = temp.path.join("mock_steer.py");
  fs::write(
    &mock_steer,
    r#"#!/usr/bin/env python3
import json, sys, threading, time

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

first_req_id = None
for raw in sys.stdin:
    msg = json.loads(raw)
    m = msg.get("method")
    rid = msg.get("id")
    if m == "initialize":
        send({"jsonrpc": "2.0", "id": rid, "result": {"protocolVersion": 1, "agentInfo": {"name": "m", "version": "1"}}})
    elif m == "session/new":
        send({"jsonrpc": "2.0", "id": rid, "result": {"sessionId": "steer-sess-1", "configOptions": []}})
    elif m == "session/prompt":
        text = (msg.get("params") or {}).get("prompt", [{}])[0].get("text", "")
        if text == "slow-1":
            first_req_id = rid
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "steer-sess-1", "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "part-1"}}}})
        elif text == "steer-2":
            # 模拟 S16 真实采样：先立即结束旧请求，再延时完成新请求
            if first_req_id is not None:
                send({"jsonrpc": "2.0", "id": first_req_id, "result": {"stopReason": "end_turn"}})
                first_req_id = None
            def finish_second(req_id):
                time.sleep(0.25)
                send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "steer-sess-1", "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "STEER_DONE"}}}})
                send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "end_turn"}})
            threading.Thread(target=finish_second, args=(rid,), daemon=True).start()
    elif m == "session/close":
        send({"jsonrpc": "2.0", "id": rid, "result": {}})
"#,
  )
  .expect("write mock_steer");
  let mut perms = fs::metadata(&mock_steer).expect("meta").permissions();
  perms.set_mode(0o755);
  fs::set_permissions(&mock_steer, perms).expect("chmod");

  let state = build_p3_state(&temp, temp.path.join("mock_gemini"));
  let app = build_router(Arc::clone(&state));

  let (st_open, _) = send_json(
    &app,
    Method::POST,
    "/api/v1/sessions/open",
    Some(json!({ "cwd": temp.path, "program": mock_steer })),
  )
  .await;
  assert_eq!(st_open, StatusCode::OK);

  // 第 1 条 prompt 进入 Running
  let (st_p1, _) = send_json(
    &app,
    Method::POST,
    "/api/v1/sessions/steer-sess-1/prompt",
    Some(json!({ "text": "slow-1" })),
  )
  .await;
  assert_eq!(st_p1, StatusCode::OK);
  tokio::time::sleep(Duration::from_millis(60)).await;

  // Running 态直接发起第 2 条 prompt（Send Immediately）
  let (st_p2, _) = send_json(
    &app,
    Method::POST,
    "/api/v1/sessions/steer-sess-1/prompt",
    Some(json!({ "text": "steer-2" })),
  )
  .await;
  assert_eq!(st_p2, StatusCode::OK);

  // 80ms 时第 1 条已提前返回，但第 2 条仍在运行中 -> 会话必须保持 Running 不误切 Idle
  tokio::time::sleep(Duration::from_millis(80)).await;
  let views_mid = state.sessions.list_runtime_views().await;
  assert_eq!(format!("{:?}", views_mid[0].run_state), "Running");

  // 等待第 2 条完成 -> 会话真正回到 Idle，且两轮均已落盘
  tokio::time::sleep(Duration::from_millis(350)).await;
  let views_end = state.sessions.list_runtime_views().await;
  assert_eq!(format!("{:?}", views_end[0].run_state), "Idle");

  let turns = state.storage.list_turns("steer-sess-1", 10, None).expect("turns");
  assert_eq!(turns.len(), 2);
  assert_eq!(turns[0].stop_reason.as_deref(), Some("superseded"));
  assert_eq!(turns[1].response_text, "STEER_DONE");
  assert_eq!(turns[1].status, "done");

  let _ = state.sessions.drain_all(Duration::from_secs(2)).await;
}

// --- P3-U9: 服务重启后重置离线 running 会话为 faulted，且 POST /close 幂等清理离线会话 ---
#[tokio::test]
async fn p3_u9_startup_resets_stale_running_and_close_offline_session() {
  let temp = P3TempDir::new();
  let state = build_p3_state(&temp, temp.path.join("mock_gemini"));
  let now = chrono::Utc::now().to_rfc3339();
  state
    .storage
    .upsert_session(&StoredSession {
      session_id: "stale-running-1".to_string(),
      cwd: temp.path.to_string_lossy().to_string(),
      title: "Stale".to_string(),
      custom_title: false,
      pinned: false,
      sort_order: 0,
      auto_play: true,
      approval_sound: true,
      mode_id: "default".to_string(),
      model_id: "gemini-4-neon".to_string(),
      config_options_json: "[]".to_string(),
      available_commands_json: "[]".to_string(),
      sandbox: false,
      skip_permissions: false,
      usage_used: 0,
      usage_size: 0,
      run_state: "running".to_string(),
      created_at: now.clone(),
      updated_at: now.clone(),
    })
    .expect("upsert stale session");
  state
    .storage
    .upsert_turn(&StoredTurn {
      id: 0,
      session_id: "stale-running-1".to_string(),
      turn_index: 0,
      user_text: "unfinished".to_string(),
      user_images_json: "[]".to_string(),
      thinking_text: String::new(),
      response_text: String::new(),
      tool_calls: Vec::new(),
      plan_steps: Vec::new(),
      stop_reason: None,
      usage: None,
      status: "running".to_string(),
      created_at: now.clone(),
      updated_at: now,
    })
    .expect("upsert stale turn");

  // 1. 模拟服务重启初始化重置
  let (reset_sessions, reset_turns, _) = state
    .storage
    .reset_offline_sessions_on_startup()
    .expect("reset");
  assert_eq!(reset_sessions, 1);
  assert_eq!(reset_turns, 1);
  let after_sess = state
    .storage
    .get_session("stale-running-1")
    .expect("get")
    .expect("exists");
  assert_eq!(after_sess.run_state, "faulted");
  let after_turns = state.storage.list_turns("stale-running-1", 5, None).expect("turns");
  assert_eq!(after_turns[0].status, "error");
  assert_eq!(after_turns[0].stop_reason.as_deref(), Some("server_restarted"));

  // 2. 离线会话调用 POST /close 必须返回 200 并清理自有库记录
  let app = build_router(Arc::clone(&state));
  let (st_close, _) = send_json(
    &app,
    Method::POST,
    "/api/v1/sessions/stale-running-1/close",
    None,
  )
  .await;
  assert_eq!(st_close, StatusCode::OK);
  assert!(state.storage.get_session("stale-running-1").expect("get").is_none());

  // 3. 再次关闭不存在的会话返回 404
  let (st_404, _) = send_json(
    &app,
    Method::POST,
    "/api/v1/sessions/stale-running-1/close",
    None,
  )
  .await;
  assert_eq!(st_404, StatusCode::NOT_FOUND);
}
