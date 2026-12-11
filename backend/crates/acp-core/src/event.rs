//! ACP 协议事件与子进程生命周期状态定义。

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::protocol::JsonRpcId;
use crate::types::{
  AvailableCommand, ConfigOption, PermissionOption, PromptResult, ToolCallUpdate,
};

/// 受管子进程生命周期状态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ProcessState {
  /// 子进程已创建，正在等待管道初始化。
  Spawning,
  /// 子进程已就绪，可接收标准协议请求。
  Ready,
  /// 子进程存在未完成的 Agent 执行任务。
  Busy,
  /// 已触发关闭流程，正在等待自然退出或执行阶梯终止。
  Stopping,
  /// 子进程已退出并被 `wait()` 回收。
  Exited {
    /// 进程退出码；若因信号终止则为 `None`。
    code: Option<i32>,
  },
}

/// 子进程状态变更事件载荷。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessEvent {
  /// 变更后的子进程状态。
  pub state: ProcessState,
}

/// 标准 ACP 事件流（覆盖 S1-S14 采样确认的全部事件类型）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AcpEvent {
  /// 子进程状态推送事件。
  ProcessStateChanged(ProcessState),
  /// Agent 内部任务开始（兼容 P1 抽象事件）。
  TaskStarted {
    /// 任务唯一标识。
    task_id: String,
  },
  /// Agent 内部任务完成，驱动活跃任务计数递减（兼容 P1 抽象事件）。
  TaskCompleted {
    /// 任务唯一标识。
    task_id: String,
  },
  /// 历史回放中的用户输入块（用于 `session/load` 切分轮次）。
  UserMessageChunk {
    /// 用户输入文本。
    text: String,
  },
  /// 模型思考摘要增量块。
  AgentThoughtChunk {
    /// 思考增量文本。
    text: String,
    /// 可选步骤消息标识（如 `"step-N"`）。
    message_id: Option<String>,
  },
  /// 模型正文回复增量块。
  AgentMessageChunk {
    /// 正文增量文本。
    text: String,
  },
  /// 工具调用创建或状态更新。
  ToolCallUpdated {
    /// 工具调用结构化详情。
    tool_call: ToolCallUpdate,
  },
  /// 当前会话可用斜杠命令清单更新。
  AvailableCommandsUpdated {
    /// 可用斜杠命令列表。
    commands: Vec<AvailableCommand>,
  },
  /// 上下文窗口 Token 用量更新。
  UsageUpdated {
    /// 已用上下文 Token 数。
    used: u64,
    /// 上下文窗口总容量。
    size: u64,
  },
  /// 会话元信息（标题等）更新。
  SessionInfoUpdated {
    /// 可选新标题。
    title: Option<String>,
  },
  /// 会话当前权限模式变更。
  CurrentModeUpdated {
    /// 最新模式 ID。
    mode_id: String,
  },
  /// 会话动态配置项（模型、思考深度、模式）变更。
  ConfigOptionsUpdated {
    /// 最新完整配置项列表。
    config_options: Vec<ConfigOption>,
  },
  /// 收到 ACP 反向权限审批请求（`session/request_permission`）。
  ApprovalRequested {
    /// Agent 下发的原始 JSON-RPC ID（保留 String / Number 原始类型）。
    request_id: JsonRpcId,
    /// 触发审批的工具调用详情。
    tool_call: ToolCallUpdate,
    /// 可选审批动作列表。
    options: Vec<PermissionOption>,
  },
  /// 权限审批请求已结束。
  ApprovalResolved {
    /// 权限请求唯一标识。
    request_id: JsonRpcId,
  },
  /// `session/prompt` 异步执行结束。
  PromptFinished {
    /// 对应 `SessionActor` 分配的递增轮次序号（用于区分 Send Immediately 移交的旧请求）。
    seq: u64,
    /// `session/prompt` 返回结果或错误摘要。
    result: Result<PromptResult, String>,
  },
  /// 标准 JSON-RPC 通知透传。
  RawNotification {
    /// JSON-RPC 方法名。
    method: String,
    /// 通知参数载荷。
    params: Value,
  },
  /// 传输层或协议帧解析异常。
  ProtocolError {
    /// 错误描述信息。
    message: String,
  },
}
