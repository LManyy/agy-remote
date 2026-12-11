//! Per-Session 独立主循环：汇聚前端命令、ACP 事件、扩展层消息、子进程状态与优雅停机信号。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use acp_core::{
  AcpClient, AcpEvent, AvailableCommand, ConfigOption, JsonRpcFrame, JsonRpcId, ManagedProcess,
  ProcessState,
};
use agy_ext::ExtensionEvent;
use chrono::Utc;
use serde_json::json;
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

use crate::session::command::SessionCommand;
use crate::session::state::{SessionRunState, SessionRuntimeView, TurnAccumulator};
use crate::storage::{PendingApprovalRecord, Storage, StoredSession};
use crate::ws::{WsEvent, WsHub};

/// 发送 `session/cancel` 通知的短超时保护，避免阻塞在无响应的子进程 stdin 上。
pub(super) const CANCEL_WRITE_TIMEOUT: Duration = Duration::from_millis(500);

/// `SessionActor` 构造配置。
pub struct SessionActorConfig {
  /// 会话唯一标识。
  pub session_id: String,
  /// 会话所属项目的根目录。
  pub cwd: PathBuf,
  /// 初始会话标题。
  pub title: String,
  /// 初始权限模式 ID。
  pub mode_id: String,
  /// 初始模型 ID。
  pub model_id: String,
  /// 初始动态配置项列表。
  pub config_options: Vec<ConfigOption>,
  /// 初始可用斜杠命令列表。
  pub available_commands: Vec<AvailableCommand>,
  /// 是否启用沙箱模式（`--sandbox`）。
  pub sandbox: bool,
  /// 是否跳过工具权限审批（`--dangerously-skip-permissions`）。
  pub skip_permissions: bool,
  /// ACP Agent 可执行程序名（默认 `"agy"`）。
  pub agent_program: String,
  /// 可选 CLI `--agent <name>` 参数值。
  pub agent_name: Option<String>,
  /// 前端命令接收端。
  pub cmd_rx: mpsc::Receiver<SessionCommand>,
  /// ACP 协议事件发送端（供 `start_prompt` 与平滑重启复用）。
  pub acp_tx: Option<mpsc::Sender<AcpEvent>>,
  /// ACP 协议事件接收端。
  pub acp_rx: mpsc::Receiver<AcpEvent>,
  /// 扩展层只读元数据事件接收端。
  pub ext_rx: mpsc::Receiver<ExtensionEvent>,
  /// 只读快照写入端。
  pub state_tx: watch::Sender<SessionRuntimeView>,
  /// WebSocket 广播中心。
  pub ws_hub: Arc<WsHub>,
  /// 可选持久化存储层。
  pub storage: Option<Arc<Storage>>,
  /// 可选高层 ACP 客户端。
  pub acp_client: Option<AcpClient>,
  /// 可选关联受管子进程。
  pub process: Option<ManagedProcess>,
  /// 优雅退出信号令牌（触发 `Draining`）。
  pub shutdown_token: CancellationToken,
  /// 总超时强制回收令牌（触发后立即取消并阶梯终止）。
  pub force_token: CancellationToken,
  /// 子进程每阶段优雅退出宽限时长。
  pub process_stop_grace: Duration,
}

/// 单个活跃会话的独立 Actor 主循环（各事件处理逻辑按职责拆分至同模块 `handle_*.rs`）。
pub struct SessionActor {
  pub(super) session_id: String,
  pub(super) cwd: PathBuf,
  pub(super) title: String,
  pub(super) mode_id: String,
  pub(super) model_id: String,
  pub(super) config_options: Vec<ConfigOption>,
  pub(super) available_commands: Vec<AvailableCommand>,
  pub(super) usage_used: u64,
  pub(super) usage_size: u64,
  pub(super) sandbox: bool,
  pub(super) skip_permissions: bool,
  pub(super) agent_program: String,
  pub(super) agent_name: Option<String>,
  pub(super) run_state: SessionRunState,
  pub(super) process_state: ProcessState,
  pub(super) active_tasks: usize,
  pub(super) draining: bool,
  pub(super) active_prompt_seq: u64,
  pub(super) active_prompt_started_at: Option<Instant>,
  pub(super) prompt_usage_before: u64,
  pub(super) first_stream_chunk_logged: bool,
  pub(super) current_turn: Option<TurnAccumulator>,
  pub(super) pending_approvals: HashMap<JsonRpcId, PendingApprovalRecord>,
  cmd_rx: mpsc::Receiver<SessionCommand>,
  pub(super) acp_tx: Option<mpsc::Sender<AcpEvent>>,
  pub(super) acp_rx: mpsc::Receiver<AcpEvent>,
  ext_rx: mpsc::Receiver<ExtensionEvent>,
  pub(super) process_state_rx: Option<watch::Receiver<ProcessState>>,
  state_tx: watch::Sender<SessionRuntimeView>,
  pub(super) ws_hub: Arc<WsHub>,
  pub(super) storage: Option<Arc<Storage>>,
  pub(super) acp_client: Option<AcpClient>,
  pub(super) process: Option<ManagedProcess>,
  pub(super) shutdown_token: CancellationToken,
  pub(super) force_token: CancellationToken,
  pub(super) process_stop_grace: Duration,
}

