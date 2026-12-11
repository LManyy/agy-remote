//! P1 验收自动化测试集（覆盖 T1-T11，含 R1-R4 与 R6 回归验证）。
//!
//! 所有临时文件统一建在项目内 `.tmp/test-<uuid>/` 并在测试结束时自动清理。

use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use acp_core::{AcpError, AcpEvent, ManagedProcess, ProcessSpec, ProcessState, TerminationStage};
use agy_ext::{AgentExtension, NoopExtension};
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use futures_util::{SinkExt, StreamExt};
use remote_server::config::{AppConfig, CliArgs, EnvOverrides};
use remote_server::routes::{build_router, ensure_accepting_new_work};
use remote_server::session::{
  SessionActor, SessionActorConfig, SessionCommand, SessionEntry, SessionManager,
  SessionRunState, SessionRuntimeView,
};
use remote_server::state::{AppState, ServiceState};
use remote_server::storage::Storage;
use remote_server::ws::{WsEvent, WsHub};
use serde_json::json;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot, watch};
use tokio_tungstenite::tungstenite::Message as TungsteniteMessage;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use uuid::Uuid;

/// 作用域临时目录守卫：在项目内 `.tmp/test-<uuid>/` 创建目录并在 Drop 时清理。
struct ProjectTempDir {
  path: PathBuf,
}

impl ProjectTempDir {
  fn new() -> Self {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let project_root = manifest_dir
      .parent()
      .and_then(|p| p.parent())
      .and_then(|p| p.parent())
      .expect("resolve project root");
    let path = project_root
      .join(".tmp")
      .join(format!("test-{}", Uuid::new_v4()));
    fs::create_dir_all(&path).expect("create project temp dir");
    Self { path }
  }
}

impl Drop for ProjectTempDir {
  fn drop(&mut self) {
    let _ = fs::remove_dir_all(&self.path);
  }
}

fn build_test_app_state(
  temp: &ProjectTempDir,
  allowed_ips: Vec<String>,
  trusted_proxies: Vec<String>,
) -> Arc<AppState> {
  let config_path = temp.path.join("config.json");
  let cfg_json = json!({
    "allowed_ips": allowed_ips,
    "trusted_proxies": trusted_proxies,
  });
  fs::write(&config_path, cfg_json.to_string()).expect("write test config");

  let cli = CliArgs {
    data_dir: Some(temp.path.clone()),
    config: Some(config_path),
    static_dir: Some(temp.path.join("nonexistent-static")),
    ..CliArgs::default()
  };
  let config = Arc::new(AppConfig::load_with_env(&cli, &EnvOverrides::default()).expect("load config"));
  let storage = Arc::new(Storage::open(config.db_path()).expect("open db"));
  storage.migrate().expect("migrate db");

  let ws_hub = Arc::new(WsHub::new(64));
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
    .expect("enter running");
  state
}

