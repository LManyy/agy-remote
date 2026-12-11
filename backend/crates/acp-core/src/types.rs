//! 基于真实采样（S1-S14）固化的标准 ACP 请求、响应与通知类型定义。

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::process::ProcessSpec;

/// 会话级子进程启动选项（支持 `--sandbox`、`--dangerously-skip-permissions` 与 `--agent`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionLaunchOptions {
  /// 会话所属项目根目录（强制校验存在且为目录）。
  pub cwd: PathBuf,
  /// 是否启用沙箱模式（透传 `--sandbox`）。
  #[serde(default)]
  pub sandbox: bool,
  /// 是否跳过工具权限审批（透传 `--dangerously-skip-permissions`）。
  #[serde(default)]
  pub dangerously_skip_permissions: bool,
  /// 可选外部 ACP Agent 可执行程序路径（默认 `agy`，便于 Mock 测试或接入其他 Agent）。
  #[serde(default)]
  pub program: Option<String>,
  /// 可选 CLI `--agent <name>` 参数值。
  #[serde(default)]
  pub agent: Option<String>,
}

impl SessionLaunchOptions {
  /// 转换为标准 `ProcessSpec`，强制绑定会话工作目录。
  pub fn to_process_spec(&self, default_program: &str, grace: Duration) -> ProcessSpec {
    let program = self
      .program
      .as_deref()
      .filter(|s| !s.trim().is_empty())
      .unwrap_or(default_program);

    let mut args = vec!["acp".to_string(), "--stdio".to_string()];
    if self.sandbox {
      args.push("--sandbox".to_string());
    }
    if self.dangerously_skip_permissions {
      args.push("--dangerously-skip-permissions".to_string());
    }
    if let Some(agent_name) = self.agent.as_deref().filter(|s| !s.trim().is_empty()) {
      args.push("--agent".to_string());
      args.push(agent_name.to_string());
    }

    let mut spec = ProcessSpec::new(program, args);
    spec.cwd = Some(self.cwd.clone());
    spec.stop_grace = grace;
    spec
  }
}

/// `initialize` 返回的 Agent 身份信息。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentInfo {
  /// Agent 名称。
  #[serde(default)]
  pub name: String,
  /// Agent 版本号。
  #[serde(default)]
  pub version: String,
  /// 兼容扩展字段透传。
  #[serde(flatten)]
  pub extra: HashMap<String, Value>,
}

/// `initialize` 响应结果。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeResult {
  /// 协商协议版本号。
  #[serde(default)]
  pub protocol_version: u64,
  /// Agent 身份信息。
  #[serde(default)]
  pub agent_info: AgentInfo,
  /// Agent 能力声明原始 JSON。
  #[serde(default)]
  pub agent_capabilities: Value,
  /// 兼容扩展字段透传。
  #[serde(flatten)]
  pub extra: HashMap<String, Value>,
}

/// `session/list` 返回的单条远端历史会话摘要。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteSessionSummary {
  /// 会话唯一 ID。
  #[serde(default)]
  pub session_id: String,
  /// 会话所属工作目录。
  #[serde(default)]
  pub cwd: String,
  /// 会话标题。
  #[serde(default)]
  pub title: String,
  /// 最近更新时间（早期会话可能为零值 `"0001-01-01T00:00:00Z"`）。
  #[serde(default)]
  pub updated_at: String,
  /// 兼容扩展字段透传。
  #[serde(flatten)]
  pub extra: HashMap<String, Value>,
}

/// 配置选项中的单个可选值。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigOptionChoice {
  /// 选项值标识。
  #[serde(default)]
  pub value: String,
  /// 展示名称。
  #[serde(default)]
  pub name: String,
  /// 可选说明文本。
  #[serde(default)]
  pub description: Option<String>,
  /// 兼容扩展字段透传。
  #[serde(flatten)]
  pub extra: HashMap<String, Value>,
}

/// 动态配置项（`model` / `thought_level` / `mode` 等）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigOption {
  /// 配置项唯一 ID（如 `"model"`、`"thought_level"`、`"mode"`）。
  #[serde(default)]
  pub id: String,
  /// 配置项展示名称。
  #[serde(default)]
  pub name: String,
  /// 当前生效值。
  #[serde(default)]
  pub current_value: String,
  /// 动态可选值列表（随模型切换可能变化）。
  #[serde(default)]
  pub options: Vec<ConfigOptionChoice>,
  /// 兼容扩展字段透传。
  #[serde(flatten)]
  pub extra: HashMap<String, Value>,
}

/// `session/new` / `session/load` / `session/resume` / `session/fork` 返回的会话初始化信息。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionInitResult {
  /// 会话唯一 ID（`session/load` 或 `session/resume` 可能省略，由调用方补齐）。
  #[serde(default)]
  pub session_id: String,
  /// 可用模式集合原始对象。
  #[serde(default)]
  pub modes: Value,
  /// 可用模型集合原始对象。
  #[serde(default)]
  pub models: Value,
  /// 动态配置项列表（含 `model`、`thought_level`、`mode`）。
  #[serde(default)]
  pub config_options: Vec<ConfigOption>,
  /// 兼容扩展字段透传。
  #[serde(flatten)]
  pub extra: HashMap<String, Value>,
}

