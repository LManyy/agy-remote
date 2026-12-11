//! 健康检查端点 `GET /api/v1/health`。

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use serde::Serialize;

use crate::state::{AppState, ServiceState};

/// 健康检查响应体。
#[derive(Debug, Serialize)]
pub struct HealthResponse {
  /// 服务基础存储与进程是否正常。
  pub ok: bool,
  /// 当前服务生命周期状态。
  pub service_state: ServiceState,
  /// 本次启动构建标识。
  pub build_id: String,
  /// 本机 `agy` CLI 版本号。
  pub agy_version: String,
  /// 当前活跃会话数量。
  pub active_sessions: usize,
  /// 是否配置 TTS 上游。
  pub tts_enabled: bool,
  /// 是否启用本地翻译。
  pub translate_enabled: bool,
}

/// 返回服务健康状态、生命周期态与活跃会话数。
pub async fn health_handler(State(state): State<Arc<AppState>>) -> Json<HealthResponse> {
  let db_ok = state.storage.health_check().is_ok();
  let active_sessions = state.sessions.active_count().await;

  Json(HealthResponse {
    ok: db_ok,
    service_state: state.service_state(),
    build_id: state.build_id.clone(),
    agy_version: state.agy_version.clone(),
    active_sessions,
    tts_enabled: state.tts.is_enabled(),
    translate_enabled: state.translate.is_enabled(),
  })
}