// --- T1: 配置加载与优先级测试 ---
#[test]
fn t1_config_loading_priority_and_fail_fast() {
  let temp = ProjectTempDir::new();
  let cli = CliArgs {
    data_dir: Some(temp.path.clone()),
    ..CliArgs::default()
  };

  let default_cfg = AppConfig::load_with_env(&cli, &EnvOverrides::default()).expect("default config");
  assert_eq!(default_cfg.host, "0.0.0.0");
  assert_eq!(default_cfg.port, 18765);
  assert_eq!(default_cfg.shutdown_timeout_secs, 30);

  let config_path = temp.path.join("config.json");
  fs::write(
    &config_path,
    r#"{"host":"127.0.0.1","port":19000,"allowed_ips":["10.0.0.0/24"]}"#,
  )
  .expect("write config.json");
  let file_cfg = AppConfig::load_with_env(&cli, &EnvOverrides::default()).expect("file config");
  assert_eq!(file_cfg.host, "127.0.0.1");
  assert_eq!(file_cfg.port, 19000);
  assert_eq!(file_cfg.allowed_ips.len(), 1);

  let env_ov = EnvOverrides {
    port: Some("19001".to_string()),
    host: Some("10.1.1.1".to_string()),
    ..EnvOverrides::default()
  };
  let cli_ov = CliArgs {
    data_dir: Some(temp.path.clone()),
    port: Some(19002),
    ..CliArgs::default()
  };
  let merged = AppConfig::load_with_env(&cli_ov, &env_ov).expect("merged config");
  assert_eq!(merged.host, "10.1.1.1");
  assert_eq!(merged.port, 19002);

  fs::write(&config_path, "{broken json").expect("write broken json");
  assert!(AppConfig::load_with_env(&cli, &EnvOverrides::default()).is_err());

  fs::write(&config_path, r#"{"allowed_ips":["not-a-cidr"]}"#).expect("write bad cidr");
  assert!(AppConfig::load_with_env(&cli, &EnvOverrides::default()).is_err());
}

// --- T2: 状态机流转测试 ---
#[test]
fn t2_state_machine_transitions() {
  assert!(ServiceState::Starting.can_transition_to(ServiceState::Running));
  assert!(ServiceState::Starting.can_transition_to(ServiceState::Stopped));
  assert!(ServiceState::Running.can_transition_to(ServiceState::Draining));
  assert!(ServiceState::Draining.can_transition_to(ServiceState::Stopped));

  assert!(!ServiceState::Starting.can_transition_to(ServiceState::Draining));
  assert!(!ServiceState::Stopped.can_transition_to(ServiceState::Running));
  assert!(!ServiceState::Draining.can_transition_to(ServiceState::Running));

  assert!(SessionRunState::Initializing.can_transition_to(SessionRunState::Idle));
  assert!(SessionRunState::Idle.can_transition_to(SessionRunState::Running));
  assert!(SessionRunState::Running.can_transition_to(SessionRunState::WaitingApproval));
  assert!(SessionRunState::WaitingApproval.can_transition_to(SessionRunState::Running));
  assert!(SessionRunState::Running.can_transition_to(SessionRunState::Idle));
  assert!(SessionRunState::Faulted.can_transition_to(SessionRunState::Closing));

  assert!(!SessionRunState::Idle.can_transition_to(SessionRunState::WaitingApproval));
  assert!(!SessionRunState::Closing.can_transition_to(SessionRunState::Idle));
}

// --- T3: SQLite 初始化与迁移测试 ---
#[test]
fn t3_sqlite_wal_migration_and_settings() {
  let temp = ProjectTempDir::new();
  let storage = Storage::open(temp.path.join("agy_remote.db")).expect("open sqlite");

  assert_eq!(storage.journal_mode().expect("journal_mode").to_lowercase(), "wal");
  assert!(storage.foreign_keys_enabled().expect("foreign_keys"));

  storage.migrate().expect("first migrate");
  storage.migrate().expect("second migrate");

  assert_eq!(storage.get_setting("theme").expect("get missing"), None);
  storage
    .set_setting("theme", r#""monokai""#)
    .expect("set setting");
  assert_eq!(
    storage.get_setting("theme").expect("get theme"),
    Some(r#""monokai""#.to_string())
  );
  storage.health_check().expect("health check");
}

// --- T4: 安全中间件测试 ---
#[tokio::test]
async fn t4_security_middleware_allowlist_and_proxy() {
  let temp = ProjectTempDir::new();
  let state = build_test_app_state(
    &temp,
    vec!["192.168.2.10/32".to_string()],
    vec!["10.0.0.1/32".to_string()],
  );
  let app = build_router(state);

  let mut req = Request::builder()
    .uri("/api/v1/health")
    .body(Body::empty())
    .expect("build health req");
  req.extensions_mut()
    .insert(ConnectInfo(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 40000)));
  let resp = app.clone().oneshot(req).await.expect("health resp");
  assert_eq!(resp.status(), StatusCode::OK);

  let mut req = Request::builder()
    .uri("/api/v1/sessions")
    .body(Body::empty())
    .expect("build sessions req");
  req.extensions_mut()
    .insert(ConnectInfo(SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 168, 2, 99)), 40001)));
  let resp = app.clone().oneshot(req).await.expect("forbidden resp");
  assert_eq!(resp.status(), StatusCode::FORBIDDEN);

  let mut req = Request::builder()
    .uri("/api/v1/sessions")
    .header("x-forwarded-for", "192.168.2.10")
    .body(Body::empty())
    .expect("build spoofed xff req");
  req.extensions_mut()
    .insert(ConnectInfo(SocketAddr::new(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2)), 40002)));
  let resp = app.clone().oneshot(req).await.expect("spoofed resp");
  assert_eq!(resp.status(), StatusCode::FORBIDDEN);

  let mut req = Request::builder()
    .uri("/api/v1/sessions")
    .header("x-forwarded-for", "192.168.2.10, 10.0.0.1")
    .body(Body::empty())
    .expect("build trusted xff req");
  req.extensions_mut()
    .insert(ConnectInfo(SocketAddr::new(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)), 40003)));
  let resp = app.oneshot(req).await.expect("trusted resp");
  assert_eq!(resp.status(), StatusCode::OK);
}

