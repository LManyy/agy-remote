//! 系统快照、项目分组、产物/图片只读预览、设置/日志运维与 P4/P5 兼容占位端点。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use agy_ext::ExtensionError;
use axum::extract::{Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::state::AppState;
use crate::ws::WsEvent;

/// `/api/v1/snapshot` 查询参数。
#[derive(Debug, Deserialize)]
pub struct SnapshotQuery {
  pub session_id: Option<String>,
  pub conversation_id: Option<String>,
  pub limit: Option<usize>,
}

/// `/api/v1/artifacts` 与 `/api/v1/media/image` 查询参数。
#[derive(Debug, Deserialize)]
pub struct FilePathQuery {
  pub path: PathBuf,
  pub session_id: Option<String>,
}

/// `/api/v1/quota` 查询参数。
#[derive(Debug, Deserialize)]
pub struct QuotaQuery {
  /// 传入 `1` / `true` 时忽略 60s 缓存强制刷新。
  pub refresh: Option<String>,
}
/// `/api/v1/errors` 与 `/api/v1/logs/tail` 查询参数。
#[derive(Debug, Deserialize)]
pub struct LogsQuery {
  pub level: Option<String>,
  pub limit: Option<usize>,
}

/// 全量状态快照（`GET /api/v1/snapshot`）。
pub async fn snapshot_handler(
  State(state): State<Arc<AppState>>,
  Query(query): Query<SnapshotQuery>,
) -> Response {
  let limit = query.limit.unwrap_or(5).clamp(1, 200);
  let target_sid = query.session_id.or(query.conversation_id);
  let runtime_views = state.sessions.list_runtime_views().await;
  let stored_sessions = state.storage.list_sessions().unwrap_or_default();
  let approvals = state.storage.list_pending_approvals().unwrap_or_default();
  let unread_errors = state.storage.unread_error_count().unwrap_or(0);
  let settings_val: Value = state
    .storage
    .get_setting("global")
    .ok()
    .flatten()
    .and_then(|s| serde_json::from_str(&s).ok())
    .unwrap_or_else(|| json!({}));

  let active_sid = target_sid.or_else(|| {
    runtime_views
      .first()
      .map(|v| v.session_id.clone())
      .or_else(|| stored_sessions.first().map(|s| s.session_id.clone()))
  });

  let (turns, total, has_more) = if let Some(sid) = &active_sid {
    let total = state.storage.count_turns(sid).unwrap_or(0);
    let turns = state.storage.list_turns(sid, limit, None).unwrap_or_default();
    let has_more = (turns.len() as i64) < total;
    (turns, total, has_more)
  } else {
    (Vec::new(), 0, false)
  };

  let mut swarm_statuses = serde_json::Map::new();
  for sid in runtime_views
    .iter()
    .map(|v| v.session_id.as_str())
    .chain(stored_sessions.iter().map(|s| s.session_id.as_str()))
  {
    if !swarm_statuses.contains_key(sid)
      && let Some(payload) = state.extension.read_swarm_status(sid)
    {
      swarm_statuses.insert(sid.to_string(), payload);
    }
  }

  (
    StatusCode::OK,
    Json(json!({
      "service_state": state.service_state(),
      "build_id": state.build_id,
      "agy_version": state.agy_version,
      "sessions": runtime_views,
      "stored_sessions": stored_sessions,
      "session_id": active_sid,
      "turns": turns,
      "has_more": has_more,
      "total": total,
      "approvals": approvals,
      "settings": settings_val,
      "unread_error_count": unread_errors,
      "swarm_statuses": swarm_statuses,
    })),
  )
    .into_response()
}

/// 按项目分组的历史会话列表（`GET /api/v1/projects`）。
pub async fn list_projects_handler(State(state): State<Arc<AppState>>) -> Response {
  match state.extension.list_projects() {
    // --- 读取成功 ---
    Ok(projects) => (StatusCode::OK, Json(json!({ "projects": projects }))).into_response(),
    // --- 读取失败 ---
    Err(err) => (
      StatusCode::INTERNAL_SERVER_ERROR,
      Json(json!({ "error": err.to_string() })),
    )
      .into_response(),
  }
}

/// 产物 Markdown 文档只读预览（`GET /api/v1/artifacts`）。
pub async fn read_artifact_handler(
  State(state): State<Arc<AppState>>,
  Query(query): Query<FilePathQuery>,
) -> Response {
  let session_cwd = resolve_session_cwd(&state, query.session_id.as_deref());
  match state
    .extension
    .read_artifact(&query.path, session_cwd.as_deref())
  {
    // --- 读取成功 ---
    Ok(markdown) => {
      let name = query
        .path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("artifact.md")
        .to_string();
      (
        StatusCode::OK,
        Json(json!({
          "name": name,
          "path": query.path,
          "markdown": markdown,
        })),
      )
        .into_response()
    }
    // --- 路径越界 ---
    Err(ExtensionError::Forbidden(msg)) => (
      StatusCode::FORBIDDEN,
      Json(json!({ "error": msg })),
    )
      .into_response(),
    // --- 文件不存在 ---
    Err(ExtensionError::NotFound(msg)) => (
      StatusCode::NOT_FOUND,
      Json(json!({ "error": msg })),
    )
      .into_response(),
    // --- 体积超限 ---
    Err(ExtensionError::TooLarge(sz)) => (
      StatusCode::PAYLOAD_TOO_LARGE,
      Json(json!({ "error": format!("artifact exceeds size limit: {sz}") })),
    )
      .into_response(),
    // --- 其他错误 ---
    Err(err) => (
      StatusCode::INTERNAL_SERVER_ERROR,
      Json(json!({ "error": err.to_string() })),
    )
      .into_response(),
  }
}

/// 白名单校验后的只读图片代理（`GET /api/v1/media/image`）。
pub async fn read_media_image_handler(
  State(state): State<Arc<AppState>>,
  Query(query): Query<FilePathQuery>,
) -> Response {
  let session_cwd = resolve_session_cwd(&state, query.session_id.as_deref());
  let uploads_dir = state.config.uploads_dir();
  let canonical = match state.extension.validate_media_path(
    &query.path,
    session_cwd.as_deref(),
    Some(uploads_dir.as_path()),
  ) {
    // --- 校验通过 ---
    Ok(p) => p,
    // --- 路径越界 ---
    Err(ExtensionError::Forbidden(msg)) => {
      return (StatusCode::FORBIDDEN, Json(json!({ "error": msg }))).into_response();
    }
    // --- 不存在 ---
    Err(ExtensionError::NotFound(msg)) => {
      return (StatusCode::NOT_FOUND, Json(json!({ "error": msg }))).into_response();
    }
    // --- 其他错误 ---
    Err(err) => {
      return (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({ "error": err.to_string() })),
      )
        .into_response();
    }
  };

  // R5: 单图文件体积上限校验（10 MiB），防止超大文件导致内存激增。
  const MAX_IMAGE_BYTES: u64 = 10 * 1024 * 1024;
  if let Ok(meta) = fs::metadata(&canonical)
    && meta.len() > MAX_IMAGE_BYTES
  {
    return (
      StatusCode::PAYLOAD_TOO_LARGE,
      Json(json!({ "error": "image_too_large" })),
    )
      .into_response();
  }

  let Ok(bytes) = fs::read(&canonical) else {
    return (StatusCode::NOT_FOUND, Json(json!({ "error": "image not readable" }))).into_response();
  };
  let mime = guess_image_mime(&canonical);
  let mut resp = (StatusCode::OK, bytes).into_response();
  if let Ok(val) = HeaderValue::from_str(mime) {
    resp.headers_mut().insert(header::CONTENT_TYPE, val);
  }
  // 浏览器缓存图片 3 天（259200 秒）后自动淘汰。
  resp.headers_mut().insert(
    header::CACHE_CONTROL,
    HeaderValue::from_static("private, max-age=259200"),
  );
  resp
}

