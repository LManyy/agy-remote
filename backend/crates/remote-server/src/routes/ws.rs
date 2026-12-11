//! WebSocket 升级入口 `GET /ws`：文本心跳 `"ping"` -> `"pong"`、慢客户端隔离与停机主动关闭。

use std::sync::Arc;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::response::IntoResponse;
use futures_util::{SinkExt, StreamExt};
use tokio::sync::broadcast;
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::state::AppState;

/// 升级 HTTP 请求为 WebSocket 长连接。
pub async fn ws_upgrade_handler(
  ws: WebSocketUpgrade,
  State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
  ws.on_upgrade(move |socket| handle_ws_connection(socket, state))
}

async fn handle_ws_connection(socket: WebSocket, state: Arc<AppState>) {
  let conn_id = Uuid::new_v4();
  let mut rx = state.ws_hub.subscribe();
  let http_shutdown = state.http_shutdown_token.clone();
  let (mut sender, mut receiver) = socket.split();

  info!(
    %conn_id,
    subscribers = state.ws_hub.subscriber_count(),
    "websocket client connected"
  );

  loop {
    tokio::select! {
      biased;

      // --- 服务端最终停机关闭入口 ---
      _ = http_shutdown.cancelled() => {
        debug!(%conn_id, "closing websocket connection on server shutdown");
        let _ = sender.send(Message::Close(None)).await;
        break;
      }

      // --- 客户端入站消息入口 ---
      incoming = receiver.next() => {
        match incoming {
          // --- 文本心跳响应 ---
          Some(Ok(Message::Text(text))) => {
            if text.as_str() == "ping"
              && sender.send(Message::Text("pong".into())).await.is_err()
            {
              break;
            }
          }
          // --- 协议级 Ping 响应 ---
          Some(Ok(Message::Ping(payload))) => {
            if sender.send(Message::Pong(payload)).await.is_err() {
              break;
            }
          }
          // --- 客户端主动关闭或连接异常 ---
          Some(Ok(Message::Close(_))) | Some(Err(_)) | None => {
            break;
          }
          // --- 其余帧忽略 ---
          Some(Ok(_)) => {}
        }
      }

      // --- 服务端广播事件入口 ---
      broadcast_msg = rx.recv() => {
        match broadcast_msg {
          // --- 推送增量事件 ---
          Ok(envelope) => {
            if let Ok(payload) = serde_json::to_string(&envelope)
              && sender.send(Message::Text(payload.into())).await.is_err()
            {
              break;
            }
          }
          // --- 慢客户端滞后跳过，绝不阻塞发送端 ---
          Err(broadcast::error::RecvError::Lagged(skipped)) => {
            warn!(%conn_id, skipped, "websocket client lagged, skipping missed frames");
          }
          // --- 广播中心已关闭 ---
          Err(broadcast::error::RecvError::Closed) => {
            break;
          }
        }
      }
    }
  }

  debug!(%conn_id, "websocket client disconnected");
}
