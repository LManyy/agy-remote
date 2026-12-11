//! ACP 协议事件处理模块（`SessionActor::handle_acp_event`）。

use acp_core::{
  AcpEvent, AvailableCommand, ConfigOption, JsonRpcId, PermissionOption, ProcessState,
  PromptResult, ToolCallUpdate,
};
use chrono::Utc;
use serde_json::Value;
use tracing::{debug, info, trace, warn};

use crate::logging::truncate_log;

use crate::session::actor::SessionActor;
use crate::session::state::SessionRunState;
use crate::storage::PendingApprovalRecord;
use crate::ws::WsEvent;

impl SessionActor {
  /// 消费单条来自 ACP 协议层的结构化事件并驱动会话状态转移。
  pub(super) async fn handle_acp_event(&mut self, event: AcpEvent) {
    match event {
      // --- 子进程状态更新 ---
      AcpEvent::ProcessStateChanged(next_proc_state) => {
        self.on_process_state_changed(next_proc_state);
      }
      // --- Agent 任务开始 ---
      AcpEvent::TaskStarted { task_id } => self.on_task_started(task_id),
      // --- Agent 任务完成 ---
      AcpEvent::TaskCompleted { task_id } => self.on_task_completed(task_id),
      // --- 历史回放用户消息块 ---
      AcpEvent::UserMessageChunk { text } => self.on_user_message_chunk(text),
      // --- 模型思考摘要增量块 ---
      AcpEvent::AgentThoughtChunk { text, message_id } => {
        self.on_agent_thought_chunk(text, message_id);
      }
      // --- 模型正文回复增量块 ---
      AcpEvent::AgentMessageChunk { text } => self.on_agent_message_chunk(text),
      // --- 工具调用与状态更新 ---
      AcpEvent::ToolCallUpdated { tool_call } => self.on_tool_call_updated(tool_call),
      // --- 可用斜杠命令清单更新 ---
      AcpEvent::AvailableCommandsUpdated { commands } => {
        self.on_available_commands_updated(commands);
      }
      // --- 上下文窗口用量更新 ---
      AcpEvent::UsageUpdated { used, size } => self.on_usage_updated(used, size),
      // --- 会话元信息更新 ---
      AcpEvent::SessionInfoUpdated { title } => self.on_session_info_updated(title),
      // --- 当前模式更新 ---
      AcpEvent::CurrentModeUpdated { mode_id } => self.on_current_mode_updated(mode_id),
      // --- 动态配置项更新 ---
      AcpEvent::ConfigOptionsUpdated { config_options } => {
        self.apply_config_options(config_options);
      }
      // --- 收到反向审批请求 ---
      AcpEvent::ApprovalRequested {
        request_id,
        tool_call,
        options,
      } => self.on_approval_requested(request_id, tool_call, options),
      // --- 审批请求已结束 ---
      AcpEvent::ApprovalResolved { request_id } => self.on_approval_resolved(request_id),
      // --- session/prompt 异步执行结束 ---
      AcpEvent::PromptFinished { seq, result } => self.on_prompt_finished(seq, result),
      // --- 原始协议通知透传 ---
      AcpEvent::RawNotification { method, params } => self.on_raw_notification(method, params),
      // --- 协议层错误 ---
      AcpEvent::ProtocolError { message } => self.on_protocol_error(message),
    }
  }

  fn on_process_state_changed(&mut self, next_proc_state: ProcessState) {
    debug!(
      session_id = %self.session_id,
      next_state = ?next_proc_state,
      run_state = ?self.run_state,
      "acp event: process_state_changed"
    );
    self.process_state = next_proc_state.clone();
    match next_proc_state {
      // --- 子进程就绪 ---
      ProcessState::Ready if self.run_state == SessionRunState::Initializing => {
        self.transition_to(SessionRunState::Idle);
      }
      // --- 非停机阶段子进程意外退出 ---
      ProcessState::Exited { .. }
        if !self.draining && self.run_state != SessionRunState::Closing =>
      {
        self.handle_unexpected_fault("process_exited");
      }
      // --- 其余子进程状态同步快照 ---
      _ => {
        self.publish_snapshot();
      }
    }
  }

  fn on_task_started(&mut self, task_id: String) {
    debug!(session_id = %self.session_id, task_id = %task_id, "acp task started");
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
  }

  fn on_task_completed(&mut self, task_id: String) {
    debug!(session_id = %self.session_id, task_id = %task_id, "acp task completed");
    self.active_tasks = self.active_tasks.saturating_sub(1);
    if self.active_tasks == 0 {
      if let Some(proc) = &self.process {
        proc.set_state(ProcessState::Ready);
        self.process_state = ProcessState::Ready;
      }
      if self.run_state == SessionRunState::Running {
        self.transition_to(SessionRunState::Idle);
      } else {
        self.publish_snapshot();
      }
    } else {
      self.publish_snapshot();
    }
  }

