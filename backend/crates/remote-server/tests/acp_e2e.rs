//! P2 隔离真机集成测试（E1-E8，`#[ignore]`）：
//! 运行命令：`cargo test --manifest-path backend/Cargo.toml --test acp_e2e -- --ignored --nocapture`
//! 所有测试均在项目内 `.tmp/e2e-<uuid>/` 空目录执行，严禁写入 `~/.gemini/` 与项目源码。

use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use acp_core::{PromptBlock, SessionLaunchOptions};
use agy_ext::{AgentExtension, NoopExtension};
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, StatusCode};
use remote_server::config::{AppConfig, CliArgs, EnvOverrides};
use remote_server::routes::build_router;
use remote_server::session::{
  CommandError, SessionCommand, SessionManager, SessionRunState,
};
use remote_server::state::{AppState, ServiceState};
use remote_server::storage::Storage;
use remote_server::ws::WsHub;
use serde_json::json;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use uuid::Uuid;

/// 8x8 纯红色 PNG 图片（来自 S10 真实采样）。
const RED_8X8_PNG_BASE64: &str =
  "iVBORw0KGgoAAAANSUhEUgAAAAgAAAAICAIAAABLbSncAAAAEklEQVR4nGP4z8CAFWEXHbQSACj/P8Fu7N9hAAAAAElFTkSuQmCC";

struct E2eWorkdir {
  path: PathBuf,
}

impl E2eWorkdir {
  fn new() -> Self {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let project_root = manifest_dir
      .parent()
      .and_then(|p| p.parent())
      .and_then(|p| p.parent())
      .expect("resolve project root");
    let path = project_root
      .join(".tmp")
      .join(format!("e2e-{}", Uuid::new_v4()));
    fs::create_dir_all(&path).expect("create e2e dir");
    Self { path }
  }
}

impl Drop for E2eWorkdir {
  fn drop(&mut self) {
    let _ = fs::remove_dir_all(&self.path);
  }
}

