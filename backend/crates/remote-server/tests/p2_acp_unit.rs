//! P2 单元测试集（U1-U10）：基于可控 Mock ACP 子进程验证完整协议与会话编排。

use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use acp_core::{
  AcpClient, AcpError, AcpEvent, JsonRpcId, ManagedProcess, ProcessSpec, PromptBlock,
  SessionLaunchOptions,
};
use agy_ext::{AgentExtension, NoopExtension};
use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, StatusCode};
use remote_server::config::{AppConfig, CliArgs, EnvOverrides};
use remote_server::routes::build_router;
use remote_server::session::{
  CommandError, SessionCommand, SessionManager, SessionRunState,
};
use remote_server::state::{AppState, ServiceState};
use remote_server::storage::Storage;
use remote_server::ws::{WsEvent, WsHub};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use uuid::Uuid;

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
      .join(format!("p2-unit-{}", Uuid::new_v4()));
    fs::create_dir_all(&path).expect("create temp dir");
    Self { path }
  }
}

impl Drop for ProjectTempDir {
  fn drop(&mut self) {
    let _ = fs::remove_dir_all(&self.path);
  }
}

/// 生成可执行 Mock ACP Agent 脚本，记录启动参数并模拟全量 `agy acp --stdio` 协议行为。
fn write_mock_acp_script(dir: &Path) -> PathBuf {
  let script = dir.join("mock_agy_acp.py");
  let code = r#"#!/usr/bin/env python3
import json, os, sys

argv_log = os.path.join(os.getcwd(), "mock_argv.log")
with open(argv_log, "a", encoding="utf-8") as f:
    f.write(json.dumps(sys.argv[1:]) + "\n")

def send(obj):
    sys.stdout.write(json.dumps(obj, ensure_ascii=False) + "\n")
    sys.stdout.flush()

pending_prompt_id = None
pending_approvals = {}

for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    if "method" not in msg and "id" in msg:
        # 收到客户端对反向请求的回复（支持字符串与数字 ID）
        req_key = (type(msg["id"]).__name__, msg["id"])
        if req_key in pending_approvals:
            option_id = msg.get("result", {}).get("outcome", {}).get("optionId", "")
            del pending_approvals[req_key]
            if option_id == "deny":
                send({
                    "jsonrpc": "2.0",
                    "method": "session/update",
                    "params": {
                        "sessionId": "mock-session-1",
                        "update": {
                            "sessionUpdate": "tool_call_update",
                            "toolCallId": f"tc-{msg['id']}",
                            "name": "run_command",
                            "status": "failed",
                        },
                    },
                })
            if not pending_approvals and pending_prompt_id is not None:
                send({
                    "jsonrpc": "2.0",
                    "id": pending_prompt_id,
                    "result": {"stopReason": "end_turn", "usage": {"totalTokens": 42}},
                })
                pending_prompt_id = None
        continue

    method = msg.get("method")
    req_id = msg.get("id")
    params = msg.get("params") or {}

    if method == "initialize":
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "protocolVersion": 1,
                "agentInfo": {"name": "Mock ACP", "version": "1.0.0"},
                "agentCapabilities": {"loadSession": True},
            },
        })
    elif method == "session/new":
        sid = "mock-session-1"
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": sid,
                "update": {
                    "sessionUpdate": "available_commands_update",
                    "availableCommands": [{"name": "compact", "description": "Compact context"}],
                },
            },
        })
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "sessionId": sid,
                "modes": {"currentModeId": "default"},
                "models": {"currentModelId": "gemini-4-neon"},
                "configOptions": [
                    {"id": "mode", "name": "Mode", "currentValue": "default", "options": []},
                    {"id": "model", "name": "Model", "currentValue": "gemini-4-neon", "options": []},
                ],
            },
        })
    elif method == "session/load":
        sid = params.get("sessionId", "mock-session-load")
        if sid == "mock-session-heavy-load":
            for idx in range(300):
                send({
                    "jsonrpc": "2.0",
                    "method": "session/update",
                    "params": {"sessionId": sid, "update": {"sessionUpdate": "user_message_chunk", "content": {"type": "text", "text": f"heavy-q-{idx}"}}},
                })
                send({
                    "jsonrpc": "2.0",
                    "method": "session/update",
                    "params": {"sessionId": sid, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": f"heavy-a-{idx}"}}},
                })
        else:
            for idx, text in enumerate(["first question", "second question"]):
                send({
                    "jsonrpc": "2.0",
                    "method": "session/update",
                    "params": {"sessionId": sid, "update": {"sessionUpdate": "user_message_chunk", "content": {"type": "text", "text": text}}},
                })
                send({
                    "jsonrpc": "2.0",
                    "method": "session/update",
                    "params": {"sessionId": sid, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": f"reply-{idx}"}}},
                })
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {"sessionId": sid, "configOptions": []},
        })
    elif method == "session/resume":
        sid = params.get("sessionId", "mock-session-1")
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {"sessionId": sid, "configOptions": []},
        })
    elif method == "session/set_mode":
        mode_id = params.get("modeId", "")
        if mode_id not in ("default", "accept-edits", "auto", "plan"):
            send({
                "jsonrpc": "2.0",
                "id": req_id,
                "error": {"code": -32602, "message": f"Unknown mode: {mode_id}"},
            })
        else:
            send({"jsonrpc": "2.0", "id": req_id, "result": {}})
    elif method == "session/set_config_option":
        cid = params.get("configId", "")
        val = params.get("value", "")
        opts = [
            {"id": "mode", "name": "Mode", "currentValue": "default", "options": []},
            {"id": "model", "name": "Model", "currentValue": val if cid == "model" else "gemini-4-neon", "options": []},
            {"id": "thought_level", "name": "Thought", "currentValue": val if cid == "thought_level" else "medium", "options": []},
        ]
        send({"jsonrpc": "2.0", "id": req_id, "result": {"configOptions": opts}})
    elif method == "session/prompt":
        sid = params.get("sessionId", "mock-session-1")
        blocks = params.get("prompt") or []
        text = blocks[0].get("text", "") if blocks else ""

        if text == "trigger-unknown-reverse":
            send({"jsonrpc": "2.0", "id": "rev-99", "method": "unknown/reverse_method", "params": {}})
            send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "end_turn"}})
        elif text == "trigger-updates":
            send({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {"sessionId": sid, "update": {"sessionUpdate": "agent_thought_chunk", "messageId": "step-1", "content": {"type": "text", "text": "thinking..."}}},
            })
            send({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": sid,
                    "update": {
                        "sessionUpdate": "tool_call",
                        "toolCallId": "tc-plan",
                        "name": "update_steps",
                        "status": "completed",
                        "args": {"steps": [{"title": "Step A", "status": "done"}]},
                        "unknownExtraField": True,
                    },
                },
            })
            send({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {"sessionId": sid, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "hello world"}}},
            })
            send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "end_turn"}})
        elif text == "trigger-multi-approval":
            pending_prompt_id = req_id
            for aid in ["1", "2"]:
                pending_approvals[("str", aid)] = True
                send({
                    "jsonrpc": "2.0",
                    "id": aid,
                    "method": "session/request_permission",
                    "params": {
                        "sessionId": sid,
                        "toolCall": {"toolCallId": f"tc-{aid}", "name": "run_command", "args": {"cmd": f"echo {aid}"}},
                        "options": [{"optionId": "allow", "name": "Allow"}, {"optionId": "deny", "name": "Deny"}],
                    },
                })
        elif text == "trigger-numeric-approval-deny":
            pending_prompt_id = req_id
            pending_approvals[("int", 99)] = True
            send({
                "jsonrpc": "2.0",
                "id": 99,
                "method": "session/request_permission",
                "params": {
                    "sessionId": sid,
                    "toolCall": {"toolCallId": "tc-99", "name": "run_command", "args": {"cmd": "echo deny"}},
                    "options": [{"optionId": "allow", "name": "Allow"}, {"optionId": "deny", "name": "Deny"}],
                },
            })
        elif text == "trigger-cancel-hang":
            pending_prompt_id = req_id
        elif text == "trigger-hang-for-kill":
            pending_prompt_id = req_id
            send({
                "jsonrpc": "2.0",
                "id": "kill-perm-1",
                "method": "session/request_permission",
                "params": {
                    "sessionId": sid,
                    "toolCall": {"toolCallId": "tc-kill", "name": "run_command", "args": {}},
                    "options": [{"optionId": "allow", "name": "Allow"}],
                },
            })
        else:
            has_img = any(b.get("type") == "image" for b in blocks)
            reply_text = "image-received" if has_img else f"echo:{text}"
            send({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {"sessionId": sid, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": reply_text}}},
            })
            send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "end_turn"}})
    elif method == "session/cancel":
        if pending_prompt_id is not None:
            send({"jsonrpc": "2.0", "id": pending_prompt_id, "result": {"stopReason": "cancelled"}})
            pending_prompt_id = None
    elif method == "session/close":
        send({"jsonrpc": "2.0", "id": req_id, "result": {}})