  fn on_user_message_chunk(&self, text: String) {
    trace!(session_id = %self.session_id, len = text.len(), "acp event: user_message_chunk");
  }

  fn on_agent_thought_chunk(&mut self, text: String, _message_id: Option<String>) {
    if !self.first_stream_chunk_logged {
      self.first_stream_chunk_logged = true;
      debug!(
        session_id = %self.session_id,
        kind = "thought",
        first_len = text.len(),
        "acp stream first chunk received"
      );
    }
    trace!(session_id = %self.session_id, len = text.len(), "acp event: agent_thought_chunk");
    if let Some(acc) = &mut self.current_turn {
      acc.apply_thought_chunk(&text);
      let snap = acc.to_stored_turn("running", None, None);
      self.ws_hub.broadcast(WsEvent::TurnUpdated(snap));
    }
  }

  fn on_agent_message_chunk(&mut self, text: String) {
    if !self.first_stream_chunk_logged {
      self.first_stream_chunk_logged = true;
      debug!(
        session_id = %self.session_id,
        kind = "message",
        first_len = text.len(),
        "acp stream first chunk received"
      );
    }
    trace!(session_id = %self.session_id, len = text.len(), "acp event: agent_message_chunk");
    if let Some(acc) = &mut self.current_turn {
      acc.apply_message_chunk(&text);
      let snap = acc.to_stored_turn("running", None, None);
      self.ws_hub.broadcast(WsEvent::TurnUpdated(snap));
    }
  }

  fn on_tool_call_updated(&mut self, tool_call: ToolCallUpdate) {
    debug!(
      session_id = %self.session_id,
      tool_call_id = %tool_call.tool_call_id,
      tool = %tool_call.name,
      status = %tool_call.status,
      "acp tool_call updated"
    );
    if let Some(acc) = &mut self.current_turn {
      acc.upsert_tool_call(tool_call);
      let snap = acc.to_stored_turn("running", None, None);
      if let Some(storage) = &self.storage {
        let _ = storage.upsert_turn(&snap);
      }
      self.ws_hub.broadcast(WsEvent::TurnUpdated(snap));
    }
  }

  fn on_available_commands_updated(&mut self, commands: Vec<AvailableCommand>) {
    debug!(
      session_id = %self.session_id,
      count = commands.len(),
      "acp event: available_commands_updated"
    );
    self.available_commands = commands.clone();
    self.persist_session_metadata();
    self.publish_snapshot();
    self.ws_hub.broadcast(WsEvent::SessionCommandsUpdated {
      session_id: self.session_id.clone(),
      commands,
    });
  }

  fn on_usage_updated(&mut self, used: u64, size: u64) {
    debug!(
      session_id = %self.session_id,
      used = used,
      size = size,
      "acp event: usage_updated"
    );
    self.usage_used = used;
    self.usage_size = size;
    self.persist_session_metadata();
    self.publish_snapshot();
    self.ws_hub.broadcast(WsEvent::SessionUsageUpdated {
      session_id: self.session_id.clone(),
      used,
      size,
    });
  }

  fn on_session_info_updated(&mut self, title: Option<String>) {
    debug!(session_id = %self.session_id, title = ?title, "acp event: session_info_updated");
    if let Some(new_title) = title
      && !new_title.trim().is_empty()
    {
      info!(session_id = %self.session_id, title = %new_title, "session title updated by acp");
      self.title = new_title;
      self.persist_session_metadata();
      self.publish_snapshot();
    }
  }

  fn on_current_mode_updated(&mut self, mode_id: String) {
    debug!(session_id = %self.session_id, mode_id = %mode_id, "acp event: current_mode_updated");
    if !mode_id.is_empty() {
      info!(session_id = %self.session_id, mode_id = %mode_id, "session mode updated by acp");
      self.mode_id = mode_id;
      self.persist_session_metadata();
      self.publish_snapshot();
    }
  }

  pub(super) fn apply_config_options(&mut self, config_options: Vec<ConfigOption>) {
    debug!(
      session_id = %self.session_id,
      options_count = config_options.len(),
      "acp event: config_options_updated"
    );
    if let Some(mode_opt) = config_options.iter().find(|o| o.id == "mode")
      && !mode_opt.current_value.is_empty()
    {
      self.mode_id = mode_opt.current_value.clone();
    }
    if let Some(model_opt) = config_options.iter().find(|o| o.id == "model")
      && !model_opt.current_value.is_empty()
    {
      self.model_id = model_opt.current_value.clone();
    }
    self.config_options = config_options.clone();
    self.persist_session_metadata();
    self.publish_snapshot();
    self.ws_hub.broadcast(WsEvent::SessionConfigUpdated {
      session_id: self.session_id.clone(),
      mode_id: self.mode_id.clone(),
      model_id: self.model_id.clone(),
      config_options,
    });
  }