fn build_e2e_state(dir: &E2eWorkdir) -> Arc<AppState> {
  let config_path = dir.path.join("config.json");
  fs::write(&config_path, r#"{"allowed_ips":["127.0.0.1/32"]}"#).expect("write cfg");
  let cli = CliArgs {
    data_dir: Some(dir.path.clone()),
    config: Some(config_path),
    static_dir: Some(dir.path.join("no-static")),
    ..CliArgs::default()
  };
  let config = Arc::new(AppConfig::load_with_env(&cli, &EnvOverrides::default()).expect("cfg"));
  let storage = Arc::new(Storage::open(config.db_path()).expect("db"));
  storage.migrate().expect("migrate");
  let ws_hub = Arc::new(WsHub::new(128));
  let extension: Arc<dyn AgentExtension> = Arc::new(NoopExtension);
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

fn default_e2e_opts(dir: &E2eWorkdir) -> SessionLaunchOptions {
  SessionLaunchOptions {
    cwd: dir.path.clone(),
    sandbox: false,
    dangerously_skip_permissions: false,
    program: None,
    agent: None,
  }
}

async fn set_fast_model(state: &Arc<AppState>, session_id: &str) {
  let (tx1, rx1) = oneshot::channel();
  state
    .sessions
    .dispatch(
      session_id,
      SessionCommand::SetConfigOption {
        config_id: "model".to_string(),
        value: "gemini-4-neon".to_string(),
        reply: tx1,
      },
    )
    .await
    .expect("dispatch set model");
  rx1.await.expect("recv set model").expect("set model gemini-4-neon ok");

  let (tx2, rx2) = oneshot::channel();
  state
    .sessions
    .dispatch(
      session_id,
      SessionCommand::SetConfigOption {
        config_id: "thought_level".to_string(),
        value: "low".to_string(),
        reply: tx2,
      },
    )
    .await
    .expect("dispatch set thought_level");
  rx2.await.expect("recv thought_level").expect("set thought_level low ok");
}

async fn send_text_turn(state: &Arc<AppState>, session_id: &str, text: &str) {
  let (tx, rx) = oneshot::channel();
  state
    .sessions
    .dispatch(
      session_id,
      SessionCommand::SendPrompt {
        user_text: text.to_string(),
        blocks: vec![PromptBlock::Text {
          text: text.to_string(),
        }],
        user_images_json: "[]".to_string(),
        reply: tx,
      },
    )
    .await
    .expect("dispatch prompt");
  rx.await.expect("recv prompt").expect("prompt ok");
}

async fn wait_until_state(
  state: &Arc<AppState>,
  session_id: &str,
  target: SessionRunState,
  timeout: Duration,
) {
  tokio::time::timeout(timeout, async {
    loop {
      let views = state.sessions.list_runtime_views().await;
      if let Some(v) = views.iter().find(|s| s.session_id == session_id)
        && v.run_state == target
      {
        return;
      }
      tokio::time::sleep(Duration::from_millis(150)).await;
    }
  })
  .await
  .unwrap_or_else(|_| panic!("session did not reach {target:?} in time"));
}

// --- E1 & E2: 真实 initialize / session_list / session_new 与无害两轮上下文对话 ---
#[tokio::test]
#[ignore]
async fn e1_e2_real_initialize_and_multi_turn_chat() {
  let dir = E2eWorkdir::new();
  let state = build_e2e_state(&dir);

  let history = state
    .sessions
    .list_history_sessions(&dir.path, "agy", Duration::from_secs(3))
    .await
    .expect("session/list");
  println!("E1 session/list count = {}", history.len());

  let view = state
    .sessions
    .open_or_resume_session(default_e2e_opts(&dir), None, "agy", Duration::from_secs(3))
    .await
    .expect("session/new");
  assert!(!view.session_id.is_empty());
  set_fast_model(&state, &view.session_id).await;

  send_text_turn(&state, &view.session_id, "记住暗号：BLUE-42，只回复 OK").await;
  wait_until_state(&state, &view.session_id, SessionRunState::Idle, Duration::from_secs(60)).await;

  send_text_turn(&state, &view.session_id, "刚才的暗号是什么？只输出暗号本身").await;
  wait_until_state(&state, &view.session_id, SessionRunState::Idle, Duration::from_secs(60)).await;

  let turns = state.storage.list_turns(&view.session_id, 10, None).expect("turns");
  assert_eq!(turns.len(), 2);
  assert!(turns[1].response_text.contains("BLUE-42"));

  let report = state.sessions.drain_all(Duration::from_secs(5)).await;
  assert_eq!(report.graceful_count, 1);
}

// --- E3: 图片多模态输入 ---
#[tokio::test]
#[ignore]
async fn e3_real_image_multimodal_prompt() {
  let dir = E2eWorkdir::new();
  let state = build_e2e_state(&dir);
  let view = state
    .sessions
    .open_or_resume_session(default_e2e_opts(&dir), None, "agy", Duration::from_secs(3))
    .await
    .expect("open");
  set_fast_model(&state, &view.session_id).await;

  let (tx, rx) = oneshot::channel();
  state
    .sessions
    .dispatch(
      &view.session_id,
      SessionCommand::SendPrompt {
        user_text: "这张图片的主色调是什么？用中文简短回答".to_string(),
        blocks: vec![
          PromptBlock::Image {
            data: RED_8X8_PNG_BASE64.to_string(),
            mime_type: "image/png".to_string(),
          },
          PromptBlock::Text {
            text: "这张图片的主色调是什么？用中文简短回答".to_string(),
          },
        ],
        user_images_json: r#"[{"mime_type":"image/png"}]"#.to_string(),
        reply: tx,
      },
    )
    .await
    .expect("dispatch");
  rx.await.expect("recv").expect("ok");
  wait_until_state(&state, &view.session_id, SessionRunState::Idle, Duration::from_secs(60)).await;

  let turns = state.storage.list_turns(&view.session_id, 5, None).expect("turns");
  let last = turns.last().expect("turn");
  assert_eq!(last.stop_reason.as_deref(), Some("end_turn"));
  assert!(
    last.response_text.contains('红') || last.response_text.to_lowercase().contains("red"),
    "unexpected image reply: {}",
    last.response_text
  );

  let _ = state.sessions.drain_all(Duration::from_secs(5)).await;
}

// --- E4: 工具权限审批（批准 allow + 拒绝 deny 双路径） ---
#[tokio::test]
#[ignore]
async fn e4_real_tool_approval_allow_and_deny() {
  let dir = E2eWorkdir::new();
  let state = build_e2e_state(&dir);
  let view = state
    .sessions
    .open_or_resume_session(default_e2e_opts(&dir), None, "agy", Duration::from_secs(3))
    .await
    .expect("open");
  set_fast_model(&state, &view.session_id).await;

  // 路径 1: allow
  send_text_turn(&state, &view.session_id, "请运行命令 `echo e4-allow-ok` 并输出执行结果").await;
  wait_until_state(&state, &view.session_id, SessionRunState::WaitingApproval, Duration::from_secs(60)).await;
  let approvals = state.storage.list_pending_approvals().expect("approvals");
  assert!(!approvals.is_empty());
  let req_id = approvals[0].request_id.clone();

  let (rtx, rrx) = oneshot::channel();
  state
    .sessions
    .dispatch(
      &view.session_id,
      SessionCommand::RespondApproval {
        request_id: req_id,
        option_id: "allow".to_string(),
        reply: rtx,
      },
    )
    .await
    .expect("allow");
  rrx.await.expect("recv").expect("ok");
  wait_until_state(&state, &view.session_id, SessionRunState::Idle, Duration::from_secs(60)).await;

  let turns1 = state.storage.list_turns(&view.session_id, 5, None).expect("turns1");
  assert!(turns1[0].tool_calls.iter().any(|t| t.status == "completed"));

  // 路径 2: deny
  send_text_turn(&state, &view.session_id, "请运行命令 `echo e4-deny-test`").await;
  wait_until_state(&state, &view.session_id, SessionRunState::WaitingApproval, Duration::from_secs(60)).await;
  let approvals2 = state.storage.list_pending_approvals().expect("approvals2");
  let req_id2 = approvals2[0].request_id.clone();

  let (dtx, drx) = oneshot::channel();
  state
    .sessions
    .dispatch(
      &view.session_id,
      SessionCommand::RespondApproval {
        request_id: req_id2,
        option_id: "deny".to_string(),
        reply: dtx,
      },
    )
    .await
    .expect("deny");
  drx.await.expect("recv").expect("ok");
  wait_until_state(&state, &view.session_id, SessionRunState::Idle, Duration::from_secs(60)).await;

  let turns2 = state.storage.list_turns(&view.session_id, 5, None).expect("turns2");
  assert!(turns2[1].tool_calls.iter().any(|t| t.status == "failed"));

  let _ = state.sessions.drain_all(Duration::from_secs(5)).await;
}

// --- E5: 运行中 session/cancel 与恢复 ---
#[tokio::test]
#[ignore]
async fn e5_real_cancel_and_recover() {
  let dir = E2eWorkdir::new();
  let state = build_e2e_state(&dir);
  let view = state
    .sessions
    .open_or_resume_session(default_e2e_opts(&dir), None, "agy", Duration::from_secs(3))
    .await
    .expect("open");
  set_fast_model(&state, &view.session_id).await;

  send_text_turn(&state, &view.session_id, "请逐条列举 1 到 200 的整数并逐个写一句解释").await;
  tokio::time::sleep(Duration::from_millis(1200)).await;

  let (ctx, crx) = oneshot::channel();
  state
    .sessions
    .dispatch(&view.session_id, SessionCommand::CancelActive { reply: ctx })
    .await
    .expect("cancel");
  crx.await.expect("recv").expect("ok");
  wait_until_state(&state, &view.session_id, SessionRunState::Idle, Duration::from_secs(30)).await;

  let turns1 = state.storage.list_turns(&view.session_id, 5, None).expect("turns1");
  assert_eq!(turns1[0].stop_reason.as_deref(), Some("cancelled"));

  // 恢复新提问
  send_text_turn(&state, &view.session_id, "仅回复 OK").await;
  wait_until_state(&state, &view.session_id, SessionRunState::Idle, Duration::from_secs(60)).await;
  let turns2 = state.storage.list_turns(&view.session_id, 5, None).expect("turns2");
  assert_eq!(turns2[1].stop_reason.as_deref(), Some("end_turn"));

  let _ = state.sessions.drain_all(Duration::from_secs(5)).await;
}

// --- E6: 模式、模型、思考深度与斜杠命令 ---
#[tokio::test]
#[ignore]
async fn e6_real_mode_model_thought_and_slash_commands() {
  let dir = E2eWorkdir::new();
  let state = build_e2e_state(&dir);
  let app = build_router(Arc::clone(&state));
  let view = state
    .sessions
    .open_or_resume_session(default_e2e_opts(&dir), None, "agy", Duration::from_secs(3))
    .await
    .expect("open");

  // 1. SetMode 合法与非法
  let (m1_tx, m1_rx) = oneshot::channel();
  state
    .sessions
    .dispatch(
      &view.session_id,
      SessionCommand::SetMode {
        mode_id: "accept-edits".to_string(),
        reply: m1_tx,
      },
    )
    .await
    .expect("dispatch");
  m1_rx.await.expect("recv").expect("accept-edits ok");

  let (m2_tx, m2_rx) = oneshot::channel();
  state
    .sessions
    .dispatch(
      &view.session_id,
      SessionCommand::SetMode {
        mode_id: "nonexistent-mode".to_string(),
        reply: m2_tx,
      },
    )
    .await
    .expect("dispatch");
  assert!(matches!(m2_rx.await.expect("recv"), Err(CommandError::BadRequest(_))));

  // 2. SetConfigOption(thought_level=low) 与 SetConfigOption(model=gemini-4-carbon)
  let (c1_tx, c1_rx) = oneshot::channel();
  state
    .sessions
    .dispatch(
      &view.session_id,
      SessionCommand::SetConfigOption {
        config_id: "thought_level".to_string(),
        value: "low".to_string(),
        reply: c1_tx,
      },
    )
    .await
    .expect("dispatch");
  let opts1 = c1_rx.await.expect("recv").expect("thought_level low ok");
  assert!(!opts1.is_empty());

  let (c2_tx, c2_rx) = oneshot::channel();
  state
    .sessions
    .dispatch(
      &view.session_id,
      SessionCommand::SetConfigOption {
        config_id: "model".to_string(),
        value: "gemini-4-carbon".to_string(),
        reply: c2_tx,
      },
    )
    .await
    .expect("dispatch");
  let opts2 = c2_rx.await.expect("recv").expect("model gemini-4-carbon ok");
  assert!(opts2.iter().any(|o| o.id == "model" && o.current_value == "gemini-4-carbon"));

  // 3. /compact 正常执行；/help /usage /undo 被路由拦截 400
  send_text_turn(&state, &view.session_id, "/compact").await;
  wait_until_state(&state, &view.session_id, SessionRunState::Idle, Duration::from_secs(60)).await;

  for cmd in ["/help", "/usage", "/undo"] {
    let mut req = Request::builder()
      .method(Method::POST)
      .uri(format!("/api/v1/sessions/{}/prompt", view.session_id))
      .header("content-type", "application/json")
      .body(Body::from(json!({ "text": cmd }).to_string()))
      .expect("req");
    req.extensions_mut()
      .insert(ConnectInfo(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 42000)));
    let resp = app.clone().oneshot(req).await.expect("resp");
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
  }

  let _ = state.sessions.drain_all(Duration::from_secs(5)).await;
}

// --- E7: 平滑重启切换 --dangerously-skip-permissions 与进程回收 ---
#[tokio::test]
#[ignore]
async fn e7_real_restart_skip_permissions_and_resume() {
  let dir = E2eWorkdir::new();
  let state = build_e2e_state(&dir);
  let view = state
    .sessions
    .open_or_resume_session(default_e2e_opts(&dir), None, "agy", Duration::from_secs(3))
    .await
    .expect("open");
  set_fast_model(&state, &view.session_id).await;

  send_text_turn(&state, &view.session_id, "记住暗号：GREEN-99，只回复 OK").await;
  wait_until_state(&state, &view.session_id, SessionRunState::Idle, Duration::from_secs(60)).await;

  // 平滑重启开启 --dangerously-skip-permissions 并 session/resume 接管
  let (rtx, rrx) = oneshot::channel();
  state
    .sessions
    .dispatch(
      &view.session_id,
      SessionCommand::RestartProcess {
        sandbox: false,
        dangerously_skip_permissions: true,
        reply: rtx,
      },
    )
    .await
    .expect("restart");
  let restarted = rrx.await.expect("recv").expect("restart ok");
  assert!(restarted.skip_permissions);

  // 免审批执行 echo 并验证仍记住第 1 轮暗号
  send_text_turn(
    &state,
    &view.session_id,
    "运行命令 `echo skip-perm-e7`，并在回复中同时说出刚才记住的暗号",
  )
  .await;
  wait_until_state(&state, &view.session_id, SessionRunState::Idle, Duration::from_secs(60)).await;

  assert!(state.storage.list_pending_approvals().expect("approvals").is_empty());
  let turns = state.storage.list_turns(&view.session_id, 10, None).expect("turns");
  assert!(turns.last().expect("turn").response_text.contains("GREEN-99"));

  let report = state.sessions.drain_all(Duration::from_secs(5)).await;
  assert_eq!(report.graceful_count, 1);
  assert_eq!(report.forced_count, 0);
}

// --- E8-补: 真实子进程被外部 SIGKILL 强制终止并经 SessionManager 恢复 ---
#[cfg(unix)]
#[tokio::test]
#[ignore]
async fn e8_real_process_external_kill_and_resume() {
  let dir = E2eWorkdir::new();
  let state = build_e2e_state(&dir);
  let opts = default_e2e_opts(&dir);
  let view = state
    .sessions
    .open_or_resume_session(opts.clone(), None, "agy", Duration::from_secs(3))
    .await
    .expect("open");
  let pid = view.process_pid.expect("pid");
  set_fast_model(&state, &view.session_id).await;

  send_text_turn(&state, &view.session_id, "请用 500 字详细介绍 TCP 协议").await;
  tokio::time::sleep(Duration::from_millis(600)).await;

  assert!(
    std::process::Command::new("kill")
      .args(["-9", &pid.to_string()])
      .status()
      .expect("kill -9")
      .success()
  );

  wait_until_state(&state, &view.session_id, SessionRunState::Faulted, Duration::from_secs(5)).await;
  let turns = state.storage.list_turns(&view.session_id, 10, None).expect("turns");
  assert_eq!(turns.last().expect("turn").status, "error");

  // P2-R6: 不手动 remove_session，直接 open_or_resume_session 自动清理 Faulted 并走 session/resume 恢复
  let recovered = state
    .sessions
    .open_or_resume_session(opts, Some(view.session_id.clone()), "agy", Duration::from_secs(3))
    .await
    .expect("resume automatically after kill");
  assert_eq!(recovered.run_state, SessionRunState::Idle);

  send_text_turn(&state, &recovered.session_id, "仅回复 OK").await;
  wait_until_state(&state, &recovered.session_id, SessionRunState::Idle, Duration::from_secs(60)).await;

  let _ = state.sessions.drain_all(Duration::from_secs(5)).await;
}