"#;
  fs::write(&script, code).expect("write mock script");
  let mut perms = fs::metadata(&script).expect("meta").permissions();
  perms.set_mode(0o755);
  fs::set_permissions(&script, perms).expect("chmod +x");
  script
}

fn build_state(temp: &ProjectTempDir) -> Arc<AppState> {
  let config_path = temp.path.join("config.json");
  fs::write(&config_path, r#"{"allowed_ips":["127.0.0.1/32"]}"#).expect("write config");
  let cli = CliArgs {
    data_dir: Some(temp.path.clone()),
    config: Some(config_path),
    static_dir: Some(temp.path.join("no-static")),
    ..CliArgs::default()
  };
  let config = Arc::new(AppConfig::load_with_env(&cli, &EnvOverrides::default()).expect("load cfg"));
  let storage = Arc::new(Storage::open(config.db_path()).expect("open db"));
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

fn mock_launch_opts(cwd: PathBuf, mock_bin: &Path) -> SessionLaunchOptions {
  SessionLaunchOptions {
    cwd,
    sandbox: false,
    dangerously_skip_permissions: false,
    program: Some(mock_bin.to_string_lossy().to_string()),
    agent: None,
  }
}

async fn send_http_json(
  app: &axum::Router,
  method: Method,
  uri: &str,
  body: Option<Value>,
) -> (StatusCode, Value) {
  let payload = body.map(|v| Body::from(v.to_string())).unwrap_or_else(Body::empty);
  let mut req = Request::builder()
    .method(method)
    .uri(uri)
    .header("content-type", "application/json")
    .body(payload)
    .expect("build req");
  req.extensions_mut()
    .insert(ConnectInfo(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 41000)));
  let resp = app.clone().oneshot(req).await.expect("oneshot");
  let status = resp.status();
  let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.expect("body");
  let parsed = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
  (status, parsed)
}

// --- U1 & U2: JSON-RPC 关联、未知反向请求回 -32601、update_steps 计划提取与未知字段容错 ---
#[tokio::test]
async fn u1_u2_protocol_transport_and_update_steps_parsing() {
  let temp = ProjectTempDir::new();
  let mock_bin = write_mock_acp_script(&temp.path);
  let state = build_state(&temp);

  let view = state
    .sessions
    .open_or_resume_session(
      mock_launch_opts(temp.path.clone(), &mock_bin),
      None,
      "agy",
      Duration::from_secs(1),
    )
    .await
    .expect("open session");
  assert_eq!(view.session_id, "mock-session-1");

  let (tx, rx) = oneshot::channel();
  state
    .sessions
    .dispatch(
      &view.session_id,
      SessionCommand::SendPrompt {
        user_text: "trigger-unknown-reverse".to_string(),
        blocks: vec![PromptBlock::Text {
          text: "trigger-unknown-reverse".to_string(),
        }],
        user_images_json: "[]".to_string(),
        reply: tx,
      },
    )
    .await
    .expect("dispatch");
  rx.await.expect("recv").expect("prompt started");
  tokio::time::sleep(Duration::from_millis(120)).await;

  let (tx2, rx2) = oneshot::channel();
  state
    .sessions
    .dispatch(
      &view.session_id,
      SessionCommand::SendPrompt {
        user_text: "trigger-updates".to_string(),
        blocks: vec![PromptBlock::Text {
          text: "trigger-updates".to_string(),
        }],
        user_images_json: "[]".to_string(),
        reply: tx2,
      },
    )
    .await
    .expect("dispatch");
  rx2.await.expect("recv").expect("prompt started");

  tokio::time::sleep(Duration::from_millis(150)).await;
  let turns = state.storage.list_turns(&view.session_id, 10, None).expect("list turns");
  let last = turns.last().expect("last turn");
  assert_eq!(last.status, "done");
  assert_eq!(last.thinking_text, "thinking...");
  assert_eq!(last.response_text, "hello world");
  assert_eq!(last.plan_steps.len(), 1);
  assert_eq!(last.plan_steps[0].title, "Step A");

  let _ = state.sessions.drain_all(Duration::from_secs(2)).await;
}

// --- U3: 同会话并发多条审批按 request_id 精确匹配与重复提交返回 409 ---
#[tokio::test]
async fn u3_concurrent_approvals_and_idempotent_conflict() {
  let temp = ProjectTempDir::new();
  let mock_bin = write_mock_acp_script(&temp.path);
  let state = build_state(&temp);

  let view = state
    .sessions
    .open_or_resume_session(
      mock_launch_opts(temp.path.clone(), &mock_bin),
      None,
      "agy",
      Duration::from_secs(1),
    )
    .await
    .expect("open session");

  let (tx, rx) = oneshot::channel();
  state
    .sessions
    .dispatch(
      &view.session_id,
      SessionCommand::SendPrompt {
        user_text: "trigger-multi-approval".to_string(),
        blocks: vec![PromptBlock::Text {
          text: "trigger-multi-approval".to_string(),
        }],
        user_images_json: "[]".to_string(),
        reply: tx,
      },
    )
    .await
    .expect("dispatch");
  rx.await.expect("recv").expect("ok");

  tokio::time::sleep(Duration::from_millis(150)).await;
  let pending = state.storage.list_pending_approvals().expect("list approvals");
  assert_eq!(pending.len(), 2);

  let (r1_tx, r1_rx) = oneshot::channel();
  state
    .sessions
    .dispatch(
      &view.session_id,
      SessionCommand::RespondApproval {
        request_id: JsonRpcId::String("1".to_string()),
        option_id: "allow".to_string(),
        reply: r1_tx,
      },
    )
    .await
    .expect("dispatch r1");
  r1_rx.await.expect("r1 recv").expect("r1 ok");

  let (dup_tx, dup_rx) = oneshot::channel();
  state
    .sessions
    .dispatch(
      &view.session_id,
      SessionCommand::RespondApproval {
        request_id: JsonRpcId::String("1".to_string()),
        option_id: "allow".to_string(),
        reply: dup_tx,
      },
    )
    .await
    .expect("dispatch dup");
  assert!(matches!(dup_rx.await.expect("dup recv"), Err(CommandError::Conflict(_))));

  let (r2_tx, r2_rx) = oneshot::channel();
  state
    .sessions
    .dispatch(
      &view.session_id,
      SessionCommand::RespondApproval {
        request_id: JsonRpcId::String("2".to_string()),
        option_id: "allow".to_string(),
        reply: r2_tx,
      },
    )
    .await
    .expect("dispatch r2");
  r2_rx.await.expect("r2 recv").expect("r2 ok");

  tokio::time::sleep(Duration::from_millis(120)).await;
  assert!(state.storage.list_pending_approvals().expect("approvals").is_empty());

  let _ = state.sessions.drain_all(Duration::from_secs(2)).await;
}

// --- U4: session/load 重建多轮 turns 与 session/resume 不重复写库 ---
#[tokio::test]
async fn u4_session_load_replay_and_resume_idempotency() {
  let temp = ProjectTempDir::new();
  let mock_bin = write_mock_acp_script(&temp.path);
  let state = build_state(&temp);

  let opts = mock_launch_opts(temp.path.clone(), &mock_bin);
  let view = state
    .sessions
    .open_or_resume_session(opts.clone(), Some("hist-1".to_string()), "agy", Duration::from_secs(1))
    .await
    .expect("load session");
  assert_eq!(view.session_id, "hist-1");
  assert_eq!(state.storage.count_turns("hist-1").expect("count"), 2);

  let _ = state.sessions.drain_all(Duration::from_secs(2)).await;
  let view2 = state
    .sessions
    .open_or_resume_session(opts, Some("hist-1".to_string()), "agy", Duration::from_secs(1))
    .await
    .expect("resume session");
  assert_eq!(view2.session_id, "hist-1");
  assert_eq!(state.storage.count_turns("hist-1").expect("count"), 2);

  let _ = state.sessions.drain_all(Duration::from_secs(2)).await;
}

// --- U5: TUI 本地命令 (/help /usage /undo) 拦截返回 400 ---
#[tokio::test]
async fn u5_unsupported_tui_slash_commands_rejected_with_400() {
  let temp = ProjectTempDir::new();
  let state = build_state(&temp);
  let app = build_router(state);

  for cmd in ["/help", "/usage", "/undo"] {
    let (status, _) = send_http_json(
      &app,
      Method::POST,
      "/api/v1/sessions/any-session/prompt",
      Some(json!({ "text": cmd })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "cmd {cmd} must return 400");
  }
}

// --- U6 & U6-补: Transport 与 SessionActor 层子进程被 SIGKILL 强制终止及恢复 ---
#[cfg(unix)]
#[tokio::test]
async fn u6_external_kill_wakes_pending_requests_and_recovers_session() {
  let temp = ProjectTempDir::new();
  let mock_bin = write_mock_acp_script(&temp.path);

  // Part A: Transport 层校验
  let mut spec = ProcessSpec::new(mock_bin.to_string_lossy().to_string(), vec![]);
  spec.cwd = Some(temp.path.clone());
  let mut proc = ManagedProcess::spawn(spec).expect("spawn mock");
  let pid = proc.pid().expect("pid");

  let (tx, mut rx) = mpsc::channel::<AcpEvent>(64);
  let client = AcpClient::attach(&mut proc, tx).expect("attach");
  client.initialize().await.expect("init");
  let sess = client.session_new(&temp.path).await.expect("new");

  let prompt_rx = client
    .start_prompt(
      &sess.session_id,
      vec![PromptBlock::Text {
        text: "trigger-hang-for-kill".to_string(),
      }],
    )
    .await
    .expect("start prompt");

  let mut got_approval = false;
  for _ in 0..10 {
    if let Ok(Some(ev)) = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await
      && matches!(ev, AcpEvent::ApprovalRequested { .. })
    {
      got_approval = true;
      break;
    }
  }
  assert!(got_approval);

  assert!(
    std::process::Command::new("kill")
      .args(["-9", &pid.to_string()])
      .status()
      .expect("kill")
      .success()
  );
  let res = tokio::time::timeout(Duration::from_secs(2), prompt_rx)
    .await
    .expect("must wake promptly")
    .expect("oneshot ok");
  assert!(matches!(res, Err(AcpError::TransportClosed)));
  let _ = proc.graceful_terminate(Duration::from_millis(200)).await;

  // Part B (U6-补): SessionManager + SessionActor 层在 WaitingApproval 期间被 kill -9
  let state = build_state(&temp);
  let opts = mock_launch_opts(temp.path.clone(), &mock_bin);
  let view = state
    .sessions
    .open_or_resume_session(opts.clone(), None, "agy", Duration::from_secs(1))
    .await
    .expect("open");
  let actor_pid = view.process_pid.expect("actor pid");

  let (ptx, prx) = oneshot::channel();
  state
    .sessions
    .dispatch(
      &view.session_id,
      SessionCommand::SendPrompt {
        user_text: "trigger-hang-for-kill".to_string(),
        blocks: vec![PromptBlock::Text {
          text: "trigger-hang-for-kill".to_string(),
        }],
        user_images_json: "[]".to_string(),
        reply: ptx,
      },
    )
    .await
    .expect("dispatch");
  prx.await.expect("recv").expect("ok");

  tokio::time::sleep(Duration::from_millis(150)).await;
  assert_eq!(state.storage.list_pending_approvals().expect("approvals").len(), 1);

  assert!(
    std::process::Command::new("kill")
      .args(["-9", &actor_pid.to_string()])
      .status()
      .expect("kill actor proc")
      .success()
  );

  tokio::time::timeout(Duration::from_secs(2), async {
    loop {
      let views = state.sessions.list_runtime_views().await;
      if let Some(v) = views.iter().find(|s| s.session_id == view.session_id)
        && v.run_state == SessionRunState::Faulted
      {
        return;
      }
      tokio::time::sleep(Duration::from_millis(50)).await;
    }
  })
  .await
  .expect("actor should become Faulted");

  let turns = state.storage.list_turns(&view.session_id, 10, None).expect("turns");
  assert_eq!(turns.last().expect("turn").status, "error");
  assert!(state.storage.list_pending_approvals().expect("approvals").is_empty());

  // P2-R6: 不手动 remove_session，直接 open_or_resume_session 自动清理 Faulted 并恢复正常
  let recovered = state
    .sessions
    .open_or_resume_session(opts, Some(view.session_id.clone()), "agy", Duration::from_secs(1))
    .await
    .expect("recover session automatically");
  assert_eq!(recovered.run_state, SessionRunState::Idle);
  let _ = state.sessions.drain_all(Duration::from_secs(2)).await;
}

// --- U7: 平滑重启（RestartProcess / POST /restart）与非 Idle 409 冲突 ---
#[tokio::test]
async fn u7_restart_process_and_busy_conflict() {
  let temp = ProjectTempDir::new();
  let mock_bin = write_mock_acp_script(&temp.path);
  let state = build_state(&temp);
  let app = build_router(Arc::clone(&state));

  let view = state
    .sessions
    .open_or_resume_session(
      mock_launch_opts(temp.path.clone(), &mock_bin),
      None,
      "agy",
      Duration::from_secs(1),
    )
    .await
    .expect("open");
  let old_pid = view.process_pid.expect("old pid");

  // Idle 态调用 POST /restart 切换 sandbox=true, dangerously_skip_permissions=true
  let (status, body) = send_http_json(
    &app,
    Method::POST,
    &format!("/api/v1/sessions/{}/restart", view.session_id),
    Some(json!({ "sandbox": true, "dangerously_skip_permissions": true })),
  )
  .await;
  assert_eq!(status, StatusCode::OK);
  assert_eq!(body["session"]["sandbox"], true);
  assert_eq!(body["session"]["skip_permissions"], true);
  assert_ne!(body["session"]["process_pid"], json!(old_pid));

  // 校验新进程启动参数包含 --sandbox --dangerously-skip-permissions
  let argv_log = fs::read_to_string(temp.path.join("mock_argv.log")).expect("read argv log");
  let last_argv = argv_log.lines().last().expect("last argv line");
  assert!(last_argv.contains("--sandbox"));
  assert!(last_argv.contains("--dangerously-skip-permissions"));

  // Running 态调用 POST /restart 必须返回 409 Conflict
  let (status_p, _) = send_http_json(
    &app,
    Method::POST,
    &format!("/api/v1/sessions/{}/prompt", view.session_id),
    Some(json!({ "text": "trigger-cancel-hang" })),
  )
  .await;
  assert_eq!(status_p, StatusCode::OK);

  let (status_conflict, _) = send_http_json(
    &app,
    Method::POST,
    &format!("/api/v1/sessions/{}/restart", view.session_id),
    Some(json!({ "sandbox": false, "dangerously_skip_permissions": false })),
  )
  .await;
  assert_eq!(status_conflict, StatusCode::CONFLICT);

  let _ = state.sessions.drain_all(Duration::from_secs(2)).await;
}

// --- U8: 运行中取消（POST /cancel）与恢复 ---
#[tokio::test]
async fn u8_cancel_running_turn_and_recover() {
  let temp = ProjectTempDir::new();
  let mock_bin = write_mock_acp_script(&temp.path);
  let state = build_state(&temp);
  let app = build_router(Arc::clone(&state));

  let view = state
    .sessions
    .open_or_resume_session(
      mock_launch_opts(temp.path.clone(), &mock_bin),
      None,
      "agy",
      Duration::from_secs(1),
    )
    .await
    .expect("open");

  let (s1, _) = send_http_json(
    &app,
    Method::POST,
    &format!("/api/v1/sessions/{}/prompt", view.session_id),
    Some(json!({ "text": "trigger-cancel-hang" })),
  )
  .await;
  assert_eq!(s1, StatusCode::OK);

  let (sc, _) = send_http_json(
    &app,
    Method::POST,
    &format!("/api/v1/sessions/{}/cancel", view.session_id),
    None,
  )
  .await;
  assert_eq!(sc, StatusCode::OK);

  tokio::time::sleep(Duration::from_millis(120)).await;
  let turns = state.storage.list_turns(&view.session_id, 10, None).expect("turns");
  assert_eq!(turns.last().expect("turn").status, "cancelled");

  // 取消后可继续发起新一轮对话
  let (s2, _) = send_http_json(
    &app,
    Method::POST,
    &format!("/api/v1/sessions/{}/prompt", view.session_id),
    Some(json!({ "text": "after-cancel" })),
  )
  .await;
  assert_eq!(s2, StatusCode::OK);
  tokio::time::sleep(Duration::from_millis(120)).await;
  let turns2 = state.storage.list_turns(&view.session_id, 10, None).expect("turns2");
  assert_eq!(turns2.len(), 2);
  assert_eq!(turns2[1].status, "done");

  let _ = state.sessions.drain_all(Duration::from_secs(2)).await;
}

// --- U9: 模式/配置切换、审批拒绝（deny）与数字型 JsonRpcId ---
#[tokio::test]
async fn u9_mode_config_numeric_approval_deny() {
  let temp = ProjectTempDir::new();
  let mock_bin = write_mock_acp_script(&temp.path);
  let state = build_state(&temp);
  let app = build_router(Arc::clone(&state));
  let mut ws_rx = state.ws_hub.subscribe();

  let view = state
    .sessions
    .open_or_resume_session(
      mock_launch_opts(temp.path.clone(), &mock_bin),
      None,
      "agy",
      Duration::from_secs(1),
    )
    .await
    .expect("open");

  // 合法 mode -> 200；非法 mode -> 400
  let (sm_ok, _) = send_http_json(
    &app,
    Method::POST,
    &format!("/api/v1/sessions/{}/mode", view.session_id),
    Some(json!({ "mode_id": "plan" })),
  )
  .await;
  assert_eq!(sm_ok, StatusCode::OK);

  let (sm_bad, _) = send_http_json(
    &app,
    Method::POST,
    &format!("/api/v1/sessions/{}/mode", view.session_id),
    Some(json!({ "mode_id": "invalid-mode" })),
  )
  .await;
  assert_eq!(sm_bad, StatusCode::BAD_REQUEST);

  // POST /config 返回最新 config_options 并广播 SessionConfigUpdated
  let (sc_ok, cfg_body) = send_http_json(
    &app,
    Method::POST,
    &format!("/api/v1/sessions/{}/config", view.session_id),
    Some(json!({ "config_id": "thought_level", "value": "low" })),
  )
  .await;
  assert_eq!(sc_ok, StatusCode::OK);
  assert!(cfg_body["config_options"].as_array().is_some_and(|a| !a.is_empty()));

  let mut saw_cfg_ws = false;
  while let Ok(env) = ws_rx.try_recv() {
    if matches!(env.event, WsEvent::SessionConfigUpdated { .. }) {
      saw_cfg_ws = true;
    }
  }
  assert!(saw_cfg_ws, "must broadcast SessionConfigUpdated");

  // 数字型 JsonRpcId(99) + deny 审批拒绝
  let (sp, _) = send_http_json(
    &app,
    Method::POST,
    &format!("/api/v1/sessions/{}/prompt", view.session_id),
    Some(json!({ "text": "trigger-numeric-approval-deny" })),
  )
  .await;
  assert_eq!(sp, StatusCode::OK);
  tokio::time::sleep(Duration::from_millis(120)).await;

  let (sa_list, appr_body) = send_http_json(&app, Method::GET, "/api/v1/approvals", None).await;
  assert_eq!(sa_list, StatusCode::OK);
  assert_eq!(appr_body["approvals"][0]["request_id"], json!(99));

  let (sa_resp, _) = send_http_json(
    &app,
    Method::POST,
    &format!("/api/v1/approvals/{}/respond", view.session_id),
    Some(json!({ "request_id": 99, "option_id": "deny" })),
  )
  .await;
  assert_eq!(sa_resp, StatusCode::OK);
  tokio::time::sleep(Duration::from_millis(120)).await;

  let turns = state.storage.list_turns(&view.session_id, 10, None).expect("turns");
  let last = turns.last().expect("turn");
  assert_eq!(last.status, "done");
  assert!(last.tool_calls.iter().any(|t| t.status == "failed"));

  let _ = state.sessions.drain_all(Duration::from_secs(2)).await;
}

// --- U10: 多模态图片、分页查询、关闭会话与 WS 广播 ---
#[tokio::test]
async fn u10_images_pagination_close_and_ws_events() {
  let temp = ProjectTempDir::new();
  let mock_bin = write_mock_acp_script(&temp.path);
  let state = build_state(&temp);
  let app = build_router(Arc::clone(&state));
  let mut ws_rx = state.ws_hub.subscribe();

  let view = state
    .sessions
    .open_or_resume_session(
      mock_launch_opts(temp.path.clone(), &mock_bin),
      None,
      "agy",
      Duration::from_secs(1),
    )
    .await
    .expect("open");

  // 第 1 轮带图片
  let (s1, _) = send_http_json(
    &app,
    Method::POST,
    &format!("/api/v1/sessions/{}/prompt", view.session_id),
    Some(json!({
      "text": "describe image",
      "images": [{ "data": "iVBORw0KGgo=", "mime_type": "image/png" }]
    })),
  )
  .await;
  assert_eq!(s1, StatusCode::OK);
  tokio::time::sleep(Duration::from_millis(120)).await;

  // 第 2 轮普通文本
  let (s2, _) = send_http_json(
    &app,
    Method::POST,
    &format!("/api/v1/sessions/{}/prompt", view.session_id),
    Some(json!({ "text": "second turn" })),
  )
  .await;
  assert_eq!(s2, StatusCode::OK);
  tokio::time::sleep(Duration::from_millis(120)).await;

  // 分页查询 GET /turns?limit=1 与 before_turn_index
  let (st1, page1) = send_http_json(
    &app,
    Method::GET,
    &format!("/api/v1/sessions/{}/turns?limit=1", view.session_id),
    None,
  )
  .await;
  assert_eq!(st1, StatusCode::OK);
  assert_eq!(page1["turns"].as_array().expect("arr").len(), 1);
  let idx1 = page1["turns"][0]["turn_index"].as_i64().expect("turn_index");
  assert_eq!(idx1, 1);

  let (st2, page2) = send_http_json(
    &app,
    Method::GET,
    &format!("/api/v1/sessions/{}/turns?limit=1&before_turn_index={idx1}", view.session_id),
    None,
  )
  .await;
  assert_eq!(st2, StatusCode::OK);
  assert_eq!(page2["turns"][0]["turn_index"], json!(0));
  assert_eq!(page2["turns"][0]["response_text"], json!("image-received"));
  assert!(page2["turns"][0]["user_images_json"].as_str().unwrap_or("").contains("image/png"));

  // 验证 WS 收到 TurnCreated / TurnUpdated / TurnFinished
  let (mut saw_created, mut saw_updated, mut saw_finished) = (false, false, false);
  while let Ok(env) = ws_rx.try_recv() {
    match env.event {
      // --- 轮次创建 ---
      WsEvent::TurnCreated(_) => saw_created = true,
      // --- 轮次更新 ---
      WsEvent::TurnUpdated(_) => saw_updated = true,
      // --- 轮次完成 ---
      WsEvent::TurnFinished(_) => saw_finished = true,
      // --- 其余事件 ---
      _ => {}
    }
  }
  assert!(saw_created && saw_updated && saw_finished);

  // POST /close 关闭会话并从路由表移除
  let (s_close, _) = send_http_json(
    &app,
    Method::POST,
    &format!("/api/v1/sessions/{}/close", view.session_id),
    None,
  )
  .await;
  assert_eq!(s_close, StatusCode::OK);
  assert_eq!(state.sessions.active_count().await, 0);
}

/// 回归测试：历史会话回放帧数量（600 条）远超有界通道容量（256）时，`session/load` 并发消费不死锁且 300 轮完整入库。
#[tokio::test]
async fn u11_session_load_heavy_replay_exceeding_channel_capacity() {
  let temp = ProjectTempDir::new();
  let script = write_mock_acp_script(&temp.path);
  let state = build_state(&temp);
  let app = build_router(Arc::clone(&state));

  let (status, body) = tokio::time::timeout(
    Duration::from_secs(10),
    send_http_json(
      &app,
      Method::POST,
      "/api/v1/sessions/open",
      Some(json!({
        "cwd": temp.path.display().to_string(),
        "session_id": "mock-session-heavy-load",
        "program": script.display().to_string(),
      })),
    ),
  )
  .await
  .expect("heavy session/load must not deadlock");

  assert_eq!(status, StatusCode::OK, "open heavy session failed: {body}");
  assert_eq!(body["session"]["session_id"], json!("mock-session-heavy-load"));
  assert_eq!(state.storage.count_turns("mock-session-heavy-load").expect("count turns"), 300);
  let latest = state.storage.list_turns("mock-session-heavy-load", 2, None).expect("list latest");
  assert_eq!(latest.len(), 2);
  assert_eq!(latest[1].user_text, "heavy-q-299");
  assert_eq!(latest[1].response_text, "heavy-a-299");

  let (s_close, _) = send_http_json(
    &app,
    Method::POST,
    "/api/v1/sessions/mock-session-heavy-load/close",
    None,
  )
  .await;
  assert_eq!(s_close, StatusCode::OK);
}