impl SessionActor {
  /// 从配置创建 `SessionActor`；若已有就绪子进程则直接初始化为 `Idle`。
  pub fn new(cfg: SessionActorConfig) -> Self {
    let process_state_rx = cfg.process.as_ref().map(ManagedProcess::subscribe_state);
    let initial_proc_state = cfg
      .process
      .as_ref()
      .map(ManagedProcess::state)
      .unwrap_or(ProcessState::Ready);

    let mut actor = Self {
      session_id: cfg.session_id,
      cwd: cfg.cwd,
      title: cfg.title,
      mode_id: if cfg.mode_id.is_empty() {
        "default".to_string()
      } else {
        cfg.mode_id
      },
      model_id: cfg.model_id,
      config_options: cfg.config_options,
      available_commands: cfg.available_commands,
      usage_used: 0,
      usage_size: 0,
      sandbox: cfg.sandbox,
      skip_permissions: cfg.skip_permissions,
      agent_program: if cfg.agent_program.is_empty() {
        "agy".to_string()
      } else {
        cfg.agent_program
      },
      agent_name: cfg.agent_name,
      run_state: SessionRunState::Initializing,
      process_state: initial_proc_state.clone(),
      active_tasks: 0,
      draining: false,
      active_prompt_seq: 0,
      active_prompt_started_at: None,
      prompt_usage_before: 0,
      first_stream_chunk_logged: false,
      current_turn: None,
      pending_approvals: HashMap::new(),
      cmd_rx: cfg.cmd_rx,
      acp_tx: cfg.acp_tx,
      acp_rx: cfg.acp_rx,
      ext_rx: cfg.ext_rx,
      process_state_rx,
      state_tx: cfg.state_tx,
      ws_hub: cfg.ws_hub,
      storage: cfg.storage,
      acp_client: cfg.acp_client,
      process: cfg.process,
      shutdown_token: cfg.shutdown_token,
      force_token: cfg.force_token,
      process_stop_grace: cfg.process_stop_grace,
    };

    if matches!(initial_proc_state, ProcessState::Ready) {
      actor.transition_to(SessionRunState::Idle);
    } else {
      actor.publish_snapshot();
    }
    actor
  }

  /// 启动会话主循环，持续消费前端命令、ACP 事件、扩展层事件、子进程状态与优雅停机信号。
  pub async fn run(mut self) {
    info!(session_id = %self.session_id, cwd = %self.cwd.display(), "session actor started");

    loop {
      tokio::select! {
        biased;

        // --- 优雅退出信号入口 ---
        _ = self.force_token.cancelled() => {
          warn!(session_id = %self.session_id, "force shutdown triggered, terminating session");
          self.force_terminate_and_close().await;
          break;
        }
        _ = self.shutdown_token.cancelled(), if !self.draining => {
          self.begin_draining().await;
          if self.run_state == SessionRunState::Closing {
            break;
          }
        }

        // --- 子进程状态监控入口 ---
        changed = wait_process_state_change(&mut self.process_state_rx), if self.process_state_rx.is_some() => {
          match changed {
            // --- 子进程状态发生真实变化 ---
            Ok(next_state) => {
              let should_exit = self.handle_process_state_changed(next_state);
              if should_exit {
                break;
              }
            }
            // --- 监控发送端已关闭 ---
            Err(()) => {
              self.process_state_rx = None;
            }
          }
        }

        // --- 前端请求入口 ---
        cmd = self.cmd_rx.recv() => {
          match cmd {
            // --- 分发有效命令 ---
            Some(command) => {
              let should_exit = self.handle_command(command).await;
              if should_exit {
                break;
              }
            }
            // --- 命令通道已关闭 ---
            None => {
              debug!(session_id = %self.session_id, "command channel closed");
              self.graceful_close_process().await;
              break;
            }
          }
        }

        // --- ACP 协议事件入口 ---
        acp_ev = self.acp_rx.recv() => {
          if let Some(event) = acp_ev {
            self.handle_acp_event(event).await;
            if self.draining && self.active_tasks == 0 {
              info!(
                session_id = %self.session_id,
                "active tasks completed during draining, finalizing session"
              );
              self.graceful_close_process().await;
              break;
            }
          }
        }

        // --- 扩展层消息入口 ---
        ext_ev = self.ext_rx.recv() => {
          if let Some(event) = ext_ev {
            self.handle_extension_event(event);
          }
        }
      }
    }

    info!(session_id = %self.session_id, "session actor stopped");
  }

