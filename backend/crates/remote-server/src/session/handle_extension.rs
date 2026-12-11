//! 扩展层只读元数据事件处理模块（`SessionActor::handle_extension_event`）。

use agy_ext::ExtensionEvent;
use serde_json::Value;

use crate::session::actor::SessionActor;
use crate::ws::WsEvent;

impl SessionActor {
  /// 处理来自 `AgentExtension` 的只读元数据事件并转发至 WebSocket 广播中心。
  pub(super) fn handle_extension_event(&self, event: ExtensionEvent) {
    match event {
      // --- 扩展层只读元数据广播 ---
      ExtensionEvent::MetadataUpdated {
        session_id,
        kind,
        payload,
      } => self.on_metadata_updated(session_id, kind, payload),
    }
  }

  fn on_metadata_updated(&self, session_id: String, kind: String, payload: Value) {
    self.ws_hub.broadcast(WsEvent::ExtensionMetadataUpdated {
      session_id,
      kind,
      payload,
    });
  }
}
