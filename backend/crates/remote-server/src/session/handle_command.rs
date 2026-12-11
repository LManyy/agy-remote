//! 前端控制命令处理模块（`SessionActor::handle_command`）。

use std::time::Instant;

use acp_core::{
  AcpClient, AcpError, AcpEvent, ConfigOption, JsonRpcId, ManagedProcess, ProcessState,
  PromptBlock, SessionLaunchOptions,
};
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};
use tracing::{debug, info, warn};

use crate::logging::truncate_log;
use crate::session::actor::SessionActor;
use crate::session::command::{CommandError, SessionCommand};
use crate::session::state::{SessionRunState, SessionRuntimeView, TurnAccumulator};
use crate::storage::StoredTurn;
use crate::ws::WsEvent;

impl SessionActor {
  /// 处理单条前端控制命令；返回 `true` 表示应结束当前会话 Actor 主循环。
  pub(super) async fn handle_command(&mut self, cmd: SessionCommand) -> bool {
    match cmd {
      // --- 强一致探活请求 ---
      SessionCommand::Ping { reply } => self.on_ping(reply),
      // --- 兼容 P1 抽象任务提交 ---
      SessionCommand::SubmitTask {
        task_id,
        payload,
        reply,
      } => self.on_submit_task(task_id, payload, reply),
      // --- 发送用户文本/图片提问 ---
      SessionCommand::SendPrompt {
        user_text,
        blocks,
        user_images_json,
        include_tool_details,
        reply,
      } => {
        self
          .on_send_prompt(user_text, blocks, user_images_json, include_tool_details, reply)
          .await
      }
      // --- 响应权限审批请求 ---
      SessionCommand::RespondApproval {
        request_id,
        option_id,
        reply,
      } => self.on_respond_approval(request_id, option_id, reply).await,
      // --- 切换权限模式 ---
      SessionCommand::SetMode { mode_id, reply } => self.on_set_mode(mode_id, reply).await,
      // --- 切换动态配置项 ---
      SessionCommand::SetConfigOption {
        config_id,
        value,
        reply,
      } => self.on_set_config_option(config_id, value, reply).await,
      // --- 平滑重启子进程并变更启动开关 ---
      SessionCommand::RestartProcess {
        sandbox,
        dangerously_skip_permissions,
        reply,
      } => self.on_restart_process(sandbox, dangerously_skip_permissions, reply).await,
      // --- 取消当前活跃任务 ---
      SessionCommand::CancelActive { reply } => self.on_cancel_active(reply).await,
      // --- 同步更新活跃会话标题 ---
      SessionCommand::UpdateTitle { title } => self.on_update_title(title),
      // --- 主动关闭会话 ---
      SessionCommand::Close { reply } => self.on_close(reply).await,
    }
  }

  fn on_ping(&self, reply: oneshot::Sender<SessionRuntimeView>) -> bool {
    debug!(session_id = %self.session_id, run_state = ?self.run_state, "cmd enter: ping");
    let _ = reply.send(self.current_view());
    debug!(session_id = %self.session_id, "cmd exit: ping ok");
    false
  }

  fn on_update_title(&mut self, title: String) -> bool {
    info!(session_id = %self.session_id, title = %title, "cmd enter: update_title");
    self.title = title;
    self.publish_snapshot();
    false
  }

  fn on_submit_task(
    &mut self,
    task_id: String,
    _payload: Value,
    reply: oneshot::Sender<Result<(), String>>,
  ) -> bool {
    debug!(
      session_id = %self.session_id,
      run_state = ?self.run_state,
      task_id = %task_id,
      "cmd enter: submit_task"
    );
    if self.draining || self.run_state == SessionRunState::Closing {
      warn!(session_id = %self.session_id, task_id = %task_id, "cmd reject: submit_task during draining");
      let _ = reply.send(Err("service_draining".to_string()));
      return false;
    }
    if !matches!(
      self.run_state,
      SessionRunState::Idle | SessionRunState::Running
    ) {
      warn!(
        session_id = %self.session_id,
        run_state = ?self.run_state,
        task_id = %task_id,
        "cmd reject: submit_task invalid state"
      );
      let _ = reply.send(Err(format!(
        "session cannot accept task in state {:?}",
        self.run_state
      )));
      return false;
    }

    self.active_tasks += 1;
    if let Some(proc) = &self.process {
      proc.set_state(ProcessState::Busy);
      self.process_state = ProcessState::Busy;
    }
    if self.run_state == SessionRunState::Idle {
      self.transition_to(SessionRunState::Running);
    } else {
      self.publish_snapshot();
    }

    debug!(session_id = %self.session_id, task_id = %task_id, "cmd exit: submit_task ok");
    let _ = reply.send(Ok(()));
    false
  }

