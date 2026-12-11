//! 全双工 NDJSON 传输层：顺序写协程、stdout 读协程、请求关联与反向请求分发。

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{Mutex, mpsc, oneshot};
use tracing::{debug, trace, warn};

use crate::error::AcpError;
use crate::event::AcpEvent;
use crate::process::ManagedProcess;
use crate::protocol::{JsonRpcFrame, JsonRpcId};
use crate::types::{
  AvailableCommand, ConfigOption, PermissionRequestParams, ToolCallUpdate,
};

/// 挂起请求的响应等待表类型别名。
type PendingMap = Arc<Mutex<HashMap<JsonRpcId, oneshot::Sender<Result<JsonRpcFrame, AcpError>>>>>;

/// 全双工 JSON-RPC 2.0 NDJSON 传输通道。
#[derive(Clone)]
pub struct AcpTransport {
  write_tx: mpsc::Sender<String>,
  pending: PendingMap,
  next_id: Arc<AtomicI64>,
}

impl AcpTransport {
  /// 挂载到受管子进程的 stdin/stdout 管道并启动全双工读写协程。
  pub fn attach(
    process: &mut ManagedProcess,
    event_tx: mpsc::Sender<AcpEvent>,
  ) -> Result<Self, AcpError> {
    let mut stdin = process.take_stdin().ok_or(AcpError::StdinClosed)?;
    let stdout = process
      .take_stdout()
      .ok_or_else(|| AcpError::Protocol("process stdout already taken".to_string()))?;

    let (write_tx, mut write_rx) = mpsc::channel::<String>(256);
    let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));

    // 独立 stdin 写协程：保证多并发请求顺序写行，不出现帧交错。
    tokio::spawn(async move {
      while let Some(line) = write_rx.recv().await {
        if stdin.write_all(line.as_bytes()).await.is_err()
          || stdin.write_all(b"\n").await.is_err()
          || stdin.flush().await.is_err()
        {
          break;
        }
      }
      // write_tx 全部释放后自动 drop(stdin) 发送 EOF。
    });

    // 独立 stdout 读协程：解析 NDJSON 帧并分流 Response / 反向 Request / Notification。
    let reader_pending = Arc::clone(&pending);
    let reader_write_tx = write_tx.clone();
    tokio::spawn(async move {
      let mut lines = BufReader::new(stdout).lines();
      while let Ok(Some(line)) = lines.next_line().await {
        let trimmed = line.trim();
        if trimmed.is_empty() {
          continue;
        }
        let frame: JsonRpcFrame = match serde_json::from_str(trimmed) {
          // --- 解析合法 JSON-RPC 帧 ---
          Ok(f) => f,
          // --- 非法 JSON 帧记录协议错误但不中断读取 ---
          Err(err) => {
            warn!(error = %err, raw = %trimmed, "failed to parse acp frame");
            let _ = event_tx
              .send(AcpEvent::ProtocolError {
                message: format!("invalid JSON-RPC frame: {err}"),
              })
              .await;
            continue;
          }
        };

        dispatch_inbound_frame(frame, &reader_pending, &reader_write_tx, &event_tx).await;
      }

      // 子进程 stdout 遇到 EOF：立即唤醒所有挂起请求返回 TransportClosed，防止永久悬空。
      let mut map = reader_pending.lock().await;
      for (_, waiter) in map.drain() {
        let _ = waiter.send(Err(AcpError::TransportClosed));
      }
    });

    Ok(Self {
      write_tx,
      pending,
      next_id: Arc::new(AtomicI64::new(1)),
    })
  }

  /// 发起 JSON-RPC 请求并等待响应（带超时保护，超时时自动清理 `pending` 条目）。
  pub async fn request(
    &self,
    method: &str,
    params: Value,
    timeout: Duration,
  ) -> Result<Value, AcpError> {
    let started = Instant::now();
    let (id, rx) = self.send_request_raw(method, params).await?;
    let frame = match tokio::time::timeout(timeout, rx).await {
      // --- 超时前收到响应 ---
      Ok(Ok(Ok(f))) => {
        debug!(
          rpc_id = ?id,
          method = %method,
          elapsed_ms = started.elapsed().as_millis() as u64,
          has_error = f.error.is_some(),
          "acp rpc completed"
        );
        f
      }
      // --- 底层传输错误 ---
      Ok(Ok(Err(err))) => {
        warn!(
          rpc_id = ?id,
          method = %method,
          elapsed_ms = started.elapsed().as_millis() as u64,
          error = %err,
          "acp rpc transport error"
        );
        return Err(err);
      }
      // --- 通道关闭 ---
      Ok(Err(_)) => {
        warn!(
          rpc_id = ?id,
          method = %method,
          elapsed_ms = started.elapsed().as_millis() as u64,
          "acp rpc waiter dropped"
        );
        return Err(AcpError::TransportClosed);
      }
      // --- 等待响应超时，清理挂起表 ---
      Err(_) => {
        self.pending.lock().await.remove(&id);
        warn!(
          rpc_id = ?id,
          method = %method,
          timeout_ms = timeout.as_millis() as u64,
          "acp rpc timed out"
        );
        return Err(AcpError::Timeout(method.to_string()));
      }
    };

    extract_response_result(frame)
  }

  /// 发起长耗时 JSON-RPC 请求并立即返回异步接收端（供 `session/prompt` 非阻塞使用）。
  pub async fn request_deferred(
    &self,
    method: &str,
    params: Value,
  ) -> Result<oneshot::Receiver<Result<Value, AcpError>>, AcpError> {
    let (_id, raw_rx) = self.send_request_raw(method, params).await?;
    let (tx, rx) = oneshot::channel();
    tokio::spawn(async move {
      let mapped = match raw_rx.await {
        // --- 收到响应帧 ---
        Ok(Ok(frame)) => extract_response_result(frame),
        // --- 底层传输错误 ---
        Ok(Err(err)) => Err(err),
        // --- 通道关闭 ---
        Err(_) => Err(AcpError::TransportClosed),
      };
      let _ = tx.send(mapped);
    });
    Ok(rx)
  }

  /// 发送 JSON-RPC 通知帧（无响应）。
  pub async fn notify(&self, method: &str, params: Value) -> Result<(), AcpError> {
    debug!(
      method = %method,
      params = %truncate_json_preview(&params, 160),
      "acp tx notification"
    );
    let frame = JsonRpcFrame::notification(method, params);
    let line = serde_json::to_string(&frame)?;
    self
      .write_tx
      .send(line)
      .await
      .map_err(|_| AcpError::StdinClosed)
  }

  /// 回复 Agent 发起的反向请求（原样保留 `JsonRpcId` 类型）。
  pub async fn respond(&self, id: JsonRpcId, result: Value) -> Result<(), AcpError> {
    debug!(
      rpc_id = ?id,
      result = %truncate_json_preview(&result, 160),
      "acp tx reverse response"
    );
    let frame = JsonRpcFrame {
      jsonrpc: "2.0".to_string(),
      id: Some(id),
      method: None,
      params: None,
      result: Some(result),
      error: None,
    };
    let line = serde_json::to_string(&frame)?;
    self
      .write_tx
      .send(line)
      .await
      .map_err(|_| AcpError::StdinClosed)
  }

  async fn send_request_raw(
    &self,
    method: &str,
    params: Value,
  ) -> Result<(JsonRpcId, oneshot::Receiver<Result<JsonRpcFrame, AcpError>>), AcpError> {
    let id = JsonRpcId::Number(self.next_id.fetch_add(1, Ordering::Relaxed));
    debug!(
      rpc_id = ?id,
      method = %method,
      params = %truncate_json_preview(&params, 160),
      "acp tx request"
    );
    let frame = JsonRpcFrame::request(id.clone(), method, params);
    let line = serde_json::to_string(&frame)?;

    let (tx, rx) = oneshot::channel();
    self.pending.lock().await.insert(id.clone(), tx);

    if self.write_tx.send(line).await.is_err() {
      self.pending.lock().await.remove(&id);
      return Err(AcpError::StdinClosed);
    }

    Ok((id, rx))
  }
}

