//! Axum 路由装配、安全中间件挂载与静态资源托管。

pub mod approvals;
pub mod health;
pub mod qa;
pub mod sessions;
pub mod system;
pub mod ws;
pub mod tts;
pub mod translate;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post, put};
use axum::{Json, Router, middleware};
use serde_json::json;
use tower_http::limit::RequestBodyLimitLayer;
use tower_http::services::ServeDir;
use tracing::{debug, error, info, warn};

/// HTTP 请求关联 ID 生成器。
static NEXT_HTTP_REQ_ID: AtomicU64 = AtomicU64::new(1);

use crate::security::ip_allowlist_middleware;
use crate::session::CommandError;
use crate::state::{AppState, ServiceState};

/// 校验服务是否允许接纳新任务或新建会话；非 `Running` 态返回 `503 service_draining`。
pub fn ensure_accepting_new_work(state: &AppState) -> Result<(), Response> {
  if state.service_state() != ServiceState::Running {
    return Err((
      StatusCode::SERVICE_UNAVAILABLE,
      Json(json!({ "error": "service_draining" })),
    )
      .into_response());
  }
  Ok(())
}

/// 将领域命令错误统一映射为 HTTP 响应。
pub fn command_error_to_response(err: CommandError) -> Response {
  match err {
    // --- 服务停机排空中 ---
    CommandError::ServiceDraining => (
      StatusCode::SERVICE_UNAVAILABLE,
      Json(json!({ "error": "service_draining" })),
    )
      .into_response(),
    // --- 状态或请求 ID 冲突 ---
    CommandError::Conflict(msg) => (
      StatusCode::CONFLICT,
      Json(json!({ "error": msg })),
    )
      .into_response(),
    // --- 参数非法 ---
    CommandError::BadRequest(msg) => (
      StatusCode::BAD_REQUEST,
      Json(json!({ "error": msg })),
    )
      .into_response(),
    // --- 内部错误 ---
    CommandError::Internal(msg) => (
      StatusCode::INTERNAL_SERVER_ERROR,
      Json(json!({ "error": msg })),
    )
      .into_response(),
  }
}

