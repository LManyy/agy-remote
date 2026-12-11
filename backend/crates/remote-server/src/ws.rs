//! WebSocket 广播中心与事件信封定义，基于 `tokio::sync::broadcast` 实现慢客户端隔离。

use acp_core::{AvailableCommand, ConfigOption, JsonRpcId};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::broadcast;

use crate::session::SessionRuntimeView;
use crate::state::ServiceState;
use crate::storage::{PendingApprovalRecord, StoredTurn};

/// 服务端主动推送的 WebSocket 业务事件类型（P3 完整集合）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum WsEvent {
  /// 服务级生命周期状态变更（如进入 `draining`）。
  ServiceStateChanged {
    /// 最新服务状态。
    service_state: ServiceState,
  },
  /// 会话实时运行视图更新。
  SessionUpdated(SessionRuntimeView),
  /// 会话已被移除或外部删除。
  SessionDeleted {
    /// 已删除的会话 ID。
    session_id: String,
  },
  /// 会话标签顺序已重排。
  SessionsReordered {
    /// 排序后的会话 ID 列表。
    ordered_ids: Vec<String>,
  },
  /// 全局设置已更新。
  SettingsUpdated(Value),
  /// 错误日志未读计数更新。
  ErrorLogsUpdated {
    /// 未读 `warn`/`error` 日志数量。
    unread_count: i64,
  },
  /// 新对话轮次创建。
  TurnCreated(StoredTurn),
  /// 对话轮次流式增量或工具状态更新。
  TurnUpdated(StoredTurn),
  /// 对话轮次结束（`done` / `error` / `cancelled`）。
  TurnFinished(StoredTurn),
  /// 收到新的权限审批请求。
  ApprovalRequested(PendingApprovalRecord),
  /// 指定权限审批已完成。
  ApprovalResolved {
    /// 目标会话 ID。
    session_id: String,
    /// 已完成的原始 JSON-RPC 请求 ID。
    request_id: JsonRpcId,
  },
  /// 会话动态配置（模型、思考深度、模式）更新。
  SessionConfigUpdated {
    /// 目标会话 ID。
    session_id: String,
    /// 当前模式 ID。
    mode_id: String,
    /// 当前模型 ID。
    model_id: String,
    /// 最新完整配置项列表。
    config_options: Vec<ConfigOption>,
  },
  /// 会话可用斜杠命令清单更新。
  SessionCommandsUpdated {
    /// 目标会话 ID。
    session_id: String,
    /// 可用斜杠命令列表。
    commands: Vec<AvailableCommand>,
  },
  /// 会话上下文窗口用量更新。
  SessionUsageUpdated {
    /// 目标会话 ID。
    session_id: String,
    /// 已用上下文 Token 数。
    used: u64,
    /// 上下文窗口总容量。
    size: u64,
  },
  /// 扩展层只读元数据更新。
  ExtensionMetadataUpdated {
    /// 目标会话 ID。
    session_id: String,
    /// 元数据类别。
    kind: String,
    /// 结构化载荷。
    payload: Value,
  },
}

/// WebSocket 广播信封（序列化后直接作为文本帧下发）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WsEnvelope {
  /// 内嵌业务事件。
  #[serde(flatten)]
  pub event: WsEvent,
}

/// WebSocket 广播中心：每个连接独立订阅，慢客户端触发 `Lagged` 不阻塞其他客户端。
pub struct WsHub {
  tx: broadcast::Sender<WsEnvelope>,
}

impl WsHub {
  /// 创建指定缓冲容量的广播中心。
  pub fn new(capacity: usize) -> Self {
    let (tx, _rx) = broadcast::channel(capacity.max(16));
    Self { tx }
  }

  /// 为新接入的 WebSocket 客户端创建独立订阅端。
  pub fn subscribe(&self) -> broadcast::Receiver<WsEnvelope> {
    self.tx.subscribe()
  }

  /// 广播事件并返回当前活跃订阅者数量。
  pub fn broadcast(&self, event: WsEvent) -> usize {
    self.tx.send(WsEnvelope { event }).unwrap_or(0)
  }

  /// 返回当前已订阅的 WebSocket 客户端数量。
  pub fn subscriber_count(&self) -> usize {
    self.tx.receiver_count()
  }
}