impl SessionInitResult {
  /// 从 `config_options` 或 `modes.currentModeId` 提取当前模式 ID。
  pub fn current_mode_id(&self) -> Option<String> {
    if let Some(opt) = self.config_options.iter().find(|o| o.id == "mode")
      && !opt.current_value.is_empty()
    {
      return Some(opt.current_value.clone());
    }
    self
      .modes
      .get("currentModeId")
      .and_then(Value::as_str)
      .filter(|s| !s.is_empty())
      .map(ToOwned::to_owned)
  }

  /// 从 `config_options` 或 `models.currentModelId` 提取当前模型 ID。
  pub fn current_model_id(&self) -> Option<String> {
    if let Some(opt) = self.config_options.iter().find(|o| o.id == "model")
      && !opt.current_value.is_empty()
    {
      return Some(opt.current_value.clone());
    }
    self
      .models
      .get("currentModelId")
      .and_then(Value::as_str)
      .filter(|s| !s.is_empty())
      .map(ToOwned::to_owned)
  }
}

/// `session/prompt` 请求中的单个内容块（文本或 base64 图片）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum PromptBlock {
  /// 纯文本内容块。
  Text {
    /// 文本正文。
    text: String,
  },
  /// 多模态图片内容块（序列化为 `{"type":"image","data":"...","mimeType":"image/png"}`）。
  Image {
    /// Base64 编码的图片数据。
    data: String,
    /// 图片 MIME 类型（如 `"image/png"`）。
    #[serde(rename = "mimeType")]
    mime_type: String,
  },
}

/// `session/prompt` 结束后的 Token 用量统计。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnUsage {
  #[serde(default)]
  pub input_tokens: u64,
  #[serde(default)]
  pub output_tokens: u64,
  #[serde(default)]
  pub cached_read_tokens: u64,
  #[serde(default)]
  pub cached_write_tokens: u64,
  #[serde(default)]
  pub thought_tokens: u64,
  #[serde(default)]
  pub total_tokens: u64,
  #[serde(flatten)]
  pub extra: HashMap<String, Value>,
}

/// `session/prompt` 返回结果。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptResult {
  /// 停止原因（如 `"end_turn"`、`"cancelled"`）。
  #[serde(default)]
  pub stop_reason: String,
  /// 可选本轮 Token 用量。
  #[serde(default)]
  pub usage: Option<TurnUsage>,
  /// 兼容扩展字段透传。
  #[serde(flatten)]
  pub extra: HashMap<String, Value>,
}

/// `available_commands_update` 中的单个可用斜杠命令。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AvailableCommand {
  /// 命令名称（不含前导 `/`）。
  #[serde(default)]
  pub name: String,
  /// 命令说明。
  #[serde(default)]
  pub description: String,
  /// 兼容扩展字段透传。
  #[serde(flatten)]
  pub extra: HashMap<String, Value>,
}

/// 执行计划单步条目（从 `update_steps` 工具调用参数中提取）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanStep {
  /// 步骤标题。
  #[serde(default)]
  pub title: String,
  /// 步骤状态（`pending` / `in_progress` / `done` / `skipped` / `failed`）。
  #[serde(default)]
  pub status: String,
}

/// 工具调用或工具状态更新记录。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallUpdate {
  /// 工具调用唯一 ID。
  #[serde(default)]
  pub tool_call_id: String,
  /// 工具名称（如 `run_command`、`update_steps`、`ask_question`）。
  #[serde(default)]
  pub name: String,
  /// 可选工具展示标题。
  #[serde(default)]
  pub title: String,
  /// 工具分类（如 `execute`、`read`、`edit`）。
  #[serde(default)]
  pub kind: String,
  /// 工具状态（`in_progress` / `pending` / `completed` / `failed`）。
  #[serde(default)]
  pub status: String,
  /// 工具调用入参。
  #[serde(default)]
  pub args: Value,
  /// 工具原始输出。
  #[serde(default)]
  pub raw_output: Value,
  /// 工具结构化内容数组。
  #[serde(default)]
  pub content: Value,
  /// 兼容扩展字段透传。
  #[serde(flatten)]
  pub extra: HashMap<String, Value>,
}

/// `session/request_permission` 中的单个审批选项。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionOption {
  /// 选项唯一 ID（如 `"allow"`、`"deny"`）。
  #[serde(default)]
  pub option_id: String,
  /// 选项展示名称。
  #[serde(default)]
  pub name: String,
  /// 选项语义类别（如 `"allow_once"`、`"reject_once"`）。
  #[serde(default)]
  pub kind: String,
  /// 兼容扩展字段透传。
  #[serde(flatten)]
  pub extra: HashMap<String, Value>,
}

/// Agent 反向请求 `session/request_permission` 的参数载荷。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionRequestParams {
  /// 目标会话 ID。
  #[serde(default)]
  pub session_id: String,
  /// 触发审批的工具调用详情。
  #[serde(default)]
  pub tool_call: ToolCallUpdate,
  /// 可供用户选择的审批选项列表。
  #[serde(default)]
  pub options: Vec<PermissionOption>,
  /// 兼容扩展字段透传。
  #[serde(flatten)]
  pub extra: HashMap<String, Value>,
}