  fn on_approval_requested(
    &mut self,
    request_id: JsonRpcId,
    tool_call: ToolCallUpdate,
    options: Vec<PermissionOption>,
  ) {
    let record = PendingApprovalRecord {
      session_id: self.session_id.clone(),
      request_id: request_id.clone(),
      tool_call_id: tool_call.tool_call_id.clone(),
      tool_name: tool_call.name.clone(),
      title: if tool_call.title.is_empty() {
        tool_call.name.clone()
      } else {
        tool_call.title.clone()
      },
      args: tool_call.args.clone(),
      options,
      created_at: Utc::now().to_rfc3339(),
    };

    // 自动放行检查：依次匹配本会话 SQLite 授权与实时读取的全局 settings.json 授权；
    // 若全局 settings.json 读取或解析失败，记录 error 日志并安全退化为手动审批。
    let mut matched_scope: Option<&'static str> = None;
    if let Some(storage) = &self.storage
      && let Ok(session_rules) = storage.list_session_permissions(&self.session_id)
      && session_rules.iter().any(|r| {
        crate::permissions::rule_matches_request(
          r,
          &record.tool_name,
          &record.title,
          &record.args,
          &self.cwd,
        )
      })
    {
      matched_scope = Some("session");
    }

    if matched_scope.is_none()
      && let Ok(home) = std::env::var("HOME")
    {
      let settings_path = std::path::PathBuf::from(home).join(".gemini/antigravity-cli/settings.json");
      let global_store = crate::permissions::GlobalPermissionsStore::new(settings_path);
      match global_store.list_rules() {
        Ok(global_rules) => {
          if global_rules.iter().any(|r| {
            crate::permissions::rule_matches_request(
              r,
              &record.tool_name,
              &record.title,
              &record.args,
              &self.cwd,
            )
          }) {
            matched_scope = Some("global");
          }
        }
        Err(err) => {
          tracing::error!(
            session_id = %self.session_id,
            error = %err,
            "failed to read global permissions from settings.json, falling back to manual approval"
          );
        }
      }
    }

    if let Some(scope) = matched_scope
      && let Some(client) = self.acp_client.clone()
      && let Some(allow_opt) = record.options.iter().find(|opt| {
        let kind = opt.kind.to_lowercase();
        let id = opt.option_id.to_lowercase();
        let name = opt.name.to_lowercase();
        kind.contains("allow") || id.contains("allow") || name.contains("allow")
      })
    {
      let opt_id = allow_opt.option_id.clone();
      let sid = self.session_id.clone();
      info!(
        session_id = %sid,
        request_id = ?record.request_id,
        tool = %record.tool_name,
        scope,
        option_id = %opt_id,
        "auto-approved permission request via saved authorization rule"
      );
      tokio::spawn(async move {
        if let Err(err) = client.respond_permission(request_id, &opt_id).await {
          tracing::error!(
            session_id = %sid,
            error = %err,
            "failed to send auto-approved permission response to ACP"
          );
        }
      });
      return;
    }

    info!(
      session_id = %self.session_id,
      request_id = ?record.request_id,
      tool = %record.tool_name,
      options = record.options.len(),
      "acp approval requested"
    );
    debug!(
      session_id = %self.session_id,
      request_id = ?record.request_id,
      args = %truncate_log(&record.args.to_string(), 160),
      "acp approval args detail"
    );

    self.pending_approvals.insert(request_id, record.clone());
    if let Some(storage) = &self.storage {
      let _ = storage.insert_pending_approval(&record);
    }
    if self.run_state == SessionRunState::Running {
      self.transition_to(SessionRunState::WaitingApproval);
    }
    self.ws_hub.broadcast(WsEvent::ApprovalRequested(record));
  }

  fn on_approval_resolved(&mut self, request_id: JsonRpcId) {
    debug!(
      session_id = %self.session_id,
      request_id = ?request_id,
      "acp event: approval_resolved"
    );
    self.pending_approvals.remove(&request_id);
    if let Some(storage) = &self.storage {
      let _ = storage.delete_pending_approval(&self.session_id, &request_id);
    }
    if self.pending_approvals.is_empty() && self.run_state == SessionRunState::WaitingApproval {
      self.transition_to(SessionRunState::Running);
    }
    self.ws_hub.broadcast(WsEvent::ApprovalResolved {
      session_id: self.session_id.clone(),
      request_id,
    });
  }

