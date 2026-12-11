//! 前端及上层发往 `SessionActor` 的串行控制命令定义。

use acp_core::{ConfigOption, JsonRpcId, PromptBlock};
use serde_json::Value;
use tokio::sync::oneshot;

use crate::session::state::SessionRuntimeView;
use crate::storage::StoredTurn;

/// 命令执行失败时的结构化错误（便于 HTTP 层映射准确状态码）。
#[derive(Debug, Clone)]
pub enum CommandError {
  /// 服务正在优雅退出（HTTP `503 service_draining`）。
  ServiceDraining,
  /// 会话当前状态或请求 ID 冲突（HTTP `409 Conflict`）。
  Conflict(String),
  /// 请求参数非法或命令不受支持（HTTP `400 Bad Request`）。
  BadRequest(String),
  /// 内部或底层 ACP 协议错误（HTTP `500 Internal Server Error`）。
  Internal(String),
}

/// 发往单个 `SessionActor` 的命令枚举（P2 完整集合）。
pub enum SessionCommand {
  /// 强一致探活与状态确认。
  Ping {
    /// 返回当前最新运行视图快照。
    reply: oneshot::Sender<SessionRuntimeView>,
  },
  /// 兼容 P1 抽象任务提交（供 P1 自动化测试复用）。
  SubmitTask {
    /// 任务唯一标识。
    task_id: String,
    /// 任务载荷。
    payload: Value,
    /// 提交结果回调。
    reply: oneshot::Sender<Result<(), String>>,
  },
  /// 向 ACP 会话发送用户文本/图片提问或合法斜杠命令。
  SendPrompt {
    /// 用户原始文本。
    user_text: String,
    /// 发送给 ACP 的多模态内容块。
    blocks: Vec<PromptBlock>,
    /// 用户图片元信息 JSON（用于持久化展示）。
    user_images_json: String,
    /// 本轮是否下发普通工具调用参数与 Diff 详情。
    include_tool_details: bool,
    /// 返回已创建的 `running` 轮次记录。
    reply: oneshot::Sender<Result<StoredTurn, CommandError>>,
  },
  /// 响应指定权限审批请求（按 `request_id` 精确匹配）。
  RespondApproval {
    /// Agent 下发的原始 JSON-RPC ID。
    request_id: JsonRpcId,
    /// 用户选中的 `option_id`（如 `"allow"` / `"deny"`）。
    option_id: String,
    /// 响应结果回调。
    reply: oneshot::Sender<Result<(), CommandError>>,
  },
  /// 切换会话权限模式（`session/set_mode`）。
  SetMode {
    /// 目标模式 ID。
    mode_id: String,
    /// 切换结果回调。
    reply: oneshot::Sender<Result<SessionRuntimeView, CommandError>>,
  },
  /// 切换会话动态配置项（`model` / `thought_level` / `mode`）。
  SetConfigOption {
    /// 配置项 ID。
    config_id: String,
    /// 目标值。
    value: String,
    /// 返回更新后的完整 `config_options`。
    reply: oneshot::Sender<Result<Vec<ConfigOption>, CommandError>>,
  },
  /// 在 `Idle` 态变更启动级开关（`sandbox` / `dangerously_skip_permissions`）并平滑重启子进程接管。
  RestartProcess {
    /// 是否启用沙箱模式。
    sandbox: bool,
    /// 是否跳过工具权限审批。
    dangerously_skip_permissions: bool,
    /// 返回重启后的最新运行快照。
    reply: oneshot::Sender<Result<SessionRuntimeView, CommandError>>,
  },
  /// 取消当前活跃任务（`session/cancel`）。
  CancelActive {
    /// 取消结果回调。
    reply: oneshot::Sender<Result<(), String>>,
  },
  /// 同步更新活跃会话内存标题并刷新快照广播。
  UpdateTitle {
    /// 已校验后的新会话标题。
    title: String,
  },
  /// 主动关闭会话并回收关联子进程。
  Close {
    /// 关闭完成通知。
    reply: oneshot::Sender<()>,
  },
}