/// 读取全局设置（`GET /api/v1/settings`）。
pub async fn get_settings_handler(State(state): State<Arc<AppState>>) -> Response {
  let val: Value = state
    .storage
    .get_setting("global")
    .ok()
    .flatten()
    .and_then(|s| serde_json::from_str(&s).ok())
    .unwrap_or_else(|| json!({}));
  (StatusCode::OK, Json(val)).into_response()
}

/// 更新全局设置（`PATCH /api/v1/settings`）。
pub async fn patch_settings_handler(
  State(state): State<Arc<AppState>>,
  Json(patch): Json<Value>,
) -> Response {
  let mut current: Value = state
    .storage
    .get_setting("global")
    .ok()
    .flatten()
    .and_then(|s| serde_json::from_str(&s).ok())
    .unwrap_or_else(|| json!({}));

  if let (Some(dst), Some(src)) = (current.as_object_mut(), patch.as_object()) {
    for (k, v) in src {
      dst.insert(k.clone(), v.clone());
    }
  } else {
    current = patch;
  }

  let serialized = serde_json::to_string(&current).unwrap_or_else(|_| "{}".to_string());
  if let Err(err) = state.storage.set_setting("global", &serialized) {
    return (
      StatusCode::INTERNAL_SERVER_ERROR,
      Json(json!({ "error": err.to_string() })),
    )
      .into_response();
  }
  state.ws_hub.broadcast(WsEvent::SettingsUpdated(current.clone()));
  (StatusCode::OK, Json(current)).into_response()
}

/// 查询 `warn`/`error` 日志（`GET /api/v1/errors`）。
pub async fn list_errors_handler(
  State(state): State<Arc<AppState>>,
  Query(query): Query<LogsQuery>,
) -> Response {
  let limit = query.limit.unwrap_or(100);
  let levels: Vec<&str> = match query.level.as_deref() {
    // --- 指定级别 ---
    Some(lvl) if !lvl.is_empty() => vec![lvl],
    // --- 默认仅查 error ---
    _ => vec!["error"],
  };
  let items = state
    .storage
    .list_service_logs(Some(&levels), limit)
    .unwrap_or_default();
  let unread_count = state.storage.unread_error_count().unwrap_or(0);
  (
    StatusCode::OK,
    Json(json!({ "errors": items, "unread_count": unread_count })),
  )
    .into_response()
}