/// 构建完整 HTTP / WebSocket 路由表。
pub fn build_router(state: Arc<AppState>) -> Router {
  let mut router = Router::new()
    // --- 系统与扩展端点 ---
    .route("/api/v1/health", get(health::health_handler))
    .route("/api/v1/snapshot", get(system::snapshot_handler))
    .route("/api/v1/projects", get(system::list_projects_handler))
    .route("/api/v1/artifacts", get(system::read_artifact_handler))
    .route("/api/v1/media/image", get(system::read_media_image_handler))
    .route(
      "/api/v1/settings",
      get(system::get_settings_handler).patch(system::patch_settings_handler),
    )
    .route(
      "/api/v1/errors",
      get(system::list_errors_handler).delete(system::clear_errors_handler),
    )
    .route("/api/v1/errors/ack", post(system::ack_errors_handler))
    .route("/api/v1/logs/tail", get(system::tail_logs_handler))
    // --- P4 语音、翻译与远程重启端点 ---
    .route("/api/v1/tts/status", get(tts::status_handler))
    .route("/api/v1/tts/voices", get(tts::voices_handler))
    .route("/api/v1/tts/prepare", post(tts::prepare_handler))
    .route("/api/v1/tts/synthesize", post(tts::synthesize_handler))
    .route("/api/v1/translate/status", get(translate::status_handler))
    .route("/api/v1/translate/warmup", post(translate::warmup_handler))
    .route("/api/v1/translate", post(translate::translate_handler))
    .route("/api/v1/service/restart", post(system::restart_service_handler))
    // --- P5 账号配额端点 ---
    .route("/api/v1/quota", get(system::quota_handler))
    // --- 会话与轮次端点 ---
    .route("/api/v1/sessions", get(sessions::list_sessions_handler))
    .route("/api/v1/sessions/history", get(sessions::list_history_handler))
    .route("/api/v1/sessions/open", post(sessions::open_session_handler))
    .route("/api/v1/sessions/reorder", put(sessions::reorder_sessions_handler))
    .route(
      "/api/v1/sessions/{id}",
      patch(sessions::patch_session_handler).delete(sessions::delete_session_handler),
    )
    .route("/api/v1/sessions/{id}/prompt", post(sessions::send_prompt_handler))
    .route("/api/v1/sessions/{id}/cancel", post(sessions::cancel_session_handler))
    .route("/api/v1/sessions/{id}/mode", post(sessions::set_mode_handler))
    .route("/api/v1/sessions/{id}/config", post(sessions::set_config_handler))
    .route("/api/v1/sessions/{id}/restart", post(sessions::restart_session_handler))
    .route("/api/v1/sessions/{id}/undo", post(sessions::undo_session_handler))
    .route("/api/v1/sessions/{id}/stop", post(sessions::stop_session_handler))
    .route("/api/v1/sessions/{id}/close", post(sessions::close_session_handler))
    .route("/api/v1/sessions/{id}/qa", get(qa::get_qa_handler))
    .route("/api/v1/sessions/{id}/qa/sync", post(qa::sync_qa_handler))
    .route("/api/v1/sessions/{id}/qa/send", post(qa::send_qa_handler))
    .route("/api/v1/sessions/{id}/turns", get(sessions::list_turns_handler))
    .route(
      "/api/v1/sessions/{id}/upload-images",
      post(sessions::upload_images_handler),
    )
    .route("/api/v1/sessions/{id}/shell", post(sessions::run_shell_handler))
    // --- 权限审批与 WS 端点 ---
    .route("/api/v1/approvals", get(approvals::list_approvals_handler))
    .route(
      "/api/v1/approvals/{session_id}/respond",
      post(approvals::respond_approval_handler),
    )
    .route(
      "/api/v1/permissions",
      get(approvals::list_permissions_handler).delete(approvals::delete_permission_handler),
    )
    .route("/ws", get(ws::ws_upgrade_handler));

  let static_dir = &state.config.static_dir;
  if static_dir.is_dir() {
    info!(dir = %static_dir.display(), "serving frontend static assets");
    router = router.fallback_service(ServeDir::new(static_dir));
  } else {
    info!(
      dir = %static_dir.display(),
      "frontend static directory not found, skipping static asset mount"
    );
  }

  router
    .layer(middleware::from_fn(http_access_log_middleware))
    .layer(middleware::from_fn_with_state(
      Arc::clone(&state),
      ip_allowlist_middleware,
    ))
    .layer(RequestBodyLimitLayer::new(20 * 1024 * 1024))
    .with_state(state)
}

/// API 请求全路径成对日志中间件：入口与出口均记 DEBUG（带 req_id 可查挂起），写操作记 INFO，4xx 记 WARN，5xx 记 ERROR。
async fn http_access_log_middleware(req: Request, next: Next) -> Response {
  let method = req.method().clone();
  let path = req.uri().path().to_string();
  let query = req.uri().query().unwrap_or("").to_string();
  let is_api = path.starts_with("/api/");
  let req_id = if is_api {
    let id = NEXT_HTTP_REQ_ID.fetch_add(1, Ordering::Relaxed);
    debug!(
      req_id = id,
      method = %method,
      path = %path,
      query = %query,
      "http request start"
    );
    id
  } else {
    0
  };
  let started = Instant::now();

  let resp = next.run(req).await;
  if !is_api {
    return resp;
  }

  let status = resp.status().as_u16();
  let latency_ms = started.elapsed().as_millis() as u64;
  debug!(
    req_id = req_id,
    method = %method,
    path = %path,
    status = status,
    latency_ms = latency_ms,
    "http request end"
  );
  if status >= 500 {
    error!(
      req_id = req_id,
      method = %method,
      path = %path,
      status = status,
      latency_ms = latency_ms,
      "http api request server error"
    );
  } else if status >= 400 && status != 404 {
    warn!(
      req_id = req_id,
      method = %method,
      path = %path,
      status = status,
      latency_ms = latency_ms,
      "http api request rejected"
    );
  } else if method != Method::GET {
    info!(
      req_id = req_id,
      method = %method,
      path = %path,
      status = status,
      latency_ms = latency_ms,
      "http api write request completed"
    );
  }
  resp
}