// --- T5: SessionActor 与路由分发测试（含 cwd 透出校验） ---
#[tokio::test]
async fn t5_session_actor_dispatch_and_read_snapshot() {
  let temp = ProjectTempDir::new();
  let state = build_test_app_state(&temp, vec!["127.0.0.1/32".to_string()], vec![]);

  let (cmd_tx, cmd_rx) = mpsc::channel(16);
  let (acp_tx, acp_rx) = mpsc::channel(16);
  let ext_rx = state.extension.subscribe_session("sess-1");
  let (state_tx, state_rx) = watch::channel(SessionRuntimeView::initial(
    "sess-1".to_string(),
    temp.path.clone(),
    ProcessState::Ready,
  ));
  let mut observer_rx = state_rx.clone();
  let session_token = CancellationToken::new();
  let force_token = CancellationToken::new();

  let actor = SessionActor::new(SessionActorConfig {
    session_id: "sess-1".to_string(),
    cwd: temp.path.clone(),
    title: String::new(),
    mode_id: "default".to_string(),
    model_id: String::new(),
    config_options: Vec::new(),
    available_commands: Vec::new(),
    sandbox: false,
    skip_permissions: false,
    agent_program: "agy".to_string(),
    agent_name: None,
    cmd_rx,
    acp_tx: None,
    acp_rx,
    ext_rx,
    state_tx,
    ws_hub: Arc::clone(&state.ws_hub),
    storage: None,
    acp_client: None,
    process: None,
    shutdown_token: session_token.clone(),
    force_token: force_token.clone(),
    process_stop_grace: Duration::from_secs(1),
  });
  let join_handle = tokio::spawn(actor.run());

  state
    .sessions
    .register_session(
      "sess-1".to_string(),
      SessionEntry {
        cmd_tx,
        state_rx,
        session_token,
        force_token,
        join_handle: Some(join_handle),
      },
    )
    .await
    .expect("register session");

  let (tx1, rx1) = oneshot::channel();
  state
    .sessions
    .dispatch(
      "sess-1",
      SessionCommand::SubmitTask {
        task_id: "task-1".to_string(),
        payload: json!({}),
        reply: tx1,
      },
    )
    .await
    .expect("dispatch submit");
  rx1.await.expect("recv submit").expect("submit ok");

  let views = state.sessions.list_runtime_views().await;
  assert_eq!(views.len(), 1);
  assert_eq!(views[0].cwd, temp.path);
  assert_eq!(views[0].run_state, SessionRunState::Running);
  assert_eq!(views[0].active_tasks, 1);

  observer_rx.borrow_and_update();
  acp_tx
    .send(AcpEvent::TaskCompleted {
      task_id: "task-1".to_string(),
    })
    .await
    .expect("send task completed");
  observer_rx.changed().await.expect("watch idle update");

  let (ping_tx, ping_rx) = oneshot::channel();
  state
    .sessions
    .dispatch("sess-1", SessionCommand::Ping { reply: ping_tx })
    .await
    .expect("dispatch ping");
  let view = ping_rx.await.expect("recv ping");
  assert_eq!(view.run_state, SessionRunState::Idle);
  assert_eq!(view.active_tasks, 0);

  let report = state.sessions.drain_all(Duration::from_secs(2)).await;
  assert_eq!(report.graceful_count, 1);
  assert_eq!(report.forced_count, 0);
}