  fn handle_process_state_changed(&mut self, next_state: ProcessState) -> bool {
    self.process_state = next_state.clone();
    match next_state {
      // --- 子进程就绪 ---
      ProcessState::Ready if self.run_state == SessionRunState::Initializing => {
        self.transition_to(SessionRunState::Idle);
        false
      }
      // --- 子进程退出（外部终止或崩溃） ---
      ProcessState::Exited { code } => {
        if self.draining || self.run_state == SessionRunState::Closing {
          self.active_tasks = 0;
          self.transition_to(SessionRunState::Closing);
          return true;
        }
        warn!(
          session_id = %self.session_id,
          exit_code = ?code,
          "managed process exited unexpectedly, marking session faulted"
        );
        self.handle_unexpected_fault("process_exited");
        false
      }
      // --- 其余子进程状态同步快照 ---
      _ => {
        self.publish_snapshot();
        false
      }
    }
  }

  /// 子进程意外退出或传输断开时：立即释放旧传输、收尾 running 轮次为 error、清理残留审批并转入 Faulted。
  pub(super) fn handle_unexpected_fault(&mut self, stop_reason: &str) {
    self.acp_client = None;
    self.active_tasks = 0;
    if let Some(acc) = self.current_turn.take() {
      let failed_turn = acc.to_stored_turn("error", Some(stop_reason.to_string()), None);
      if let Some(storage) = &self.storage
        && let Err(err) = storage.upsert_turn(&failed_turn)
      {
        tracing::error!(session_id = %self.session_id, error = %err, "failed to persist faulted turn");
      }
      self.ws_hub.broadcast(WsEvent::TurnFinished(failed_turn));
    }

    if !self.pending_approvals.is_empty() {
      let stale_ids: Vec<JsonRpcId> = self.pending_approvals.keys().cloned().collect();
      self.pending_approvals.clear();
      if let Some(storage) = &self.storage {
        let _ = storage.clear_session_approvals(&self.session_id);
      }
      for request_id in stale_ids {
        self.ws_hub.broadcast(WsEvent::ApprovalResolved {
          session_id: self.session_id.clone(),
          request_id,
        });
      }
    }

    self.transition_to(SessionRunState::Faulted);
  }

  async fn begin_draining(&mut self) {
    if self.draining {
      return;
    }
    self.draining = true;
    if self.active_tasks == 0 {
      info!(session_id = %self.session_id, "idle session entering draining, closing immediately");
      self.graceful_close_process().await;
    } else {
      warn!(
        session_id = %self.session_id,
        active_tasks = self.active_tasks,
        run_state = ?self.run_state,
        "active session entering draining wait"
      );
    }
  }

  async fn force_terminate_and_close(&mut self) {
    self.send_cancel_notification_with_timeout().await;
    self.graceful_close_process().await;
  }

  /// 带短超时发送 `session/cancel` 通知，超时记录告警后继续后续流程。
  pub(super) async fn send_cancel_notification_with_timeout(&mut self) {
    if let Some(client) = &self.acp_client {
      match tokio::time::timeout(CANCEL_WRITE_TIMEOUT, client.cancel(&self.session_id)).await {
        // --- 取消通知写入完成 ---
        Ok(Ok(())) => return,
        // --- 写入失败 ---
        Ok(Err(err)) => {
          warn!(session_id = %self.session_id, error = %err, "failed to send acp session/cancel");
          return;
        }
        // --- 写入超时 ---
        Err(_) => {
          warn!(session_id = %self.session_id, "timed out sending acp session/cancel");
          return;
        }
      }
    }

    let Some(proc) = &mut self.process else {
      return;
    };
    let cancel_frame = JsonRpcFrame::notification(
      "session/cancel",
      json!({ "sessionId": self.session_id }),
    );
    let Ok(raw) = serde_json::to_string(&cancel_frame) else {
      return;
    };
    match tokio::time::timeout(CANCEL_WRITE_TIMEOUT, proc.write_line(&raw)).await {
      // --- 取消通知写入完成 ---
      Ok(Ok(())) => {}
      // --- 写入失败 ---
      Ok(Err(err)) => {
        warn!(session_id = %self.session_id, error = %err, "failed to write session/cancel");
      }
      // --- 写入超时 ---
      Err(_) => {
        warn!(session_id = %self.session_id, "timed out writing session/cancel to child stdin");
      }
    }
  }