fn extract_response_result(frame: JsonRpcFrame) -> Result<Value, AcpError> {
  if let Some(err) = frame.error {
    return Err(AcpError::JsonRpc {
      code: err.code,
      message: err.message,
      data: err.data,
    });
  }
  Ok(frame.result.unwrap_or(Value::Null))
}

async fn dispatch_inbound_frame(
  frame: JsonRpcFrame,
  pending: &PendingMap,
  write_tx: &mpsc::Sender<String>,
  event_tx: &mpsc::Sender<AcpEvent>,
) {
  match (&frame.id, &frame.method) {
    // --- 响应帧分发 ---
    (Some(id), None) => {
      debug!(rpc_id = ?id, has_error = frame.error.is_some(), "acp rx response");
      if let Some(waiter) = pending.lock().await.remove(id) {
        let _ = waiter.send(Ok(frame));
      } else {
        debug!(rpc_id = ?id, "received response for unknown request id");
      }
    }
    // --- Agent 反向请求分发 ---
    (Some(id), Some(method)) => {
      debug!(rpc_id = ?id, method = %method, "acp rx reverse request");
      handle_reverse_request(id.clone(), method, frame.params.unwrap_or(Value::Null), write_tx, event_tx).await;
    }
    // --- 服务端通知分发 ---
    (None, Some(method)) => {
      trace!(method = %method, "acp rx notification");
      handle_notification(method, frame.params.unwrap_or(Value::Null), event_tx).await;
    }
    // --- 无效空帧忽略 ---
    (None, None) => {
      warn!("received json-rpc frame with neither id nor method");
    }
  }
}