// --- T6: WsHub 广播与慢客户端隔离测试 ---
#[tokio::test]
async fn t6_ws_hub_broadcast_and_slow_client_isolation() {
  let hub = WsHub::new(16);
  let mut fast_rx = hub.subscribe();
  let mut slow_rx = hub.subscribe();

  for i in 0..32 {
    hub.broadcast(WsEvent::ExtensionMetadataUpdated {
      session_id: "sess-ws".to_string(),
      kind: "tick".to_string(),
      payload: json!({ "seq": i }),
    });
    let msg = fast_rx.recv().await.expect("fast client receives frame");
    match msg.event {
      WsEvent::ExtensionMetadataUpdated { session_id, .. } => {
        assert_eq!(session_id, "sess-ws");
      }
      _ => panic!("unexpected ws event"),
    }
  }

  let slow_res = slow_rx.recv().await;
  assert!(matches!(
    slow_res,
    Err(tokio::sync::broadcast::error::RecvError::Lagged(_))
  ));
}

// --- T7: 优雅退出、子进程 cwd 校验与忽略 SIGTERM 子进程回收测试 ---
#[tokio::test]
async fn t7_graceful_drain_cwd_validation_and_stubborn_process() {
  let temp = ProjectTempDir::new();
  let state = build_test_app_state(&temp, vec!["127.0.0.1/32".to_string()], vec![]);

  // R6: 不存在的 cwd 必须明确报错，禁止静默回退
  let mut bad_cwd_spec = ProcessSpec::new("cat", vec![]);
  bad_cwd_spec.cwd = Some(temp.path.join("nonexistent-dir"));
  let err = ManagedProcess::spawn(bad_cwd_spec)
    .err()
    .expect("must fail on nonexistent cwd");
  assert!(matches!(err, AcpError::InvalidWorkingDir { .. }));

  // 1. 空闲子进程在 Draining 时通过 StdinEof 立即退出
  let mut idle_spec = ProcessSpec::new("cat", vec![]);
  idle_spec.cwd = Some(temp.path.clone());
  let mut idle_proc = ManagedProcess::spawn(idle_spec).expect("spawn idle cat");
  let idle_report = idle_proc.graceful_terminate(Duration::from_millis(500)).await;
  assert_eq!(idle_report.stage, TerminationStage::StdinEof);
  assert!(matches!(idle_proc.state(), ProcessState::Exited { .. }));

  // 2. 活跃会话在总超时前自然完成任务后优雅收尾
  let (cmd_tx, cmd_rx) = mpsc::channel(8);
  let (acp_tx, acp_rx) = mpsc::channel(8);
  let ext_rx = state.extension.subscribe_session("sess-active");
  let (state_tx, state_rx) = watch::channel(SessionRuntimeView::initial(
    "sess-active".to_string(),
    temp.path.clone(),
    ProcessState::Ready,
  ));
  let session_token = CancellationToken::new();
  let force_token = CancellationToken::new();
  let mut active_spec = ProcessSpec::new("cat", vec![]);
  active_spec.cwd = Some(temp.path.clone());
  let active_proc = ManagedProcess::spawn(active_spec).expect("spawn active cat");

  let actor = SessionActor::new(SessionActorConfig {
    session_id: "sess-active".to_string(),
    cwd: temp.path.clone(),
    title: String::new(),
    mode_id: "default".to_string(),
    model_id: String::new(),
    config_options: Vec::new(),
    available_commands: Vec::new(),
    sandbox: false,
    skip_permissions: false,
    agent_program: "agy".to_string(),
    agent_name: None,
    cmd_rx,
    acp_tx: None,
    acp_rx,
    ext_rx,
    state_tx,
    ws_hub: Arc::clone(&state.ws_hub),
    storage: None,
    acp_client: None,
    process: Some(active_proc),
    shutdown_token: session_token.clone(),
    force_token: force_token.clone(),
    process_stop_grace: Duration::from_millis(500),
  });
  let join_handle = tokio::spawn(actor.run());
  state
    .sessions
    .register_session(
      "sess-active".to_string(),
      SessionEntry {
        cmd_tx,
        state_rx,
        session_token,
        force_token,
        join_handle: Some(join_handle),
      },
    )
    .await
    .expect("register active session");

  let (tx, rx) = oneshot::channel();
  state
    .sessions
    .dispatch(
      "sess-active",
      SessionCommand::SubmitTask {
        task_id: "t-active".to_string(),
        payload: json!({}),
        reply: tx,
      },
    )
    .await
    .expect("submit active task");
  rx.await.expect("submit recv").expect("submit ok");

  tokio::spawn(async move {
    tokio::time::sleep(Duration::from_millis(100)).await;
    let _ = acp_tx
      .send(AcpEvent::TaskCompleted {
        task_id: "t-active".to_string(),
      })
      .await;
  });

  let drain_report = state.sessions.drain_all(Duration::from_secs(3)).await;
  assert_eq!(drain_report.graceful_count, 1);
  assert_eq!(drain_report.forced_count, 0);

  // 3. 忽略 SIGTERM 的子进程在兜底超时后被 SIGKILL 彻底回收
  let mut stubborn_spec = ProcessSpec::new(
    "sh",
    vec![
      "-c".to_string(),
      "trap '' TERM; while true; do sleep 1; done".to_string(),
    ],
  );
  stubborn_spec.cwd = Some(temp.path.clone());
  stubborn_spec.stop_grace = Duration::from_millis(150);
  let mut stubborn = ManagedProcess::spawn(stubborn_spec).expect("spawn stubborn process");
  let stubborn_report = stubborn
    .graceful_terminate(Duration::from_millis(150))
    .await;
  assert_eq!(stubborn_report.stage, TerminationStage::SigKill);
  assert!(matches!(stubborn.state(), ProcessState::Exited { .. }));
}

