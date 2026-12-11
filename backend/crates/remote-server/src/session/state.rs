//! 会话级运行状态机、只读运行视图快照与流式轮次聚合器（`TurnAccumulator`）。

use std::path::PathBuf;

use acp_core::{
  AvailableCommand, ConfigOption, PlanStep, ProcessState, ToolCallUpdate, TurnUsage,
};
use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::storage::StoredTurn;

/// 会话级运行状态机。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionRunState {
  /// 会话 Actor 已启动，正在等待底层受管子进程就绪。
  Initializing,
  /// 子进程已就绪且当前无活跃 Agent 任务，等待新任务。
  Idle,
  /// 存在正在执行的 Agent 任务（`active_tasks > 0`）。
  Running,
  /// 收到 ACP 反向权限请求，正在等待外部审批响应或取消。
  WaitingApproval,
  /// 会话正在执行关闭或停机收尾流程，不再接受新任务。
  Closing,
  /// 子进程异常退出或发生不可恢复的协议故障，等待清理回收。
  Faulted,
}

impl SessionRunState {
  /// 校验会话状态转移是否合法。
  pub fn can_transition_to(self, next: SessionRunState) -> bool {
    match (self, next) {
      // --- 初始化阶段合法流转 ---
      (
        SessionRunState::Initializing,
        SessionRunState::Idle | SessionRunState::Faulted | SessionRunState::Closing,
      ) => true,
      // --- 空闲阶段合法流转 ---
      (
        SessionRunState::Idle,
        SessionRunState::Running | SessionRunState::Closing | SessionRunState::Faulted,
      ) => true,
      // --- 执行阶段合法流转 ---
      (
        SessionRunState::Running,
        SessionRunState::WaitingApproval
        | SessionRunState::Idle
        | SessionRunState::Faulted
        | SessionRunState::Closing,
      ) => true,
      // --- 等待审批阶段合法流转 ---
      (
        SessionRunState::WaitingApproval,
        SessionRunState::Running
        | SessionRunState::Idle
        | SessionRunState::Closing
        | SessionRunState::Faulted,
      ) => true,
      // --- 故障态回收流转 ---
      (SessionRunState::Faulted, SessionRunState::Closing) => true,
      // --- 其余转移均为非法 ---
      _ => false,
    }
  }
}

/// 供 HTTP 读路径与 WebSocket 广播消费的会话只读快照（通过 `watch` 零阻塞共享）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRuntimeView {
  /// 会话唯一标识。
  pub session_id: String,
  /// 会话所属项目的根目录。
  pub cwd: PathBuf,
  /// 会话标题。
  pub title: String,
  /// 当前权限模式 ID。
  pub mode_id: String,
  /// 当前模型 ID。
  pub model_id: String,
  /// 当前动态配置项列表（含 `model` / `thought_level` / `mode`）。
  pub config_options: Vec<ConfigOption>,
  /// 当前可用斜杠命令列表。
  pub available_commands: Vec<AvailableCommand>,
  /// 已用上下文 Token 数。
  pub usage_used: u64,
  /// 上下文窗口总容量。
  pub usage_size: u64,
  /// 是否启用沙箱模式（`--sandbox`）。
  pub sandbox: bool,
  /// 是否跳过工具权限审批（`--dangerously-skip-permissions`）。
  pub skip_permissions: bool,
  /// 是否固定在标签栏左侧。
  #[serde(default)]
  pub pinned: bool,
  /// 关联子进程当前 PID（退出后为 `None`）。
  pub process_pid: Option<u32>,
  /// 会话当前运行状态。
  pub run_state: SessionRunState,
  /// 关联子进程当前状态。
  pub process_state: ProcessState,
  /// 当前活跃任务数量。
  pub active_tasks: usize,
  /// 最近一次状态更新时间（RFC3339）。
  pub updated_at: String,
}

impl SessionRuntimeView {
  /// 构造初始快照。
  pub fn initial(session_id: String, cwd: PathBuf, process_state: ProcessState) -> Self {
    Self {
      session_id,
      cwd,
      title: String::new(),
      mode_id: "default".to_string(),
      model_id: String::new(),
      config_options: Vec::new(),
      available_commands: Vec::new(),
      usage_used: 0,
      usage_size: 0,
      sandbox: false,
      skip_permissions: false,
      pinned: false,
      process_pid: None,
      run_state: SessionRunState::Initializing,
      process_state,
      active_tasks: 0,
      updated_at: Utc::now().to_rfc3339(),
    }
  }
}