  async fn on_send_prompt(
    &mut self,
    user_text: String,
    blocks: Vec<PromptBlock>,
    user_images_json: String,
    include_tool_details: bool,
    reply: oneshot::Sender<Result<StoredTurn, CommandError>>,
  ) -> bool {
    let started = Instant::now();
    debug!(
      session_id = %self.session_id,
      run_state = ?self.run_state,
      text = %truncate_log(&user_text, 160),
      blocks = blocks.len(),
      "cmd enter: send_prompt"
    );
    if self.draining || self.run_state == SessionRunState::Closing {
      warn!(session_id = %self.session_id, "cmd reject: send_prompt during draining");
      let _ = reply.send(Err(CommandError::ServiceDraining));
      return false;
    }
    if !matches!(
      self.run_state,
      SessionRunState::Idle | SessionRunState::Running | SessionRunState::WaitingApproval
    ) {
      warn!(
        session_id = %self.session_id,
        run_state = ?self.run_state,
        "cmd reject: send_prompt invalid state"
      );
      let _ = reply.send(Err(CommandError::Conflict(format!(
        "session cannot accept prompt in state {:?}",
        self.run_state
      ))));
      return false;
    }
    let Some(client) = self.acp_client.clone() else {
      warn!(session_id = %self.session_id, "cmd fail: send_prompt without acp client");
      let _ = reply.send(Err(CommandError::Internal("acp client not attached".to_string())));
      return false;
    };

    let is_send_immediately = self.run_state != SessionRunState::Idle;
    let turn_index = self
      .storage
      .as_ref()
      .and_then(|s| s.next_turn_index(&self.session_id).ok())
      .unwrap_or(0);

    let mut acc = TurnAccumulator::new(
      0,
      self.session_id.clone(),
      turn_index,
      user_text,
      user_images_json,
    );
    acc.include_tool_details = include_tool_details;
    let mut initial_turn = acc.to_stored_turn("running", None, None);
    if let Some(storage) = &self.storage
      && let Ok(turn_id) = storage.upsert_turn(&initial_turn)
    {
      acc.turn_id = turn_id;
      initial_turn.id = turn_id;
    }

    info!(
      session_id = %self.session_id,
      turn_index = turn_index,
      text_len = initial_turn.user_text.len(),
      blocks = blocks.len(),
      send_immediately = is_send_immediately,
      "sending acp prompt"
    );

    let prompt_rx = match client.start_prompt(&self.session_id, blocks).await {
      // --- 发起成功 ---
      Ok(rx) => rx,
      // --- 发起失败 ---
      Err(err) => {
        warn!(
          session_id = %self.session_id,
          turn_index = turn_index,
          error = %err,
          elapsed_ms = started.elapsed().as_millis() as u64,
          "cmd exit: send_prompt start failed"
        );
        let failed = acc.to_stored_turn("error", Some("start_failed".to_string()), None);
        if let Some(storage) = &self.storage {
          let _ = storage.upsert_turn(&failed);
        }
        let _ = reply.send(Err(CommandError::Internal(err.to_string())));
        return false;
      }
    };

    // Send Immediately：若已有正在执行的旧轮次，先将其当前输出归档为 superseded 并广播结束。
    if let Some(prev_acc) = self.current_turn.take() {
      let prev_finished = prev_acc.to_stored_turn("done", Some("superseded".to_string()), None);
      if let Some(storage) = &self.storage {
        let _ = storage.upsert_turn(&prev_finished);
      }
      info!(
        session_id = %self.session_id,
        prev_turn_index = prev_finished.turn_index,
        new_turn_index = turn_index,
        "previous running turn superseded by send_immediately prompt"
      );
      self.ws_hub.broadcast(WsEvent::TurnFinished(prev_finished));
    }

    self.active_prompt_seq = self.active_prompt_seq.saturating_add(1);
    let seq = self.active_prompt_seq;
    self.active_prompt_started_at = Some(Instant::now());
    self.prompt_usage_before = self.usage_used;
    self.first_stream_chunk_logged = false;
    self.current_turn = Some(acc);
    self.active_tasks = 1;
    if let Some(proc) = &self.process {
      proc.set_state(ProcessState::Busy);
      self.process_state = ProcessState::Busy;
    }
    if self.run_state == SessionRunState::Idle {
      self.transition_to(SessionRunState::Running);
    } else {
      self.publish_snapshot();
    }
    self.ws_hub.broadcast(WsEvent::TurnCreated(initial_turn.clone()));

    if let Some(acp_tx) = self.acp_tx.clone() {
      tokio::spawn(async move {
        let result = match prompt_rx.await {
          // --- 正常返回 ---
          Ok(Ok(res)) => Ok(res),
          // --- 协议或传输错误 ---
          Ok(Err(err)) => Err(err.to_string()),
          // --- 接收端关闭 ---
          Err(_) => Err(AcpError::TransportClosed.to_string()),
        };
        let _ = acp_tx.send(AcpEvent::PromptFinished { seq, result }).await;
      });
    }

    debug!(
      session_id = %self.session_id,
      turn_index = turn_index,
      prompt_seq = seq,
      elapsed_ms = started.elapsed().as_millis() as u64,
      "cmd exit: send_prompt ok"
    );
    let _ = reply.send(Ok(initial_turn));
    false
  }