// --- T8: 子进程被外部 SIGKILL 终止时自动感知并转入 Faulted ---
#[cfg(unix)]
#[tokio::test]
async fn t8_external_process_kill_marks_session_faulted() {
  let temp = ProjectTempDir::new();
  let state = build_test_app_state(&temp, vec!["127.0.0.1/32".to_string()], vec![]);

  let mut spec = ProcessSpec::new("cat", vec![]);
  spec.cwd = Some(temp.path.clone());
  let proc = ManagedProcess::spawn(spec).expect("spawn cat");
  let pid = proc.pid().expect("child pid");

  let (cmd_tx, cmd_rx) = mpsc::channel(8);
  let (_acp_tx, acp_rx) = mpsc::channel(8);
  let ext_rx = state.extension.subscribe_session("sess-killed");
  let (state_tx, state_rx) = watch::channel(SessionRuntimeView::initial(
    "sess-killed".to_string(),
    temp.path.clone(),
    ProcessState::Ready,
  ));
  let mut observer_rx = state_rx.clone();
  let session_token = CancellationToken::new();
  let force_token = CancellationToken::new();

  let actor = SessionActor::new(SessionActorConfig {
    session_id: "sess-killed".to_string(),
    cwd: temp.path.clone(),
    title: String::new(),
    mode_id: "default".to_string(),
    model_id: String::new(),
    config_options: Vec::new(),
    available_commands: Vec::new(),
    sandbox: false,
    skip_permissions: false,
    agent_program: "agy".to_string(),
    agent_name: None,
    cmd_rx,
    acp_tx: None,
    acp_rx,
    ext_rx,
    state_tx,
    ws_hub: Arc::clone(&state.ws_hub),
    storage: None,
    acp_client: None,
    process: Some(proc),
    shutdown_token: session_token.clone(),
    force_token: force_token.clone(),
    process_stop_grace: Duration::from_millis(300),
  });
  let join_handle = tokio::spawn(actor.run());
  state
    .sessions
    .register_session(
      "sess-killed".to_string(),
      SessionEntry {
        cmd_tx,
        state_rx,
        session_token,
        force_token,
        join_handle: Some(join_handle),
      },
    )
    .await
    .expect("register session");

  observer_rx.borrow_and_update();
  let status = std::process::Command::new("kill")
    .args(["-9", &pid.to_string()])
    .status()
    .expect("run kill -9");
  assert!(status.success());

  tokio::time::timeout(Duration::from_secs(2), async {
    loop {
      observer_rx.changed().await.expect("watch changed");
      let view = observer_rx.borrow().clone();
      if view.run_state == SessionRunState::Faulted {
        assert!(matches!(view.process_state, ProcessState::Exited { .. }));
        assert_eq!(view.active_tasks, 0);
        break;
      }
    }
  })
  .await
  .expect("session should become faulted after external kill");

  let report = state.sessions.drain_all(Duration::from_secs(2)).await;
  assert_eq!(report.graceful_count, 1);
  assert_eq!(report.forced_count, 0);
}

