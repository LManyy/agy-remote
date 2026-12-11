//! 高层强类型标准 ACP 客户端（`AcpClient`）。

use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use crate::error::AcpError;
use crate::event::AcpEvent;
use crate::process::ManagedProcess;
use crate::protocol::JsonRpcId;
use crate::transport::AcpTransport;
use crate::types::{
  ConfigOption, InitializeResult, PromptBlock, PromptResult, RemoteSessionSummary,
  SessionInitResult,
};

/// `initialize` 协议握手超时时长。
const INITIALIZE_TIMEOUT: Duration = Duration::from_secs(20);
/// 会话管理类 RPC（`new`/`resume`/`fork`/`list`）默认超时时长。
const DEFAULT_RPC_TIMEOUT: Duration = Duration::from_secs(30);
/// `session/load` 长会话回放默认超时时长。
const SESSION_LOAD_TIMEOUT: Duration = Duration::from_secs(90);
/// 轻量状态切换（`set_mode`/`set_model`/`set_config_option`）超时时长。
const CONFIG_RPC_TIMEOUT: Duration = Duration::from_secs(15);
/// `session/close` 统一超时时长。
const SESSION_CLOSE_TIMEOUT: Duration = Duration::from_secs(10);

/// 高层标准 ACP 协议客户端。
#[derive(Clone)]
pub struct AcpClient {
  transport: AcpTransport,
}

impl AcpClient {
  /// 挂载到受管子进程并构建 ACP 客户端。
  pub fn attach(
    process: &mut ManagedProcess,
    event_tx: mpsc::Sender<AcpEvent>,
  ) -> Result<Self, AcpError> {
    let transport = AcpTransport::attach(process, event_tx)?;
    Ok(Self { transport })
  }

  /// 执行 ACP `initialize` 协议握手（默认 20s 超时）。
  pub async fn initialize(&self) -> Result<InitializeResult, AcpError> {
    self.initialize_with_timeout(INITIALIZE_TIMEOUT).await
  }

  /// 带自定义超时的 `initialize` 协议握手（便于测试注入短超时）。
  pub async fn initialize_with_timeout(&self, timeout: Duration) -> Result<InitializeResult, AcpError> {
    let params = json!({
      "protocolVersion": 1,
      "clientCapabilities": {
        "fs": {
          "readTextFile": false,
          "writeTextFile": false
        },
        "terminal": false
      },
      "clientInfo": {
        "name": "agy-remote",
        "version": env!("CARGO_PKG_VERSION")
      }
    });
    let value = self.transport.request("initialize", params, timeout).await?;
    serde_json::from_value(value).map_err(AcpError::from)
  }

  /// 查询指定工作目录下的可加载历史会话列表（`session/list`）。
  pub async fn session_list(&self, cwd: &Path) -> Result<Vec<RemoteSessionSummary>, AcpError> {
    let params = json!({
      "cwd": cwd.to_string_lossy()
    });
    let value = self
      .transport
      .request("session/list", params, DEFAULT_RPC_TIMEOUT)
      .await?;
    let sessions = value
      .get("sessions")
      .cloned()
      .unwrap_or_else(|| Value::Array(Vec::new()));
    serde_json::from_value(sessions).map_err(AcpError::from)
  }

  /// 创建全新 ACP 会话（`session/new`）。
  pub async fn session_new(&self, cwd: &Path) -> Result<SessionInitResult, AcpError> {
    let params = json!({
      "cwd": cwd.to_string_lossy(),
      "mcpServers": []
    });
    let value = self
      .transport
      .request("session/new", params, DEFAULT_RPC_TIMEOUT)
      .await?;
    serde_json::from_value(value).map_err(AcpError::from)
  }

  /// 加载历史会话并触发完整历史事件回放（`session/load`）。
  pub async fn session_load(
    &self,
    session_id: &str,
    cwd: &Path,
  ) -> Result<SessionInitResult, AcpError> {
    let params = json!({
      "sessionId": session_id,
      "cwd": cwd.to_string_lossy(),
      "mcpServers": []
    });
    let value = self
      .transport
      .request("session/load", params, SESSION_LOAD_TIMEOUT)
      .await?;
    let mut result: SessionInitResult = serde_json::from_value(value)?;
    if result.session_id.is_empty() {
      result.session_id = session_id.to_string();
    }
    Ok(result)
  }

  /// 恢复已有会话上下文而不回放历史消息（`session/resume`）。
  pub async fn session_resume(
    &self,
    session_id: &str,
    cwd: &Path,
  ) -> Result<SessionInitResult, AcpError> {
    let params = json!({
      "sessionId": session_id,
      "cwd": cwd.to_string_lossy(),
      "mcpServers": []
    });
    let value = self
      .transport
      .request("session/resume", params, DEFAULT_RPC_TIMEOUT)
      .await?;
    let mut result: SessionInitResult = serde_json::from_value(value)?;
    if result.session_id.is_empty() {
      result.session_id = session_id.to_string();
    }
    Ok(result)
  }