async fn handle_reverse_request(
  id: JsonRpcId,
  method: &str,
  params: Value,
  write_tx: &mpsc::Sender<String>,
  event_tx: &mpsc::Sender<AcpEvent>,
) {
  if method == "session/request_permission" {
    match serde_json::from_value::<PermissionRequestParams>(params) {
      // --- 合法权限审批请求 ---
      Ok(req) => {
        let _ = event_tx
          .send(AcpEvent::ApprovalRequested {
            request_id: id,
            tool_call: req.tool_call,
            options: req.options,
          })
          .await;
      }
      // --- 权限审批参数解析失败 ---
      Err(err) => {
        warn!(error = %err, "invalid session/request_permission params");
        send_error_response(write_tx, id, -32602, format!("Invalid params: {err}")).await;
      }
    }
    return;
  }

  // 未知反向请求立即返回标准 -32601，防止 Agent 永久阻塞等待响应。
  warn!(method = %method, id = ?id, "unsupported reverse request from agent");
  send_error_response(write_tx, id, -32601, format!("Method not found: {method}")).await;
}

async fn send_error_response(
  write_tx: &mpsc::Sender<String>,
  id: JsonRpcId,
  code: i64,
  message: String,
) {
  let err_frame = json!({
    "jsonrpc": "2.0",
    "id": id,
    "error": {
      "code": code,
      "message": message,
    }
  });
  if let Ok(line) = serde_json::to_string(&err_frame) {
    let _ = write_tx.send(line).await;
  }
}

async fn handle_notification(
  method: &str,
  params: Value,
  event_tx: &mpsc::Sender<AcpEvent>,
) {
  if method != "session/update" {
    let _ = event_tx
      .send(AcpEvent::RawNotification {
        method: method.to_string(),
        params,
      })
      .await;
    return;
  }

  let Some(update) = params.get("update") else {
    return;
  };
  let kind = update
    .get("sessionUpdate")
    .and_then(Value::as_str)
    .unwrap_or_default();

  let event = match kind {
    // --- 用户历史消息块 ---
    "user_message_chunk" => AcpEvent::UserMessageChunk {
      text: extract_chunk_text(update),
    },
    // --- 模型思考摘要增量块 ---
    "agent_thought_chunk" => AcpEvent::AgentThoughtChunk {
      text: extract_chunk_text(update),
      message_id: update
        .get("messageId")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned),
    },
    // --- 模型正文回复增量块 ---
    "agent_message_chunk" => AcpEvent::AgentMessageChunk {
      text: extract_chunk_text(update),
    },
    // --- 工具调用与状态更新 ---
    "tool_call" | "tool_call_update" => {
      match serde_json::from_value::<ToolCallUpdate>(update.clone()) {
        // --- 解析成功 ---
        Ok(tool_call) => AcpEvent::ToolCallUpdated { tool_call },
        // --- 解析失败透传 ---
        Err(err) => AcpEvent::ProtocolError {
          message: format!("invalid tool_call update: {err}"),
        },
      }
    }
    // --- 可用斜杠命令更新 ---
    "available_commands_update" => {
      let commands = update
        .get("availableCommands")
        .cloned()
        .and_then(|v| serde_json::from_value::<Vec<AvailableCommand>>(v).ok())
        .unwrap_or_default();
      AcpEvent::AvailableCommandsUpdated { commands }
    }
    // --- 上下文窗口用量更新 ---
    "usage_update" => AcpEvent::UsageUpdated {
      used: update.get("used").and_then(Value::as_u64).unwrap_or(0),
      size: update.get("size").and_then(Value::as_u64).unwrap_or(0),
    },
    // --- 会话标题等元信息更新 ---
    "session_info_update" => AcpEvent::SessionInfoUpdated {
      title: update
        .get("title")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned),
    },
    // --- 当前模式更新 ---
    "current_mode_update" => AcpEvent::CurrentModeUpdated {
      mode_id: update
        .get("currentModeId")
        .or_else(|| update.get("modeId"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string(),
    },
    // --- 动态配置项更新 ---
    "config_option_update" => {
      let config_options = update
        .get("configOptions")
        .cloned()
        .and_then(|v| serde_json::from_value::<Vec<ConfigOption>>(v).ok())
        .unwrap_or_default();
      AcpEvent::ConfigOptionsUpdated { config_options }
    }
    // --- 其余未识别 sessionUpdate 透传 ---
    _ => AcpEvent::RawNotification {
      method: method.to_string(),
      params,
    },
  };

  let _ = event_tx.send(event).await;
}

fn extract_chunk_text(update: &Value) -> String {
  if let Some(text) = update
    .get("content")
    .and_then(|c| c.get("text"))
    .and_then(Value::as_str)
  {
    return text.to_string();
  }
  update
    .get("text")
    .and_then(Value::as_str)
    .unwrap_or_default()
    .to_string()
}

fn truncate_json_preview(val: &Value, max_chars: usize) -> String {
  let raw = val.to_string();
  let count = raw.chars().count();
  if count <= max_chars {
    return raw;
  }
  let head: String = raw.chars().take(max_chars).collect();
  format!("{head}...(len={count})")
}