// --- T9 (R1+R4): 真实 /ws 连接心跳、广播及 http_shutdown_token 主动关闭防回归 ---
#[tokio::test]
async fn t9_real_ws_heartbeat_broadcast_and_http_shutdown() {
  let temp = ProjectTempDir::new();
  let state = build_test_app_state(&temp, vec!["127.0.0.1/32".to_string()], vec![]);
  let router = build_router(Arc::clone(&state));

  let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind ephemeral port");
  let addr = listener.local_addr().expect("local addr");
  let http_shutdown = state.http_shutdown_token.clone();

  let server_handle = tokio::spawn(async move {
    axum::serve(
      listener,
      router.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
      http_shutdown.cancelled().await;
    })
    .await
    .expect("serve ws test");
  });

  let ws_url = format!("ws://{addr}/ws");
  let (mut ws_stream, _) = tokio_tungstenite::connect_async(&ws_url)
    .await
    .expect("connect ws");

  // 1. 验证文本心跳 ping -> pong
  ws_stream
    .send(TungsteniteMessage::Text("ping".into()))
    .await
    .expect("send ping");
  let pong = tokio::time::timeout(Duration::from_secs(2), ws_stream.next())
    .await
    .expect("pong timeout")
    .expect("ws stream item")
    .expect("ws ok");
  assert_eq!(pong, TungsteniteMessage::Text("pong".into()));

  // 2. 验证广播事件送达
  state.ws_hub.broadcast(WsEvent::ServiceStateChanged {
    service_state: ServiceState::Draining,
  });
  let ev_frame = tokio::time::timeout(Duration::from_secs(2), ws_stream.next())
    .await
    .expect("broadcast timeout")
    .expect("ws frame")
    .expect("ws ok");
  let text = ev_frame.into_text().expect("text frame");
  assert!(text.contains("service_state_changed"));
  assert!(text.contains("draining"));

  // 3. 触发 http_shutdown_token 后，服务端主动发送 Close 并快速退出 axum::serve
  state.http_shutdown_token.cancel();
  let close_frame = tokio::time::timeout(Duration::from_secs(2), ws_stream.next())
    .await
    .expect("close timeout");
  assert!(matches!(
    close_frame,
    Some(Ok(TungsteniteMessage::Close(_))) | None
  ));

  tokio::time::timeout(Duration::from_secs(2), server_handle)
    .await
    .expect("server must exit promptly after http_shutdown_token")
    .expect("server task ok");
}

