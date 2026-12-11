//! QA 链式问答文档 HTTP 路由。

use std::sync::Arc;

use acp_core::PromptBlock;
use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::oneshot;

use crate::qa::{QaChain, QaError, build_qa_prompt, read_qa_doc, save_qa_doc};
use crate::routes::{command_error_to_response, ensure_accepting_new_work};
use crate::session::{SessionCommand, SessionRunState};
use crate::state::AppState;

fn qa_error_to_response(err: QaError) -> Response {
  match err {
    QaError::BadRequest(msg) => (
      StatusCode::BAD_REQUEST,
      Json(json!({ "error": msg })),
    )
      .into_response(),
    QaError::Conflict { message, latest } => (
      StatusCode::CONFLICT,
      Json(json!({ "error": message, "doc": latest })),
    )
      .into_response(),
    QaError::Internal(msg) => (
      StatusCode::INTERNAL_SERVER_ERROR,
      Json(json!({ "error": msg })),
    )
      .into_response(),
  }
}

#[derive(Debug, Deserialize)]
pub struct SaveQaRequest {
  pub base_rev: u64,
  #[serde(default)]
  pub chains: Vec<QaChain>,
  #[serde(default)]
  pub include_tool_details: bool,
  #[serde(default)]
  pub image_paths: Vec<String>,
}

/// 读取会话 QA 文档（`GET /api/v1/sessions/{id}/qa`）。
pub async fn get_qa_handler(
  State(state): State<Arc<AppState>>,
  Path(session_id): Path<String>,
) -> Response {
  match read_qa_doc(&state.config.data_dir, &session_id) {
    Ok((doc, path)) => (
      StatusCode::OK,
      Json(json!({ "doc": doc, "path": path.to_string_lossy() })),
    )
      .into_response(),
    Err(err) => qa_error_to_response(err),
  }
}

/// 仅同步保存 QA 文档（`POST /api/v1/sessions/{id}/qa/sync`）。
pub async fn sync_qa_handler(
  State(state): State<Arc<AppState>>,
  Path(session_id): Path<String>,
  Json(req): Json<SaveQaRequest>,
) -> Response {
  if let Err(resp) = ensure_accepting_new_work(&state) {
    return resp;
  }
  match save_qa_doc(&state.config.data_dir, &session_id, req.base_rev, req.chains, false) {
    Ok((doc, path)) => (
      StatusCode::OK,
      Json(json!({ "doc": doc, "path": path.to_string_lossy() })),
    )
      .into_response(),
    Err(err) => qa_error_to_response(err),
  }
}

/// 提交 QA 文档并向当前会话发送指令（`POST /api/v1/sessions/{id}/qa/send`）。
pub async fn send_qa_handler(
  State(state): State<Arc<AppState>>,
  Path(session_id): Path<String>,
  Json(req): Json<SaveQaRequest>,
) -> Response {
  if let Err(resp) = ensure_accepting_new_work(&state) {
    return resp;
  }

  let lock = state.sessions.session_lifecycle_lock(&session_id).await;
  let Ok(_lifecycle_guard) = lock.try_lock_owned() else {
    return (
      StatusCode::CONFLICT,
      Json(json!({ "error": "会话正在执行生命周期操作，请稍后再试" })),
    )
      .into_response();
  };

  if let Some(view) = state.sessions.get_runtime_view(&session_id).await {
    if matches!(
      view.run_state,
      SessionRunState::Running | SessionRunState::WaitingApproval | SessionRunState::Closing
    ) {
      return (
        StatusCode::CONFLICT,
        Json(json!({ "error": "当前会话正在运行中，请等待本轮结束后再发送 QA" })),
      )
        .into_response();
    }
  } else {
    return (
      StatusCode::NOT_FOUND,
      Json(json!({ "error": format!("session {session_id} not open") })),
    )
      .into_response();
  }

  let (doc, qa_path) = match save_qa_doc(
    &state.config.data_dir,
    &session_id,
    req.base_rev,
    req.chains,
    true,
  ) {
    Ok(res) => res,
    Err(err) => return qa_error_to_response(err),
  };

  let prompt_text = build_qa_prompt(&qa_path, &req.image_paths);
  let blocks = vec![PromptBlock::Text {
    text: prompt_text.clone(),
  }];

  let (tx, rx) = oneshot::channel();
  if let Err(err) = state
    .sessions
    .dispatch(
      &session_id,
      SessionCommand::SendPrompt {
        user_text: prompt_text,
        blocks,
        user_images_json: "[]".to_string(),
        include_tool_details: req.include_tool_details,
        reply: tx,
      },
    )
    .await
  {
    return (
      StatusCode::NOT_FOUND,
      Json(json!({ "error": err.to_string() })),
    )
      .into_response();
  }

  match rx.await {
    Ok(Ok(turn)) => (
      StatusCode::OK,
      Json(json!({
        "doc": doc,
        "path": qa_path.to_string_lossy(),
        "turn": turn
      })),
    )
      .into_response(),
    Ok(Err(err)) => command_error_to_response(err),
    Err(_) => (
      StatusCode::INTERNAL_SERVER_ERROR,
      Json(json!({ "error": "session actor closed" })),
    )
      .into_response(),
  }
}