  fn on_prompt_finished(&mut self, seq: u64, result: Result<PromptResult, String>) {
    debug!(
      session_id = %self.session_id,
      prompt_seq = seq,
      active_prompt_seq = self.active_prompt_seq,
      ok = result.is_ok(),
      "acp event: prompt_finished"
    );
    // Send Immediately：旧 prompt 提前返回仅代表句柄移交，绝不回退最新活跃轮次状态。
    if seq < self.active_prompt_seq {
      info!(
        session_id = %self.session_id,
        finished_seq = seq,
        active_seq = self.active_prompt_seq,
        "superseded prompt finished early, keeping active turn running"
      );
      return;
    }

    let elapsed_ms = self
      .active_prompt_started_at
      .take()
      .map(|t| t.elapsed().as_millis() as u64)
      .unwrap_or(0);
    self.active_tasks = 0;

    // 轮次结束时清理任何残留未决审批，避免状态机与审批表不一致。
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

    match result {
      // --- 轮次正常结束或取消结束 ---
      Ok(prompt_res) => {
        let status = if prompt_res.stop_reason == "cancelled" {
          "cancelled"
        } else {
          "done"
        };
        if let Some(mut acc) = self.current_turn.take() {
          // `/compact` 仅下发 usage_update 与 end_turn 且无正文，自动补充结构化压缩结果摘要。
          if status == "done"
            && acc.user_text.trim().starts_with("/compact")
            && acc.response_text.trim().is_empty()
          {
            let secs = (elapsed_ms as f64) / 1000.0;
            let summary = if self.usage_size > 0 {
              let pct = (self.usage_used as f64 / self.usage_size as f64) * 100.0;
              if self.prompt_usage_before > 0 && self.prompt_usage_before != self.usage_used {
                format!(
                  "已完成上下文压缩（耗时 {secs:.1}s，上下文用量：{} -> {} / {}，约 {pct:.1}%）。",
                  self.prompt_usage_before, self.usage_used, self.usage_size
                )
              } else {
                format!(
                  "已完成上下文压缩（耗时 {secs:.1}s，当前上下文用量：{} / {}，约 {pct:.1}%）。",
                  self.usage_used, self.usage_size
                )
              }
            } else {
              format!("已完成上下文压缩（耗时 {secs:.1}s）。")
            };
            acc.apply_message_chunk(&summary);
          }

          let finished = acc.to_stored_turn(
            status,
            Some(prompt_res.stop_reason),
            prompt_res.usage,
          );
          info!(
            session_id = %self.session_id,
            prompt_seq = seq,
            turn_index = finished.turn_index,
            status = %finished.status,
            stop_reason = ?finished.stop_reason,
            response_len = finished.response_text.len(),
            tool_calls = finished.tool_calls.len(),
            elapsed_ms = elapsed_ms,
            "acp prompt finished"
          );
          if let Some(storage) = &self.storage
            && let Err(err) = storage.upsert_turn(&finished)
          {
            tracing::error!(session_id = %self.session_id, error = %err, "failed to persist finished turn");
          }
          // 轮次结束后自动清理本轮上传的临时图片目录（若存在）。
          if let Some(storage) = &self.storage
            && let Some(data_dir) = storage.db_path().parent()
          {
            let upload_dir = data_dir.join("uploads").join(&self.session_id);
            if upload_dir.is_dir() {
              let _ = std::fs::remove_dir_all(&upload_dir);
            }
          }
          self.ws_hub.broadcast(WsEvent::TurnFinished(finished));
        }
        if let Some(proc) = &self.process {
          proc.set_state(ProcessState::Ready);
          self.process_state = ProcessState::Ready;
        }
        if matches!(
          self.run_state,
          SessionRunState::Running | SessionRunState::WaitingApproval
        ) {
          self.transition_to(SessionRunState::Idle);
        }
      }
      // --- 轮次因传输或协议异常失败 ---
      Err(err_msg) => {
        warn!(
          session_id = %self.session_id,
          prompt_seq = seq,
          error = %err_msg,
          elapsed_ms = elapsed_ms,
          "session/prompt failed"
        );
        self.handle_unexpected_fault("transport_closed");
      }
    }
  }

  fn on_raw_notification(&self, method: String, _params: Value) {
    debug!(session_id = %self.session_id, method = %method, "raw acp notification");
  }

  fn on_protocol_error(&mut self, message: String) {
    warn!(session_id = %self.session_id, error = %message, "acp protocol error");
    self.handle_unexpected_fault("protocol_error");
  }
}