// --- T10 (R2+R4): Draining 态 503 准入拦截 + 路由表保留仍可查会话与分发取消 ---
#[tokio::test]
async fn t10_draining_503_and_route_table_preserved_during_drain() {
  let temp = ProjectTempDir::new();
  let state = build_test_app_state(&temp, vec!["127.0.0.1/32".to_string()], vec![]);

  let (cmd_tx, cmd_rx) = mpsc::channel(8);
  let (acp_tx, acp_rx) = mpsc::channel(8);
  let ext_rx = state.extension.subscribe_session("sess-drain");
  let (state_tx, state_rx) = watch::channel(SessionRuntimeView::initial(
    "sess-drain".to_string(),
    temp.path.clone(),
    ProcessState::Ready,
  ));
  let session_token = CancellationToken::new();
  let force_token = CancellationToken::new();

  let actor = SessionActor::new(SessionActorConfig {
    session_id: "sess-drain".to_string(),
    cwd: temp.path.clone(),
    title: String::new(),
    mode_id: "default".to_string(),
    model_id: String::new(),
    config_options: Vec::new(),
    available_commands: Vec::new(),
    sandbox: false,
    skip_permissions: false,
    agent_program: "agy".to_string(),
    agent_name: None,
    cmd_rx,
    acp_tx: None,
    acp_rx,
    ext_rx,
    state_tx,
    ws_hub: Arc::clone(&state.ws_hub),
    storage: None,
    acp_client: None,
    process: None,
    shutdown_token: session_token.clone(),
    force_token: force_token.clone(),
    process_stop_grace: Duration::from_millis(300),
  });
  let join_handle = tokio::spawn(actor.run());
  state
    .sessions
    .register_session(
      "sess-drain".to_string(),
      SessionEntry {
        cmd_tx,
        state_rx,
        session_token,
        force_token,
        join_handle: Some(join_handle),
      },
    )
    .await
    .expect("register session");

  // 提交活跃任务使其处于 Running
  let (tx, rx) = oneshot::channel();
  state
    .sessions
    .dispatch(
      "sess-drain",
      SessionCommand::SubmitTask {
        task_id: "t-1".to_string(),
        payload: json!({}),
        reply: tx,
      },
    )
    .await
    .expect("submit task");
  rx.await.expect("recv").expect("ok");

  // 进入 Draining 态：校验 ensure_accepting_new_work 返回 503 service_draining
  state
    .transition_service_state(ServiceState::Draining)
    .expect("enter draining");
  let rejected = ensure_accepting_new_work(&state).expect_err("must reject in draining");
  assert_eq!(rejected.status(), StatusCode::SERVICE_UNAVAILABLE);

  // 启动后台 drain_all，验证 Draining 期间路由表仍保留该会话且允许 dispatch
  let sessions_for_drain = Arc::clone(&state.sessions);
  let drain_task = tokio::spawn(async move {
    sessions_for_drain.drain_all(Duration::from_secs(3)).await
  });
  tokio::time::sleep(Duration::from_millis(50)).await;

  assert_eq!(state.sessions.active_count().await, 1);
  let views = state.sessions.list_runtime_views().await;
  assert_eq!(views.len(), 1);
  assert_eq!(views[0].session_id, "sess-drain");

  let (cancel_tx, cancel_rx) = oneshot::channel();
  state
    .sessions
    .dispatch("sess-drain", SessionCommand::CancelActive { reply: cancel_tx })
    .await
    .expect("dispatch cancel must succeed during draining");
  cancel_rx.await.expect("cancel recv").expect("cancel ok");

  // 完成任务后 drain_all 自然结束并清空路由表
  acp_tx
    .send(AcpEvent::TaskCompleted {
      task_id: "t-1".to_string(),
    })
    .await
    .expect("send task completed");
  let report = drain_task.await.expect("drain join");
  assert_eq!(report.graceful_count, 1);
  assert_eq!(report.forced_count, 0);
  assert_eq!(state.sessions.active_count().await, 0);
}