  async fn on_respond_approval(
    &mut self,
    request_id: JsonRpcId,
    option_id: String,
    reply: oneshot::Sender<Result<(), CommandError>>,
  ) -> bool {
    let started = Instant::now();
    debug!(
      session_id = %self.session_id,
      run_state = ?self.run_state,
      request_id = ?request_id,
      option_id = %option_id,
      "cmd enter: respond_approval"
    );
    if !self.pending_approvals.contains_key(&request_id) {
      warn!(
        session_id = %self.session_id,
        request_id = ?request_id,
        "cmd reject: respond_approval conflict or already resolved"
      );
      let _ = reply.send(Err(CommandError::Conflict(format!(
        "approval request `{request_id:?}` not found or already resolved"
      ))));
      return false;
    }
    let Some(client) = &self.acp_client else {
      let _ = reply.send(Err(CommandError::Internal("acp client not attached".to_string())));
      return false;
    };

    if let Err(err) = client.respond_permission(request_id.clone(), &option_id).await {
      warn!(
        session_id = %self.session_id,
        request_id = ?request_id,
        error = %err,
        "cmd exit: respond_approval failed"
      );
      let _ = reply.send(Err(CommandError::Internal(err.to_string())));
      return false;
    }

    info!(
      session_id = %self.session_id,
      request_id = ?request_id,
      option_id = %option_id,
      "approval responded"
    );

    self.pending_approvals.remove(&request_id);
    if let Some(storage) = &self.storage {
      let _ = storage.delete_pending_approval(&self.session_id, &request_id);
    }
    self.ws_hub.broadcast(WsEvent::ApprovalResolved {
      session_id: self.session_id.clone(),
      request_id: request_id.clone(),
    });

    if self.pending_approvals.is_empty() && self.run_state == SessionRunState::WaitingApproval {
      self.transition_to(SessionRunState::Running);
    }
    debug!(
      session_id = %self.session_id,
      request_id = ?request_id,
      elapsed_ms = started.elapsed().as_millis() as u64,
      "cmd exit: respond_approval ok"
    );
    let _ = reply.send(Ok(()));
    false
  }

