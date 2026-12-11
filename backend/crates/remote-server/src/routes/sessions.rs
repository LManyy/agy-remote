//! 会话管理、对话提问、配置切换与轮次历史 REST 端点。

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use acp_core::{PromptBlock, SessionLaunchOptions};
use agy_ext::tui::{TuiError, rename_conversation_via_tui, validate_rename_title};
use axum::extract::{Multipart, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::oneshot;
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::logging::truncate_log;

use crate::routes::{command_error_to_response, ensure_accepting_new_work};
use crate::session::{SessionCommand, SessionRunState, SessionRuntimeView};
use crate::shell::{execute_readonly_shell, validate_and_parse_shell_command};
use crate::state::AppState;
use crate::storage::SessionPatch;
use crate::ws::WsEvent;

/// ACP 模式下禁止透传的 TUI 本地斜杠命令清单（S7/S13 实测确认）。
const UNSUPPORTED_TUI_SLASH_COMMANDS: [&str; 3] = ["/help", "/usage", "/undo"];
/// 后端兜底允许的斜杠命令白名单（无动态命令表时的静态保底集合）。
const ALLOWED_SLASH_COMMANDS_FALLBACK: [&str; 6] = [
  "/compact",
  "/clear",
  "/cost",
  "/status",
  "/init",
  "/review",
];

/// 会话列表响应体。
#[derive(Debug, Serialize)]
pub struct SessionsResponse {
  /// 当前全部活跃会话只读视图。
  pub sessions: Vec<SessionRuntimeView>,
}

/// 历史会话查询参数。
#[derive(Debug, Deserialize)]
pub struct HistoryQuery {
  /// 目标项目目录（缺省取当前进程工作目录）。
  pub cwd: Option<PathBuf>,
}

/// 打开或新建会话请求体。
#[derive(Debug, Deserialize)]
pub struct OpenSessionRequest {
  /// 项目工作目录。
  pub cwd: PathBuf,
  /// 可选已有会话 ID（为空时调用 `session/new`）。
  pub session_id: Option<String>,
  /// 是否启用沙箱模式。
  #[serde(default)]
  pub sandbox: bool,
  /// 是否跳过工具权限审批。
  #[serde(default)]
  pub dangerously_skip_permissions: bool,
  /// 可选外部 ACP Agent 可执行程序路径。
  pub program: Option<String>,
  /// 可选 CLI `--agent <name>` 参数值。
  pub agent: Option<String>,
}

/// 图片附件输入结构。
#[derive(Debug, Deserialize, Serialize)]
pub struct PromptImageInput {
  /// Base64 编码图片数据。
  pub data: String,
  /// 图片 MIME 类型（如 `"image/png"`）。
  pub mime_type: String,
}

/// 发送提问请求体。
#[derive(Debug, Deserialize)]
pub struct SendPromptRequest {
  /// 用户输入文本。
  #[serde(default)]
  pub text: String,
  /// 可选输入类别标记（`"text"` / `"command"` / `"shell"`）。
  #[serde(default)]
  pub input_kind: Option<String>,
  /// 可选多模态图片列表。
  #[serde(default)]
  pub images: Vec<PromptImageInput>,
  /// 本轮是否向前端发送普通工具调用参数与 Diff 详情（默认 `false`，节省流量）。
  #[serde(default)]
  pub include_tool_details: bool,
}

/// 切换模式请求体。
#[derive(Debug, Deserialize)]
pub struct SetModeRequest {
  pub mode_id: String,
}

/// 切换配置项请求体。
#[derive(Debug, Deserialize)]
pub struct SetConfigRequest {
  pub config_id: String,
  pub value: String,
}

/// 平滑重启子进程请求体。
#[derive(Debug, Deserialize)]
pub struct RestartSessionRequest {
  #[serde(default)]
  pub sandbox: bool,
  #[serde(default)]
  pub dangerously_skip_permissions: bool,
}

/// 轮次历史分页查询参数。
#[derive(Debug, Deserialize)]
pub struct TurnsQuery {
  pub limit: Option<usize>,
  pub before_turn_index: Option<i64>,
}

/// 直读所有活跃会话的实时快照。
pub async fn list_sessions_handler(State(state): State<Arc<AppState>>) -> Json<SessionsResponse> {
  let sessions = state.sessions.list_runtime_views().await;
  Json(SessionsResponse { sessions })
}

/// 查询指定目录下的历史会话列表（`GET /api/v1/sessions/history`）。
pub async fn list_history_handler(
  State(state): State<Arc<AppState>>,
  Query(query): Query<HistoryQuery>,
) -> Response {
  let cwd = query
    .cwd
    .or_else(|| std::env::current_dir().ok())
    .unwrap_or_else(|| PathBuf::from("."));
  let grace = Duration::from_secs(state.config.process_stop_grace_secs);
  match state
    .sessions
    .list_history_sessions(&cwd, "agy", grace)
    .await
  {
    // --- 查询成功 ---
    Ok(sessions) => (StatusCode::OK, Json(json!({ "sessions": sessions }))).into_response(),
    // --- 查询失败 ---
    Err(err) => (
      StatusCode::INTERNAL_SERVER_ERROR,
      Json(json!({ "error": err.to_string() })),
    )
      .into_response(),
  }
}

/// 新建或打开历史会话（`POST /api/v1/sessions/open`）。
pub async fn open_session_handler(
  State(state): State<Arc<AppState>>,
  Json(req): Json<OpenSessionRequest>,
) -> Response {
  debug!(
    cwd = %req.cwd.display(),
    session_id = ?req.session_id,
    sandbox = req.sandbox,
    skip_permissions = req.dangerously_skip_permissions,
    "handler enter: open_session"
  );
  info!(
    cwd = %req.cwd.display(),
    session_id = ?req.session_id,
    sandbox = req.sandbox,
    skip_permissions = req.dangerously_skip_permissions,
    "opening acp session"
  );
  if let Err(resp) = ensure_accepting_new_work(&state) {
    return resp;
  }

  let options = SessionLaunchOptions {
    cwd: req.cwd,
    sandbox: req.sandbox,
    dangerously_skip_permissions: req.dangerously_skip_permissions,
    program: req.program,
    agent: req.agent,
  };
  let grace = Duration::from_secs(state.config.process_stop_grace_secs);
  match state
    .sessions
    .open_or_resume_session(options, req.session_id, "agy", grace)
    .await
  {
    // --- 打开成功 ---
    Ok(view) => (StatusCode::OK, Json(json!({ "session": view }))).into_response(),
    // --- Agent 侧已删除该会话（-32002） ---
    Err(err) if err.to_string().contains("session_not_found_in_agent") => (
      StatusCode::NOT_FOUND,
      Json(json!({ "error": "session_not_found_in_agent" })),
    )
      .into_response(),
    // --- 打开失败 ---
    Err(err) => (
      StatusCode::BAD_REQUEST,
      Json(json!({ "error": err.to_string() })),
    )
      .into_response(),
  }
}

/// 发送文本/图片消息或合法斜杠命令（`POST /api/v1/sessions/{id}/prompt`）。
pub async fn send_prompt_handler(
  State(state): State<Arc<AppState>>,
  Path(session_id): Path<String>,
  Json(req): Json<SendPromptRequest>,
) -> Response {
  debug!(
    session_id = %session_id,
    text = %truncate_log(&req.text, 160),
    images = req.images.len(),
    "handler enter: send_prompt"
  );
  if let Err(resp) = ensure_accepting_new_work(&state) {
    return resp;
  }
  let lock = state.sessions.session_lifecycle_lock(&session_id).await;
  let Ok(_lifecycle_guard) = lock.try_lock_owned() else {
    return (
      StatusCode::CONFLICT,
      Json(json!({ "error": "会话正在重连或回滚中，暂不可发送消息" })),
    )
      .into_response();
  };

  let trimmed = req.text.trim();
  let is_command_input = req.input_kind.as_deref() == Some("command")
    || (req.images.is_empty() && req.text.starts_with('/'));
  if is_command_input {
    let cmd_token = trimmed.split_whitespace().next().unwrap_or("");
    if UNSUPPORTED_TUI_SLASH_COMMANDS.contains(&cmd_token) {
      return (
        StatusCode::BAD_REQUEST,
        Json(json!({
          "error": "unsupported_acp_slash_command",
          "command": cmd_token
        })),
      )
        .into_response();
    }
    let runtime_view = state.sessions.get_runtime_view(&session_id).await;
    let allowed = if let Some(view) = runtime_view
      && !view.available_commands.is_empty()
    {
      let bare = cmd_token.trim_start_matches('/');
      view.available_commands.iter().any(|c| {
        let name = c.name.trim_start_matches('/');
        name == bare
      })
    } else {
      ALLOWED_SLASH_COMMANDS_FALLBACK.contains(&cmd_token)
    };
    if !allowed {
      warn!(session_id = %session_id, command = %cmd_token, "rejected non-whitelisted slash command");
      return (
        StatusCode::BAD_REQUEST,
        Json(json!({
          "error": format!("不支持的斜杠命令: {cmd_token}"),
          "command": cmd_token
        })),
      )
        .into_response();
    }
  }

  let mut blocks = Vec::new();
  if !trimmed.is_empty() {
    blocks.push(PromptBlock::Text {
      text: req.text.clone(),
    });
  }
  for img in &req.images {
    blocks.push(PromptBlock::Image {
      data: img.data.clone(),
      mime_type: img.mime_type.clone(),
    });
  }
  if blocks.is_empty() {
    return (
      StatusCode::BAD_REQUEST,
      Json(json!({ "error": "empty_prompt" })),
    )
      .into_response();
  }

  let images_meta: Vec<serde_json::Value> = req
    .images
    .iter()
    .map(|img| json!({ "mime_type": img.mime_type }))
    .collect();
  let user_images_json = serde_json::to_string(&images_meta).unwrap_or_else(|_| "[]".to_string());

  let (tx, rx) = oneshot::channel();
  if let Err(err) = state
    .sessions
    .dispatch(
      &session_id,
      SessionCommand::SendPrompt {
        user_text: req.text,
        blocks,
        user_images_json,
        include_tool_details: req.include_tool_details,
        reply: tx,
      },
    )
    .await
  {
    return (StatusCode::NOT_FOUND, Json(json!({ "error": err.to_string() }))).into_response();
  }

  match rx.await {
    // --- 发送成功 ---
    Ok(Ok(turn)) => (StatusCode::OK, Json(json!({ "turn": turn }))).into_response(),
    // --- 命令被拒绝或失败 ---
    Ok(Err(err)) => command_error_to_response(err),
    // --- Actor 通道异常关闭 ---
    Err(_) => (
      StatusCode::INTERNAL_SERVER_ERROR,
      Json(json!({ "error": "session actor closed" })),
    )
      .into_response(),
  }
}

/// 取消当前活跃任务（`POST /api/v1/sessions/{id}/cancel`，`Draining` 态放行）。
pub async fn cancel_session_handler(
  State(state): State<Arc<AppState>>,
  Path(session_id): Path<String>,
) -> Response {
  debug!(session_id = %session_id, "handler enter: cancel_session");
  let (tx, rx) = oneshot::channel();
  if let Err(err) = state
    .sessions
    .dispatch(&session_id, SessionCommand::CancelActive { reply: tx })
    .await
  {
    return (StatusCode::NOT_FOUND, Json(json!({ "error": err.to_string() }))).into_response();
  }

  match rx.await {
    // --- 取消通知已发送 ---
    Ok(Ok(())) => (StatusCode::OK, Json(json!({ "ok": true }))).into_response(),
    // --- 取消失败 ---
    Ok(Err(msg)) => (
      StatusCode::INTERNAL_SERVER_ERROR,
      Json(json!({ "error": msg })),
    )
      .into_response(),
    // --- Actor 已关闭 ---
    Err(_) => (
      StatusCode::INTERNAL_SERVER_ERROR,
      Json(json!({ "error": "session actor closed" })),
    )
      .into_response(),
  }
}

/// 切换会话权限模式（`POST /api/v1/sessions/{id}/mode`）。
pub async fn set_mode_handler(
  State(state): State<Arc<AppState>>,
  Path(session_id): Path<String>,
  Json(req): Json<SetModeRequest>,
) -> Response {
  debug!(session_id = %session_id, mode_id = %req.mode_id, "handler enter: set_mode");
  let (tx, rx) = oneshot::channel();
  if let Err(err) = state
    .sessions
    .dispatch(
      &session_id,
      SessionCommand::SetMode {
        mode_id: req.mode_id,
        reply: tx,
      },
    )
    .await
  {
    return (StatusCode::NOT_FOUND, Json(json!({ "error": err.to_string() }))).into_response();
  }

  match rx.await {
    // --- 切换成功 ---
    Ok(Ok(view)) => (StatusCode::OK, Json(json!({ "session": view }))).into_response(),
    // --- 切换失败 ---
    Ok(Err(err)) => command_error_to_response(err),
    // --- Actor 已关闭 ---
    Err(_) => (
      StatusCode::INTERNAL_SERVER_ERROR,
      Json(json!({ "error": "session actor closed" })),
    )
      .into_response(),
  }
}

/// 切换会话动态配置项（`POST /api/v1/sessions/{id}/config`）。
pub async fn set_config_handler(
  State(state): State<Arc<AppState>>,
  Path(session_id): Path<String>,
  Json(req): Json<SetConfigRequest>,
) -> Response {
  let (tx, rx) = oneshot::channel();
  if let Err(err) = state
    .sessions
    .dispatch(
      &session_id,
      SessionCommand::SetConfigOption {
        config_id: req.config_id,
        value: req.value,
        reply: tx,
      },
    )
    .await
  {
    return (StatusCode::NOT_FOUND, Json(json!({ "error": err.to_string() }))).into_response();
  }

  match rx.await {
    // --- 切换成功 ---
    Ok(Ok(config_options)) => (
      StatusCode::OK,
      Json(json!({ "config_options": config_options })),
    )
      .into_response(),
    // --- 切换失败 ---
    Ok(Err(err)) => command_error_to_response(err),
    // --- Actor 已关闭 ---
    Err(_) => (
      StatusCode::INTERNAL_SERVER_ERROR,
      Json(json!({ "error": "session actor closed" })),
    )
      .into_response(),
  }
}

/// 变更启动级开关并平滑重启子进程（`POST /api/v1/sessions/{id}/restart`）。
pub async fn restart_session_handler(
  State(state): State<Arc<AppState>>,
  Path(session_id): Path<String>,
  Json(req): Json<RestartSessionRequest>,
) -> Response {
  if let Err(resp) = ensure_accepting_new_work(&state) {
    return resp;
  }
  let lock = state.sessions.session_lifecycle_lock(&session_id).await;
  let Ok(_lifecycle_guard) = lock.try_lock_owned() else {
    return (
      StatusCode::CONFLICT,
      Json(json!({ "error": "会话正在重连或回滚中，暂不可发送消息" })),
    )
      .into_response();
  };

  let (tx, rx) = oneshot::channel();
  if let Err(err) = state
    .sessions
    .dispatch(
      &session_id,
      SessionCommand::RestartProcess {
        sandbox: req.sandbox,
        dangerously_skip_permissions: req.dangerously_skip_permissions,
        reply: tx,
      },
    )
    .await
  {
    return (StatusCode::NOT_FOUND, Json(json!({ "error": err.to_string() }))).into_response();
  }

  match rx.await {
    // --- 重启成功 ---
    Ok(Ok(view)) => (StatusCode::OK, Json(json!({ "session": view }))).into_response(),
    // --- 重启失败 ---
    Ok(Err(err)) => command_error_to_response(err),
    // --- Actor 已关闭 ---
    Err(_) => (
      StatusCode::INTERNAL_SERVER_ERROR,
      Json(json!({ "error": "session actor closed" })),
    )
      .into_response(),
  }
}

/// 校验 `session_id` 为安全的单路径组件（防止路径穿越误删上传目录）。
fn is_safe_session_id(session_id: &str) -> bool {
  !session_id.is_empty()
    && session_id.len() <= 128
    && session_id
      .bytes()
      .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// 关闭会话并回收受管子进程（`POST /api/v1/sessions/{id}/close`；离线会话幂等清理自有库记录）。
/// 停止会话 ACP 子进程但保留数据库记录与标签（`POST /api/v1/sessions/{id}/stop`）。
pub async fn stop_session_handler(
  State(state): State<Arc<AppState>>,
  Path(session_id): Path<String>,
) -> Response {
  if !is_safe_session_id(&session_id) {
    return (
      StatusCode::BAD_REQUEST,
      Json(json!({ "error": "invalid session_id" })),
    )
      .into_response();
  }
  let lock = state.sessions.session_lifecycle_lock(&session_id).await;
  let Ok(_guard) = lock.try_lock_owned() else {
    return (
      StatusCode::CONFLICT,
      Json(json!({ "error": "会话正在重连或回滚中，暂不可停止" })),
    )
      .into_response();
  };
  debug!(session_id = %session_id, "handler enter: stop_session");
  let existing_view = state.sessions.get_runtime_view(&session_id).await;
  let (tx, rx) = oneshot::channel();
  let was_active = state
    .sessions
    .dispatch(&session_id, SessionCommand::Close { reply: tx })
    .await
    .is_ok();
  if was_active {
    let _ = rx.await;
    state.sessions.remove_session(&session_id).await;
  }

  if let Some(mut view) = existing_view {
    view.run_state = SessionRunState::Faulted;
    view.active_tasks = 0;
    state.ws_hub.broadcast(WsEvent::SessionUpdated(view));
  }

  info!(session_id = %session_id, was_active = was_active, "session stopped (retained in db)");
  (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
}

pub async fn close_session_handler(
  State(state): State<Arc<AppState>>,
  Path(session_id): Path<String>,
) -> Response {
  if !is_safe_session_id(&session_id) {
    return (
      StatusCode::BAD_REQUEST,
      Json(json!({ "error": "invalid session_id" })),
    )
      .into_response();
  }
  let lock = state.sessions.session_lifecycle_lock(&session_id).await;
  let Ok(_guard) = lock.try_lock_owned() else {
    return (
      StatusCode::CONFLICT,
      Json(json!({ "error": "会话正在重连或回滚中，暂不可关闭" })),
    )
      .into_response();
  };
  debug!(session_id = %session_id, "handler enter: close_session");
  let (tx, rx) = oneshot::channel();
  let was_active = state
    .sessions
    .dispatch(&session_id, SessionCommand::Close { reply: tx })
    .await
    .is_ok();
  if was_active {
    let _ = rx.await;
    state.sessions.remove_session(&session_id).await;
  }

  let deleted_from_db = state.storage.delete_session(&session_id).unwrap_or(false);
  if !was_active && !deleted_from_db {
    return (
      StatusCode::NOT_FOUND,
      Json(json!({ "error": format!("session `{session_id}` not found") })),
    )
      .into_response();
  }

  let upload_dir = state.config.data_dir.join("uploads").join(&session_id);
  if upload_dir.is_dir() {
    let _ = fs::remove_dir_all(&upload_dir);
  }

  info!(
    session_id = %session_id,
    was_active = was_active,
    deleted_from_db = deleted_from_db,
    "session closed and removed"
  );
  state.ws_hub.broadcast(WsEvent::SessionDeleted { session_id });
  (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
}

/// 批量重排会话请求体。
#[derive(Debug, Deserialize)]
pub struct ReorderSessionsRequest {
  pub ordered_ids: Vec<String>,
}

/// 执行只读 `!Shell` 请求体。
#[derive(Debug, Deserialize)]
pub struct RunShellRequest {
  pub command: String,
}

/// 更新会话 UI 偏好字段与标题（`PATCH /api/v1/sessions/{id}`）；修改标题时同步执行 TUI `/rename`。
pub async fn patch_session_handler(
  State(state): State<Arc<AppState>>,
  Path(session_id): Path<String>,
  Json(mut patch): Json<SessionPatch>,
) -> Response {
  let lock = state.sessions.session_lifecycle_lock(&session_id).await;
  let Ok(_lifecycle_guard) = lock.try_lock_owned() else {
    return (
      StatusCode::CONFLICT,
      Json(json!({ "error": "会话正在重连或回滚中，暂不可修改会话属性" })),
    )
      .into_response();
  };
  let existing = match state.storage.get_session(&session_id) {
    // --- 会话存在 ---
    Ok(Some(sess)) => sess,
    // --- 会话不存在 ---
    Ok(None) => {
      return (
        StatusCode::NOT_FOUND,
        Json(json!({ "error": "session_not_found" })),
      )
        .into_response();
    }
    // --- 数据库错误 ---
    Err(err) => {
      return (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({ "error": err.to_string() })),
      )
        .into_response();
    }
  };

  if let Some(raw_title) = patch.title.as_deref() {
    let validated_title = match validate_rename_title(raw_title) {
      // --- 标题合法 ---
      Ok(title) => title,
      // --- 标题非法 ---
      Err(err) => {
        return (
          StatusCode::BAD_REQUEST,
          Json(json!({ "error": err.to_string() })),
        )
          .into_response();
      }
    };

    if let Some(view) = state.sessions.get_runtime_view(&session_id).await
      && matches!(
        view.run_state,
        SessionRunState::Running | SessionRunState::WaitingApproval | SessionRunState::Closing
      )
    {
      return (
        StatusCode::CONFLICT,
        Json(json!({ "error": "会话执行中，请等待当前轮次结束后再重命名" })),
      )
        .into_response();
    }

    if state.extension.supports_tui_rename() {
      let cwd = PathBuf::from(&existing.cwd);
      let diag_dir = state.extension.tui_diag_dir();
      if let Err(err) = rename_conversation_via_tui(&session_id, &cwd, &validated_title, &diag_dir).await {
        let status = match err {
          // --- 参数非法 ---
          TuiError::InvalidInput(_) => StatusCode::BAD_REQUEST,
          // --- 其余为 TUI 回写失败 ---
          _ => StatusCode::BAD_GATEWAY,
        };
        return (status, Json(json!({ "error": err.to_string() }))).into_response();
      }
    }
    patch.title = Some(validated_title);
  }

  match state.storage.patch_session(&session_id, &patch) {
    // --- 更新成功 ---
    Ok(Some(session)) => {
      if patch.title.is_some() {
        let _ = state
          .sessions
          .dispatch(
            &session_id,
            SessionCommand::UpdateTitle {
              title: session.title.clone(),
            },
          )
          .await;
      }
      (StatusCode::OK, Json(json!({ "session": session }))).into_response()
    }
    // --- 会话不存在 ---
    Ok(None) => (
      StatusCode::NOT_FOUND,
      Json(json!({ "error": "session_not_found" })),
    )
      .into_response(),
    // --- 数据库错误 ---
    Err(err) => (
      StatusCode::INTERNAL_SERVER_ERROR,
      Json(json!({ "error": err.to_string() })),
    )
      .into_response(),
  }
}

/// 批量拖拽排序会话（`PUT /api/v1/sessions/reorder`）。
pub async fn reorder_sessions_handler(
  State(state): State<Arc<AppState>>,
  Json(req): Json<ReorderSessionsRequest>,
) -> Response {
  if let Err(err) = state.storage.reorder_sessions(&req.ordered_ids) {
    return (
      StatusCode::INTERNAL_SERVER_ERROR,
      Json(json!({ "error": err.to_string() })),
    )
      .into_response();
  }
  state.ws_hub.broadcast(WsEvent::SessionsReordered {
    ordered_ids: req.ordered_ids,
  });
  (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
}

/// 删除自有库会话记录（若活跃先优雅关闭子进程，绝不触碰 `~/.gemini/`）。
pub async fn delete_session_handler(
  State(state): State<Arc<AppState>>,
  Path(session_id): Path<String>,
) -> Response {
  if !is_safe_session_id(&session_id) {
    return (
      StatusCode::BAD_REQUEST,
      Json(json!({ "error": "invalid session_id" })),
    )
      .into_response();
  }
  let lock = state.sessions.session_lifecycle_lock(&session_id).await;
  let Ok(_guard) = lock.try_lock_owned() else {
    return (
      StatusCode::CONFLICT,
      Json(json!({ "error": "会话正在重连或回滚中，暂不可删除" })),
    )
      .into_response();
  };
  let (tx, rx) = oneshot::channel();
  let was_active = state
    .sessions
    .dispatch(&session_id, SessionCommand::Close { reply: tx })
    .await
    .is_ok();
  if was_active {
    let _ = rx.await;
    state.sessions.remove_session(&session_id).await;
  }

  let deleted_from_db = state.storage.delete_session(&session_id).unwrap_or(false);
  if was_active || deleted_from_db {
    let upload_dir = state.config.uploads_dir().join(&session_id);
    if upload_dir.is_dir() {
      let _ = fs::remove_dir_all(&upload_dir);
    }
    crate::qa::archive_session_qa(&state.config.data_dir, &session_id);
  }
  state.ws_hub.broadcast(WsEvent::SessionDeleted { session_id });
  (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
}

/// 分页直读会话轮次历史（`GET /api/v1/sessions/{id}/turns`，默认 `limit=5`）。
pub async fn list_turns_handler(
  State(state): State<Arc<AppState>>,
  Path(session_id): Path<String>,
  Query(query): Query<TurnsQuery>,
) -> Response {
  let limit = query.limit.unwrap_or(5);
  let total = state.storage.count_turns(&session_id).unwrap_or(0);
  match state
    .storage
    .list_turns(&session_id, limit, query.before_turn_index)
  {
    // --- 查询成功 ---
    Ok(turns) => {
      let has_more = if let Some(first) = turns.first() {
        first.turn_index > 0
      } else {
        false
      };
      (
        StatusCode::OK,
        Json(json!({
          "turns": turns,
          "has_more": has_more,
          "total": total
        })),
      )
        .into_response()
    }
    // --- 查询失败 ---
    Err(err) => (
      StatusCode::INTERNAL_SERVER_ERROR,
      Json(json!({ "error": err.to_string() })),
    )
      .into_response(),
  }
}

/// 上传多张图片至 `<data_dir>/uploads/<session_id>/` 并返回预览路径与 base64。
pub async fn upload_images_handler(
  State(state): State<Arc<AppState>>,
  Path(session_id): Path<String>,
  mut multipart: Multipart,
) -> Response {
  if let Err(resp) = ensure_accepting_new_work(&state) {
    return resp;
  }
  let lock = state.sessions.session_lifecycle_lock(&session_id).await;
  let Ok(_lifecycle_guard) = lock.try_lock_owned() else {
    return (
      StatusCode::CONFLICT,
      Json(json!({ "error": "会话正在重连或回滚中，暂不可发送消息" })),
    )
      .into_response();
  };

  let target_dir = state.config.uploads_dir().join(&session_id);
  if let Err(err) = fs::create_dir_all(&target_dir) {
    return (
      StatusCode::INTERNAL_SERVER_ERROR,
      Json(json!({ "error": err.to_string() })),
    )
      .into_response();
  }

  let mut uploaded = Vec::new();
  while let Ok(Some(field)) = multipart.next_field().await {
    let mime_type = field
      .content_type()
      .unwrap_or("image/png")
      .to_string();
    let orig_name = field.file_name().unwrap_or("image.png").to_string();
    let ext = std::path::Path::new(&orig_name)
      .extension()
      .and_then(|e| e.to_str())
      .unwrap_or("png");
    let Ok(bytes) = field.bytes().await else {
      continue;
    };
    if bytes.is_empty() {
      continue;
    }

    let file_name = format!("{}.{}", Uuid::new_v4(), ext);
    let file_path = target_dir.join(&file_name);
    if let Err(err) = fs::write(&file_path, &bytes) {
      return (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({ "error": err.to_string() })),
      )
        .into_response();
    }
    let data = base64::engine::general_purpose::STANDARD.encode(&bytes);
    uploaded.push(json!({
      "name": orig_name,
      "path": file_path,
      "mime_type": mime_type,
      "data": data,
    }));
  }

  (StatusCode::OK, Json(json!({ "images": uploaded }))).into_response()
}

/// 后端直连只读 `!Shell` 执行（`POST /api/v1/sessions/{id}/shell`）。
pub async fn run_shell_handler(
  State(state): State<Arc<AppState>>,
  Path(session_id): Path<String>,
  Json(req): Json<RunShellRequest>,
) -> Response {
  if let Err(reason) = validate_and_parse_shell_command(&req.command) {
    warn!(
      session_id = %session_id,
      command = %truncate_log(&req.command, 120),
      reason = %reason,
      "blocked disallowed readonly shell command"
    );
    return (
      StatusCode::BAD_REQUEST,
      Json(json!({
        "error": "disallowed_shell_command",
        "detail": reason
      })),
    )
      .into_response();
  }

  let Some(sess) = state.storage.get_session(&session_id).ok().flatten() else {
    return (
      StatusCode::NOT_FOUND,
      Json(json!({ "error": "session_not_found" })),
    )
      .into_response();
  };
  let cwd = PathBuf::from(sess.cwd);

  match execute_readonly_shell(&req.command, &cwd).await {
    // --- 执行完成（含非 0 退出码，一律返回 200 供前端渲染命令卡片） ---
    Ok(result) => (StatusCode::OK, Json(result)).into_response(),
    // --- 执行器异常或超时 ---
    Err(err) => (
      StatusCode::INTERNAL_SERVER_ERROR,
      Json(json!({ "error": err })),
    )
      .into_response(),
  }
}

/// 回滚指定会话的最后一轮对话（`POST /api/v1/sessions/{id}/undo`）。
/// - 仅空闲态允许；
/// - 只有 1 个轮次（`<= 1`）时直接拦截返回 `400`；
/// - 执行前从本地数据库读取最后一轮 `user_text` 供前端回填；
/// - 关闭 ACP 进程 -> 隔离单次 TUI 执行 `/undo`（精确匹配，失败即放弃）-> 重新加载会话对齐数据库。
pub async fn undo_session_handler(
  State(state): State<Arc<AppState>>,
  Path(session_id): Path<String>,
) -> Response {
  if let Err(resp) = ensure_accepting_new_work(&state) {
    return resp;
  }

  let Some(stored) = state.storage.get_session(&session_id).ok().flatten() else {
    return (
      StatusCode::NOT_FOUND,
      Json(json!({ "error": "session_not_found" })),
    )
      .into_response();
  };

  // 获取该会话生命周期串行锁；若正在重连或回滚中直接返回 409 拦截，避免并发互杀。
  let lock = state.sessions.session_lifecycle_lock(&session_id).await;
  let Ok(_lifecycle_guard) = lock.try_lock_owned() else {
    return (
      StatusCode::CONFLICT,
      Json(json!({ "error": "会话正在重连或回滚中，请稍候" })),
    )
      .into_response();
  };

  let runtime_views = state.sessions.list_runtime_views().await;
  if let Some(view) = runtime_views.iter().find(|v| v.session_id == session_id)
    && view.run_state != crate::session::SessionRunState::Idle
  {
    return (
      StatusCode::CONFLICT,
      Json(json!({ "error": "会话正在运行或等待审批，仅空闲态允许回滚" })),
    )
      .into_response();
  }

  let turn_count = state.storage.count_turns(&session_id).unwrap_or(0);
  if turn_count <= 1 {
    return (
      StatusCode::BAD_REQUEST,
      Json(json!({ "error": "会话仅剩 1 个轮次，禁止执行回滚（/undo）" })),
    )
      .into_response();
  }

  // 执行前先从数据库读取最后一轮的 user_text 供前端回填，不从 TUI 文本框抓取。
  let restored_text = state
    .storage
    .list_turns(&session_id, 1, None)
    .ok()
    .and_then(|mut list| list.pop())
    .map(|t| t.user_text)
    .unwrap_or_default();

  // 先优雅关闭当前会话的活跃 ACP 子进程，避免与隔离 TUI 产生双写冲突。
  let (close_tx, close_rx) = oneshot::channel();
  if state
    .sessions
    .dispatch(&session_id, SessionCommand::Close { reply: close_tx })
    .await
    .is_ok()
  {
    let _ = close_rx.await;
  }

  let cwd = PathBuf::from(&stored.cwd);
  let diag_dir = state.extension.tui_diag_dir();
  let undo_res = agy_ext::tui::undo_last_turn_via_tui(&session_id, &cwd, &diag_dir).await;

  // 无论成功或失败，重新通过 open_or_resume_session（走 session/load 回放 + 单条删除多余轮次）恢复 ACP 会话。
  let reopen_opts = SessionLaunchOptions {
    cwd,
    program: None,
    agent: None,
    sandbox: stored.sandbox,
    dangerously_skip_permissions: stored.skip_permissions,
  };
  let grace = std::time::Duration::from_secs(state.config.shutdown_timeout_secs.min(10));
  let reopen_res = state
    .sessions
    .open_or_resume_session_unlocked(reopen_opts, Some(session_id.clone()), "agy", grace)
    .await;

  match (undo_res, reopen_res) {
    (Ok(()), Ok(view)) => (
      StatusCode::OK,
      Json(json!({
        "ok": true,
        "restored_text": restored_text,
        "session": view,
      })),
    )
      .into_response(),
    (Err(err), _) => (
      StatusCode::INTERNAL_SERVER_ERROR,
      Json(json!({
        "error": format!("TUI /undo 精确校验失败，已放弃回滚：{err}"),
      })),
    )
      .into_response(),
    (Ok(()), Err(err)) => (
      StatusCode::INTERNAL_SERVER_ERROR,
      Json(json!({
        "error": format!("回滚已执行，但重新加载会话失败：{err}"),
      })),
    )
      .into_response(),
  }
}