// --- T11 (R2+R4): 多忽略 SIGTERM 子进程并发强制回收耗时断言（不呈线性翻倍） ---
#[cfg(unix)]
#[tokio::test]
async fn t11_concurrent_stubborn_processes_drain_without_linear_stacking() {
  let temp = ProjectTempDir::new();
  let state = build_test_app_state(&temp, vec!["127.0.0.1/32".to_string()], vec![]);

  let process_grace = Duration::from_millis(200);
  let mut _acp_senders = Vec::new();
  for idx in 0..3 {
    let sid = format!("stubborn-{idx}");
    let mut spec = ProcessSpec::new(
      "sh",
      vec![
        "-c".to_string(),
        "trap '' TERM; while true; do sleep 1; done".to_string(),
      ],
    );
    spec.cwd = Some(temp.path.clone());
    spec.stop_grace = process_grace;
    let proc = ManagedProcess::spawn(spec).expect("spawn stubborn");

    let (cmd_tx, cmd_rx) = mpsc::channel(8);
    let (acp_tx, acp_rx) = mpsc::channel(8);
    _acp_senders.push(acp_tx);
    let ext_rx = state.extension.subscribe_session(&sid);
    let (state_tx, state_rx) = watch::channel(SessionRuntimeView::initial(
      sid.clone(),
      temp.path.clone(),
      ProcessState::Ready,
    ));
    let session_token = CancellationToken::new();
    let force_token = CancellationToken::new();

    let actor = SessionActor::new(SessionActorConfig {
      session_id: sid.clone(),
      cwd: temp.path.clone(),
      title: String::new(),
      mode_id: "default".to_string(),
      model_id: String::new(),
      config_options: Vec::new(),
      available_commands: Vec::new(),
      sandbox: false,
      skip_permissions: false,
      agent_program: "agy".to_string(),
    agent_name: None,
      cmd_rx,
      acp_tx: None,
      acp_rx,
      ext_rx,
      state_tx,
      ws_hub: Arc::clone(&state.ws_hub),
      storage: None,
      acp_client: None,
      process: Some(proc),
      shutdown_token: session_token.clone(),
      force_token: force_token.clone(),
      process_stop_grace: process_grace,
    });
    let join_handle = tokio::spawn(actor.run());
    state
      .sessions
      .register_session(
        sid.clone(),
        SessionEntry {
          cmd_tx,
          state_rx,
          session_token,
          force_token,
          join_handle: Some(join_handle),
        },
      )
      .await
      .expect("register stubborn session");

    let (tx, rx) = oneshot::channel();
    state
      .sessions
      .dispatch(
        &sid,
        SessionCommand::SubmitTask {
          task_id: format!("task-{idx}"),
          payload: json!({}),
          reply: tx,
        },
      )
      .await
      .expect("submit task");
    rx.await.expect("recv").expect("ok");
  }

  let started = Instant::now();
  let report = state.sessions.drain_all(Duration::from_millis(120)).await;
  let elapsed = started.elapsed();

  assert_eq!(report.graceful_count, 0);
  assert_eq!(report.forced_count, 3);
  // 3 个忽略 SIGTERM 的子进程每阶段 grace=200ms（EOF 200ms + SIGTERM 200ms = 400ms）；
  // 并发回收总耗时约 120 + 400 = 520ms，远小于串行 3 * 400 + 120 = 1320ms。
  assert!(
    elapsed < Duration::from_millis(1050),
    "concurrent forced drain took too long: {elapsed:?}"
  );
}