/// 单轮对话流式聚合器：归集思考摘要、正文分块、工具调用与 `update_steps` 执行计划。
#[derive(Debug, Clone)]
pub struct TurnAccumulator {
  pub turn_id: i64,
  pub session_id: String,
  pub turn_index: i64,
  pub user_text: String,
  pub user_images_json: String,
  pub thinking_text: String,
  pub response_text: String,
  pub tool_calls: Vec<ToolCallUpdate>,
  pub plan_steps: Vec<PlanStep>,
  /// 是否保留并下发普通工具调用参数与 Diff 详情（`invoke_subagent` 始终保留）。
  pub include_tool_details: bool,
  pub created_at: String,
}

impl TurnAccumulator {
  /// 创建新轮次聚合器。
  pub fn new(
    turn_id: i64,
    session_id: String,
    turn_index: i64,
    user_text: String,
    user_images_json: String,
  ) -> Self {
    Self {
      turn_id,
      session_id,
      turn_index,
      user_text,
      user_images_json,
      thinking_text: String::new(),
      response_text: String::new(),
      tool_calls: Vec::new(),
      plan_steps: Vec::new(),
      include_tool_details: false,
      created_at: Utc::now().to_rfc3339(),
    }
  }

  /// 追加模型思考摘要分块。
  pub fn apply_thought_chunk(&mut self, text: &str) {
    self.thinking_text.push_str(text);
  }

  /// 追加模型正文回复分块。
  pub fn apply_message_chunk(&mut self, text: &str) {
    self.response_text.push_str(text);
  }

  /// 按 `tool_call_id` 合并或追加工具调用记录，并自动从 `update_steps` 提取执行计划。
  pub fn upsert_tool_call(&mut self, update: ToolCallUpdate) {
    self.extract_plan_steps_if_update_steps(&update);

    if let Some(existing) = self
      .tool_calls
      .iter_mut()
      .find(|item| !update.tool_call_id.is_empty() && item.tool_call_id == update.tool_call_id)
    {
      if !update.name.is_empty() {
        existing.name = update.name;
      }
      if !update.title.is_empty() {
        existing.title = update.title;
      }
      if !update.kind.is_empty() {
        existing.kind = update.kind;
      }
      if !update.status.is_empty() {
        existing.status = update.status;
      }
      if !update.args.is_null() {
        existing.args = update.args;
      }
      if !update.raw_output.is_null() {
        existing.raw_output = update.raw_output;
      }
      if !update.content.is_null() {
        existing.content = update.content;
      }
    } else {
      self.tool_calls.push(update);
    }
  }

  /// 真实采样纠偏（S13）：监听 `name == "update_steps"` 提取 `args.steps` 作为执行计划。
  pub fn extract_plan_steps_if_update_steps(&mut self, update: &ToolCallUpdate) {
    if update.name != "update_steps" {
      return;
    }
    if let Some(steps_val) = update.args.get("steps")
      && let Ok(steps) = serde_json::from_value::<Vec<PlanStep>>(steps_val.clone())
    {
      self.plan_steps = steps;
    }
  }

  /// 转换为可持久化与广播的 `StoredTurn` 快照。
  pub fn to_stored_turn(
    &self,
    status: &str,
    stop_reason: Option<String>,
    usage: Option<TurnUsage>,
  ) -> StoredTurn {
    StoredTurn {
      id: self.turn_id,
      session_id: self.session_id.clone(),
      turn_index: self.turn_index,
      user_text: self.user_text.clone(),
      user_images_json: self.user_images_json.clone(),
      thinking_text: self.thinking_text.clone(),
      response_text: self.response_text.clone(),
      tool_calls: if self.include_tool_details {
        self.tool_calls.clone()
      } else {
        self
          .tool_calls
          .iter()
          .map(|tc| {
            if tc.name == "invoke_subagent" {
              tc.clone()
            } else {
              let mut stripped = tc.clone();
              stripped.args = serde_json::Value::Null;
              stripped.raw_output = serde_json::Value::Null;
              stripped
            }
          })
          .collect()
      },
      plan_steps: self.plan_steps.clone(),
      stop_reason,
      usage,
      status: status.to_string(),
      created_at: self.created_at.clone(),
      updated_at: Utc::now().to_rfc3339(),
    }
  }
}