  pub(super) async fn graceful_close_process(&mut self) {
    if self.run_state != SessionRunState::Closing {
      self.transition_to(SessionRunState::Closing);
    }
    if let Some(client) = self.acp_client.take() {
      // Draining 强制终止阶段跳过 session/close，正常关闭走统一 10s 超时。
      if !self.force_token.is_cancelled() {
        debug!(session_id = %self.session_id, "sending acp session/close before process stop");
        let _ = client.session_close(&self.session_id).await;
      }
      drop(client);
    }
    if let Some(mut proc) = self.process.take() {
      let force = self.force_token.is_cancelled();
      if force {
        warn!(
          session_id = %self.session_id,
          pid = ?proc.pid(),
          force,
          "force terminating managed session process"
        );
      } else {
        info!(
          session_id = %self.session_id,
          pid = ?proc.pid(),
          force,
          "terminating managed session process"
        );
      }
      let report = proc.graceful_terminate(self.process_stop_grace).await;
      info!(
        session_id = %self.session_id,
        exit_code = ?report.exit_code,
        stage = ?report.stage,
        "managed session process terminated"
      );
      self.process_state = ProcessState::Exited {
        code: report.exit_code,
      };
      self.publish_snapshot();
    }
  }

  pub(super) fn persist_session_metadata(&self) {
    let Some(storage) = &self.storage else {
      return;
    };
    let now = Utc::now().to_rfc3339();
    let stored = StoredSession {
      session_id: self.session_id.clone(),
      cwd: self.cwd.to_string_lossy().to_string(),
      title: self.title.clone(),
      custom_title: false,
      pinned: false,
      sort_order: 0,
      auto_play: true,
      approval_sound: true,
      mode_id: self.mode_id.clone(),
      model_id: self.model_id.clone(),
      config_options_json: serde_json::to_string(&self.config_options)
        .unwrap_or_else(|_| "[]".to_string()),
      available_commands_json: serde_json::to_string(&self.available_commands)
        .unwrap_or_else(|_| "[]".to_string()),
      sandbox: self.sandbox,
      skip_permissions: self.skip_permissions,
      usage_used: self.usage_used,
      usage_size: self.usage_size,
      run_state: format!("{:?}", self.run_state).to_lowercase(),
      created_at: now.clone(),
      updated_at: now,
    };
    if let Err(err) = storage.upsert_session(&stored) {
      tracing::error!(session_id = %self.session_id, error = %err, "failed to persist session metadata");
    }
  }

  pub(super) fn transition_to(&mut self, next: SessionRunState) {
    if self.run_state == next {
      self.publish_snapshot();
      return;
    }
    if !self.run_state.can_transition_to(next) {
      warn!(
        session_id = %self.session_id,
        from = ?self.run_state,
        to = ?next,
        "ignored illegal session state transition"
      );
      return;
    }
    let prev = self.run_state;
    self.run_state = next;
    info!(
      session_id = %self.session_id,
      from = ?prev,
      to = ?next,
      active_tasks = self.active_tasks,
      "session state transitioned"
    );
    self.publish_snapshot();
  }

  pub(super) fn current_view(&self) -> SessionRuntimeView {
    let pinned = self
      .storage
      .as_ref()
      .and_then(|s| s.get_session(&self.session_id).ok().flatten())
      .map(|s| s.pinned)
      .unwrap_or(false);
    SessionRuntimeView {
      session_id: self.session_id.clone(),
      cwd: self.cwd.clone(),
      title: self.title.clone(),
      mode_id: self.mode_id.clone(),
      model_id: self.model_id.clone(),
      config_options: self.config_options.clone(),
      available_commands: self.available_commands.clone(),
      usage_used: self.usage_used,
      usage_size: self.usage_size,
      sandbox: self.sandbox,
      skip_permissions: self.skip_permissions,
      pinned,
      process_pid: self.process.as_ref().and_then(ManagedProcess::pid),
      run_state: self.run_state,
      process_state: self.process_state.clone(),
      active_tasks: self.active_tasks,
      updated_at: Utc::now().to_rfc3339(),
    }
  }

  pub(super) fn publish_snapshot(&self) {
    let view = self.current_view();
    let _ = self.state_tx.send_replace(view.clone());
    self.ws_hub.broadcast(WsEvent::SessionUpdated(view));
  }
}

async fn wait_process_state_change(
  rx: &mut Option<watch::Receiver<ProcessState>>,
) -> Result<ProcessState, ()> {
  let Some(receiver) = rx.as_mut() else {
    return Err(());
  };
  receiver.changed().await.map_err(|_| ())?;
  Ok(receiver.borrow().clone())
}