  async fn on_set_mode(
    &mut self,
    mode_id: String,
    reply: oneshot::Sender<Result<SessionRuntimeView, CommandError>>,
  ) -> bool {
    let started = Instant::now();
    debug!(
      session_id = %self.session_id,
      run_state = ?self.run_state,
      mode_id = %mode_id,
      "cmd enter: set_mode"
    );
    let Some(client) = &self.acp_client else {
      let _ = reply.send(Err(CommandError::Internal("acp client not attached".to_string())));
      return false;
    };

    match client.set_mode(&self.session_id, &mode_id).await {
      // --- 模式切换成功 ---
      Ok(()) => {
        info!(session_id = %self.session_id, mode_id = %mode_id, "session mode updated");
        if let Some(storage) = &self.storage {
          let _ = storage.set_selected_session_pref(&self.session_id, None, None, Some(&mode_id));
        }
        self.mode_id = mode_id;
        self.persist_session_metadata();
        self.publish_snapshot();
        debug!(
          session_id = %self.session_id,
          elapsed_ms = started.elapsed().as_millis() as u64,
          "cmd exit: set_mode ok"
        );
        let _ = reply.send(Ok(self.current_view()));
      }
      // --- 参数错误透传 400 ---
      Err(AcpError::JsonRpc { code: -32602, message, .. }) => {
        warn!(session_id = %self.session_id, error = %message, "cmd exit: set_mode bad request");
        let _ = reply.send(Err(CommandError::BadRequest(message)));
      }
      // --- 其余错误 ---
      Err(err) => {
        warn!(session_id = %self.session_id, error = %err, "cmd exit: set_mode failed");
        let _ = reply.send(Err(CommandError::Internal(err.to_string())));
      }
    }
    false
  }

  async fn on_set_config_option(
    &mut self,
    config_id: String,
    value: String,
    reply: oneshot::Sender<Result<Vec<ConfigOption>, CommandError>>,
  ) -> bool {
    let started = Instant::now();
    debug!(
      session_id = %self.session_id,
      run_state = ?self.run_state,
      config_id = %config_id,
      value = %value,
      "cmd enter: set_config_option"
    );
    let Some(client) = &self.acp_client else {
      let _ = reply.send(Err(CommandError::Internal("acp client not attached".to_string())));
      return false;
    };

    match client
      .set_config_option(&self.session_id, &config_id, &value)
      .await
    {
      // --- 配置项切换成功 ---
      Ok(options) => {
        info!(
          session_id = %self.session_id,
          config_id = %config_id,
          value = %value,
          "session config option updated"
        );
        if let Some(storage) = &self.storage {
          if config_id == "model" {
            let _ = storage.set_selected_session_pref(&self.session_id, Some(&value), None, None);
          } else if config_id == "thought_level" {
            let _ = storage.set_selected_session_pref(&self.session_id, None, Some(&value), None);
          } else if config_id == "mode" {
            let _ = storage.set_selected_session_pref(&self.session_id, None, None, Some(&value));
          }
        }
        self.apply_config_options(options.clone());
        debug!(
          session_id = %self.session_id,
          config_id = %config_id,
          elapsed_ms = started.elapsed().as_millis() as u64,
          "cmd exit: set_config_option ok"
        );
        let _ = reply.send(Ok(options));
      }
      // --- 参数错误透传 400 ---
      Err(AcpError::JsonRpc { code: -32602, message, .. }) => {
        warn!(session_id = %self.session_id, config_id = %config_id, error = %message, "cmd exit: set_config_option bad request");
        let _ = reply.send(Err(CommandError::BadRequest(message)));
      }
      // --- 其余错误 ---
      Err(err) => {
        warn!(session_id = %self.session_id, config_id = %config_id, error = %err, "cmd exit: set_config_option failed");
        let _ = reply.send(Err(CommandError::Internal(err.to_string())));
      }
    }
    false
  }