/// 清空 `warn`/`error` 日志（`DELETE /api/v1/errors`）。
pub async fn clear_errors_handler(State(state): State<Arc<AppState>>) -> Response {
  let _ = state.storage.clear_errors();
  state
    .ws_hub
    .broadcast(WsEvent::ErrorLogsUpdated { unread_count: 0 });
  (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
}

/// 标记全部未读错误为已读（`POST /api/v1/errors/ack`）。
pub async fn ack_errors_handler(State(state): State<Arc<AppState>>) -> Response {
  let _ = state.storage.ack_errors();
  state
    .ws_hub
    .broadcast(WsEvent::ErrorLogsUpdated { unread_count: 0 });
  (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
}

/// 尾部读取全量服务日志（`GET /api/v1/logs/tail`）。
pub async fn tail_logs_handler(
  State(state): State<Arc<AppState>>,
  Query(query): Query<LogsQuery>,
) -> Response {
  let limit = query.limit.unwrap_or(100);
  let items = state.storage.list_service_logs(None, limit).unwrap_or_default();
  let lines: Vec<String> = items
    .into_iter()
    .rev()
    .map(|e| format!("{} [{}] {}: {}", e.created_at, e.level.to_uppercase(), e.target, e.message))
    .collect();
  (StatusCode::OK, Json(json!({ "lines": lines }))).into_response()
}

/// 返回响应后触发既有两级优雅退出，由 systemd 用户服务重新启动进程。
/// 仅允许在所有活跃会话均空闲时发起，否则返回 409 Conflict。
pub async fn restart_service_handler(State(state): State<Arc<AppState>>) -> Response {
  if let Err(response) = super::ensure_accepting_new_work(&state) { return response; }
  let runtime_views = state.sessions.list_runtime_views().await;
  let busy_ids: Vec<String> = runtime_views
    .iter()
    .filter(|view| {
      matches!(
        view.run_state,
        crate::session::SessionRunState::Initializing
          | crate::session::SessionRunState::Running
          | crate::session::SessionRunState::WaitingApproval
      ) || view.active_tasks > 0
    })
    .map(|view| view.session_id.clone())
    .collect();
  if !busy_ids.is_empty() {
    tracing::warn!(
      busy_count = busy_ids.len(),
      busy_sessions = ?busy_ids,
      "rejected remote service restart because active sessions are busy"
    );
    return (
      StatusCode::CONFLICT,
      Json(json!({
        "error": format!("当前有 {} 个活跃会话正在运行或等待审批，请等待全部空闲后再重启服务", busy_ids.len()),
        "busy_sessions": busy_ids,
      })),
    )
      .into_response();
  }
  tracing::warn!("received remote service restart request, scheduling graceful shutdown");
  tokio::spawn(async move {
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    state.shutdown_token.cancel();
  });
  (StatusCode::ACCEPTED, Json(json!({ "ok": true, "status": "restarting" }))).into_response()
}

// --- P5 账号配额端点 ---

/// 获取账号 5h / 7d 配额快照（`GET /api/v1/quota`）。
pub async fn quota_handler(
  State(state): State<Arc<AppState>>,
  Query(query): Query<QuotaQuery>,
) -> Response {
  let force_refresh = query
    .refresh
    .as_deref()
    .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
  let outcome = state.quota.get_quota(force_refresh).await;
  let quota_val = outcome
    .quota
    .and_then(|q| serde_json::to_value(q).ok())
    .unwrap_or_else(|| json!({}));
  let mut body = json!({
    "quota": quota_val,
    "session_quotas": {},
    "stale": outcome.stale,
  });
  if let Some(err) = outcome.error {
    body["error"] = json!(err);
  }
  (StatusCode::OK, Json(body)).into_response()
}

fn resolve_session_cwd(state: &AppState, session_id: Option<&str>) -> Option<PathBuf> {
  let sid = session_id?;
  state
    .storage
    .get_session(sid)
    .ok()
    .flatten()
    .map(|s| PathBuf::from(s.cwd))
}

fn guess_image_mime(path: &Path) -> &'static str {
  match path
    .extension()
    .and_then(|e| e.to_str())
    .unwrap_or("")
    .to_ascii_lowercase()
    .as_str()
  {
    // --- PNG ---
    "png" => "image/png",
    // --- JPEG ---
    "jpg" | "jpeg" => "image/jpeg",
    // --- WebP ---
    "webp" => "image/webp",
    // --- GIF ---
    "gif" => "image/gif",
    // --- 默认二进制 ---
    _ => "application/octet-stream",
  }
}