  /// 从指定会话分叉出新会话（`session/fork`）。
  pub async fn session_fork(
    &self,
    session_id: &str,
    cwd: &Path,
  ) -> Result<SessionInitResult, AcpError> {
    let params = json!({
      "sessionId": session_id,
      "cwd": cwd.to_string_lossy(),
      "mcpServers": []
    });
    let value = self
      .transport
      .request("session/fork", params, DEFAULT_RPC_TIMEOUT)
      .await?;
    serde_json::from_value(value).map_err(AcpError::from)
  }

  /// 关闭指定会话（`session/close`，统一 10s 超时）。
  pub async fn session_close(&self, session_id: &str) -> Result<(), AcpError> {
    let params = json!({
      "sessionId": session_id
    });
    let _ = self
      .transport
      .request("session/close", params, SESSION_CLOSE_TIMEOUT)
      .await?;
    Ok(())
  }

  /// 非阻塞发起 `session/prompt` 请求，立即返回异步结果接收端。
  pub async fn start_prompt(
    &self,
    session_id: &str,
    prompt: Vec<PromptBlock>,
  ) -> Result<oneshot::Receiver<Result<PromptResult, AcpError>>, AcpError> {
    let params = json!({
      "sessionId": session_id,
      "prompt": prompt
    });
    let raw_rx = self
      .transport
      .request_deferred("session/prompt", params)
      .await?;
    let (tx, rx) = oneshot::channel();
    tokio::spawn(async move {
      let parsed = match raw_rx.await {
        // --- 解析 PromptResult ---
        Ok(Ok(val)) => serde_json::from_value::<PromptResult>(val).map_err(AcpError::from),
        // --- 透传协议或传输错误 ---
        Ok(Err(err)) => Err(err),
        // --- 通道关闭 ---
        Err(_) => Err(AcpError::TransportClosed),
      };
      let _ = tx.send(parsed);
    });
    Ok(rx)
  }

  /// 发送 `session/cancel` 通知中断当前运行任务。
  pub async fn cancel(&self, session_id: &str) -> Result<(), AcpError> {
    self
      .transport
      .notify("session/cancel", json!({ "sessionId": session_id }))
      .await
  }

  /// 切换会话权限模式（`session/set_mode`，15s 超时）。
  pub async fn set_mode(&self, session_id: &str, mode_id: &str) -> Result<(), AcpError> {
    let params = json!({
      "sessionId": session_id,
      "modeId": mode_id
    });
    let _ = self
      .transport
      .request("session/set_mode", params, CONFIG_RPC_TIMEOUT)
      .await?;
    Ok(())
  }

  /// 切换会话模型（`session/set_model`，15s 超时）。
  pub async fn set_model(&self, session_id: &str, model_id: &str) -> Result<(), AcpError> {
    let params = json!({
      "sessionId": session_id,
      "modelId": model_id
    });
    let _ = self
      .transport
      .request("session/set_model", params, CONFIG_RPC_TIMEOUT)
      .await?;
    Ok(())
  }

  /// 切换会话配置项（`model` / `thought_level` / `mode`，默认 15s 超时）。
  pub async fn set_config_option(
    &self,
    session_id: &str,
    config_id: &str,
    value: &str,
  ) -> Result<Vec<ConfigOption>, AcpError> {
    self
      .set_config_option_with_timeout(session_id, config_id, value, CONFIG_RPC_TIMEOUT)
      .await
  }

  /// 带自定义超时的 `session/set_config_option`（便于测试注入短超时）。
  pub async fn set_config_option_with_timeout(
    &self,
    session_id: &str,
    config_id: &str,
    value: &str,
    timeout: Duration,
  ) -> Result<Vec<ConfigOption>, AcpError> {
    let params = json!({
      "sessionId": session_id,
      "configId": config_id,
      "value": value
    });
    let res = self
      .transport
      .request("session/set_config_option", params, timeout)
      .await?;
    let options = res
      .get("configOptions")
      .cloned()
      .unwrap_or_else(|| Value::Array(Vec::new()));
    serde_json::from_value(options).map_err(AcpError::from)
  }

  /// 回复 Agent 发起的 `session/request_permission` 反向请求。
  pub async fn respond_permission(
    &self,
    id: JsonRpcId,
    option_id: &str,
  ) -> Result<(), AcpError> {
    let result = json!({
      "outcome": {
        "outcome": "selected",
        "optionId": option_id
      }
    });
    self.transport.respond(id, result).await
  }
}