  async fn on_restart_process(
    &mut self,
    sandbox: bool,
    dangerously_skip_permissions: bool,
    reply: oneshot::Sender<Result<SessionRuntimeView, CommandError>>,
  ) -> bool {
    let started = Instant::now();
    debug!(
      session_id = %self.session_id,
      run_state = ?self.run_state,
      sandbox = sandbox,
      skip_permissions = dangerously_skip_permissions,
      "cmd enter: restart_process"
    );
    if self.draining
      || self.run_state == SessionRunState::Closing
      || self.shutdown_token.is_cancelled()
      || self.force_token.is_cancelled()
    {
      warn!(session_id = %self.session_id, "cmd reject: restart_process during draining");
      let _ = reply.send(Err(CommandError::ServiceDraining));
      return false;
    }
    if self.run_state != SessionRunState::Idle {
      warn!(
        session_id = %self.session_id,
        run_state = ?self.run_state,
        "cmd reject: restart_process requires Idle"
      );
      let _ = reply.send(Err(CommandError::Conflict(format!(
        "restart requires Idle state, current: {:?}",
        self.run_state
      ))));
      return false;
    }
    info!(
      session_id = %self.session_id,
      sandbox = sandbox,
      skip_permissions = dangerously_skip_permissions,
      "restarting session acp process"
    );

    // 1. 优雅关闭旧子进程（统一使用 client.session_close 的 10s 超时）。
    self.process_state_rx = None;
    if let Some(old_client) = self.acp_client.take() {
      let _ = old_client.session_close(&self.session_id).await;
      drop(old_client);
    }
    if let Some(mut old_proc) = self.process.take() {
      let _ = old_proc.graceful_terminate(self.process_stop_grace).await;
    }

    // 拉起新进程前再次检查停机信号（P2-R7）。
    if self.shutdown_token.is_cancelled() || self.force_token.is_cancelled() {
      let _ = reply.send(Err(CommandError::ServiceDraining));
      return false;
    }

    // 2. 替换全新 (acp_tx, acp_rx) 通道，物理隔离旧进程残留尾包（P2-R5）。
    let (new_acp_tx, new_acp_rx) = mpsc::channel::<AcpEvent>(256);
    self.acp_tx = Some(new_acp_tx.clone());
    self.acp_rx = new_acp_rx;

    // 3. 按新开关拉起子进程并执行 initialize + session/resume 接管上下文（不回放历史）。
    let opts = SessionLaunchOptions {
      cwd: self.cwd.clone(),
      sandbox,
      dangerously_skip_permissions,
      program: Some(self.agent_program.clone()),
      agent: self.agent_name.clone(),
    };
    let spec = opts.to_process_spec(&self.agent_program, self.process_stop_grace);
    let mut new_proc = match ManagedProcess::spawn(spec) {
      // --- 子进程拉起成功 ---
      Ok(p) => p,
      // --- 子进程拉起失败 ---
      Err(err) => {
        warn!(session_id = %self.session_id, error = %err, "failed to spawn process on restart");
        self.transition_to(SessionRunState::Faulted);
        let _ = reply.send(Err(CommandError::Internal(err.to_string())));
        return false;
      }
    };

    let new_client = match AcpClient::attach(&mut new_proc, new_acp_tx) {
      // --- 传输挂载成功 ---
      Ok(c) => c,
      // --- 传输挂载失败 ---
      Err(err) => {
        let _ = new_proc.graceful_terminate(self.process_stop_grace).await;
        self.transition_to(SessionRunState::Faulted);
        let _ = reply.send(Err(CommandError::Internal(err.to_string())));
        return false;
      }
    };

    if let Err(err) = new_client.initialize().await {
      // P2-R4: 必须先释放 new_client 关闭 stdin，再触发 StdinEof 阶梯回收。
      drop(new_client);
      let _ = new_proc.graceful_terminate(self.process_stop_grace).await;
      self.transition_to(SessionRunState::Faulted);
      let _ = reply.send(Err(CommandError::Internal(err.to_string())));
      return false;
    }

    // session_resume 前再次检查停机信号（P2-R7）。
    if self.shutdown_token.is_cancelled() || self.force_token.is_cancelled() {
      drop(new_client);
      let _ = new_proc.graceful_terminate(self.process_stop_grace).await;
      let _ = reply.send(Err(CommandError::ServiceDraining));
      return false;
    }

    let resume_res = {
      let sid_clone = self.session_id.clone();
      let cwd_clone = self.cwd.clone();
      let resume_fut = new_client.session_resume(&sid_clone, &cwd_clone);
      tokio::pin!(resume_fut);
      let mut new_rx_closed = false;
      loop {
        tokio::select! {
          r = &mut resume_fut => break r,
          ev = self.acp_rx.recv(), if !new_rx_closed => {
            match ev {
              // --- 保留初始化元数据 ---
              Some(AcpEvent::SessionInfoUpdated { title: Some(t) }) if !t.trim().is_empty() => {
                self.title = t;
              }
              Some(AcpEvent::AvailableCommandsUpdated { commands }) => {
                self.available_commands = commands;
              }
              Some(_) => {}
              None => new_rx_closed = true,
            }
          }
        }
      }
    };
    let resumed = match resume_res {
      // --- 接管成功 ---
      Ok(res) => res,
      // --- 接管失败 ---
      Err(err) => {
        // P2-R4: 必须先释放 new_client 关闭 stdin，再触发 StdinEof 阶梯回收。
        drop(new_client);
        let _ = new_proc.graceful_terminate(self.process_stop_grace).await;
        self.transition_to(SessionRunState::Faulted);
        let _ = reply.send(Err(CommandError::Internal(err.to_string())));
        return false;
      }
    };

    self.sandbox = sandbox;
    self.skip_permissions = dangerously_skip_permissions;
    self.process_state = new_proc.state();
    self.process_state_rx = Some(new_proc.subscribe_state());
    self.process = Some(new_proc);

    let resumed_mode = resumed.current_mode_id();
    let resumed_model = resumed.current_model_id();
    let (saved_model, saved_thought, saved_mode) = self
      .storage
      .as_ref()
      .and_then(|s| s.get_selected_session_prefs(&self.session_id).ok())
      .unwrap_or((None, None, None));
    let merged_options = crate::session::manager::apply_preferred_session_config(
      &new_client,
      &self.session_id,
      resumed.config_options,
      saved_model.as_deref(),
      saved_thought.as_deref(),
      saved_mode.as_deref(),
    )
    .await;

    self.acp_client = Some(new_client);

    if let Some(mode) = resumed_mode {
      self.mode_id = mode;
    }
    if let Some(model) = resumed_model {
      self.model_id = model;
    }
    if !merged_options.is_empty() {
      if let Some(md) = merged_options.iter().find(|o| o.id == "mode")
        && !md.current_value.is_empty()
      {
        self.mode_id = md.current_value.clone();
      }
      if let Some(m) = merged_options.iter().find(|o| o.id == "model")
        && !m.current_value.is_empty()
      {
        self.model_id = m.current_value.clone();
      }
      self.config_options = merged_options;
    }

    if let Some(storage) = &self.storage {
      let _ = storage.update_session_launch_flags(
        &self.session_id,
        self.sandbox,
        self.skip_permissions,
      );
    }
    info!(
      session_id = %self.session_id,
      sandbox = self.sandbox,
      skip_permissions = self.skip_permissions,
      model_id = %self.model_id,
      "session process restarted"
    );
    self.active_prompt_seq = self.active_prompt_seq.saturating_add(1);
    self.persist_session_metadata();
    self.publish_snapshot();
    debug!(
      session_id = %self.session_id,
      elapsed_ms = started.elapsed().as_millis() as u64,
      "cmd exit: restart_process ok"
    );

    let _ = reply.send(Ok(self.current_view()));
    false
  }

  async fn on_cancel_active(&mut self, reply: oneshot::Sender<Result<(), String>>) -> bool {
    let started = Instant::now();
    debug!(
      session_id = %self.session_id,
      run_state = ?self.run_state,
      "cmd enter: cancel_active"
    );
    info!(session_id = %self.session_id, run_state = ?self.run_state, "cancelling active turn");
    self.send_cancel_notification_with_timeout().await;
    debug!(
      session_id = %self.session_id,
      elapsed_ms = started.elapsed().as_millis() as u64,
      "cmd exit: cancel_active ok"
    );
    let _ = reply.send(Ok(()));
    false
  }

  async fn on_close(&mut self, reply: oneshot::Sender<()>) -> bool {
    let started = Instant::now();
    debug!(
      session_id = %self.session_id,
      run_state = ?self.run_state,
      "cmd enter: close"
    );
    info!(session_id = %self.session_id, "closing session");
    self.graceful_close_process().await;
    debug!(
      session_id = %self.session_id,
      elapsed_ms = started.elapsed().as_millis() as u64,
      "cmd exit: close ok"
    );
    let _ = reply.send(());
    true
  }
}
