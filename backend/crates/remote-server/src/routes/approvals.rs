//! 权限审批查询与响应 REST 端点（`Draining` 态允许继续提交响应以促使活跃任务完成）。

use std::sync::Arc;

use acp_core::JsonRpcId;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::json;
use tokio::sync::oneshot;
use tracing::{debug, error, info};

use crate::permissions::derive_permission_rule;
use crate::routes::command_error_to_response;
use crate::session::SessionCommand;
use crate::state::AppState;

/// 响应权限审批请求体。
#[derive(Debug, Deserialize)]
pub struct RespondApprovalRequest {
  /// Agent 下发的原始 JSON-RPC ID（字符串或数字）。
  pub request_id: JsonRpcId,
  /// 用户选择的审批选项 ID（如 `"allow"` / `"deny"`）。
  pub option_id: String,
  /// 可选授权范围：`"once"`（默认）| `"session"`（本会话保存至 SQLite）| `"global"`（写入 `settings.json`）。
  #[serde(default)]
  pub scope: Option<String>,
}

/// 授权管理查询参数。
#[derive(Debug, Deserialize)]
pub struct ListPermissionsQuery {
  #[serde(default)]
  pub session_id: Option<String>,
}

/// 删除授权规则请求体。
#[derive(Debug, Deserialize)]
pub struct DeletePermissionRequest {
  /// 范围：`"session"` | `"global"`。
  pub scope: String,
  /// 会话 ID（`scope == "session"` 时必填）。
  #[serde(default)]
  pub session_id: Option<String>,
  /// 要删除的精确规则字符串。
  pub rule: String,
}

/// 查询全部待审批记录（`GET /api/v1/approvals`）。
pub async fn list_approvals_handler(State(state): State<Arc<AppState>>) -> Response {
  debug!("handler enter: list_approvals");
  match state.storage.list_pending_approvals() {
    // --- 查询成功 ---
    Ok(approvals) => (StatusCode::OK, Json(json!({ "approvals": approvals }))).into_response(),
    // --- 查询失败 ---
    Err(err) => (
      StatusCode::INTERNAL_SERVER_ERROR,
      Json(json!({ "error": err.to_string() })),
    )
      .into_response(),
  }
}

/// 提交权限审批响应（`POST /api/v1/approvals/{session_id}/respond`）。
pub async fn respond_approval_handler(
  State(state): State<Arc<AppState>>,
  Path(session_id): Path<String>,
  Json(req): Json<RespondApprovalRequest>,
) -> Response {
  debug!(
    session_id = %session_id,
    request_id = ?req.request_id,
    option_id = %req.option_id,
    "handler enter: respond_approval"
  );
  info!(
    session_id = %session_id,
    request_id = ?req.request_id,
    option_id = %req.option_id,
    "received approval response request"
  );
  let scope = req.scope.as_deref().unwrap_or("once");
  // 先校验授权规则与选项合法性，但推迟到 Actor 确认审批成功处理后再持久化，
  // 彻底杜绝“被拒绝/多端冲突/已取消的审批仍写入永久权限”的竞态漏洞。
  let pending_rule: Option<String> = if matches!(scope, "session" | "global") {
    let pending_opt = state
      .storage
      .list_pending_approvals()
      .ok()
      .and_then(|list| {
        list
          .into_iter()
          .find(|a| a.session_id == session_id && a.request_id == req.request_id)
      });
    let is_allow_option = pending_opt
      .as_ref()
      .and_then(|rec| rec.options.iter().find(|o| o.option_id == req.option_id))
      .map(|opt| {
        let kind = opt.kind.to_lowercase();
        let name = opt.name.to_lowercase();
        let id = opt.option_id.to_lowercase();
        (kind.contains("allow") || name.contains("allow") || id.contains("allow"))
          && !kind.contains("reject")
          && !kind.contains("deny")
      })
      .unwrap_or(false);
    if !is_allow_option {
      return (
        StatusCode::BAD_REQUEST,
        Json(json!({ "error": "仅允许选项可保存为会话或全局授权" })),
      )
        .into_response();
    }
    let session_cwd = state
      .storage
      .get_session(&session_id)
      .ok()
      .flatten()
      .map(|s| std::path::PathBuf::from(s.cwd))
      .unwrap_or_else(|| std::path::PathBuf::from("."));
    let derived_rule = pending_opt
      .as_ref()
      .and_then(|rec| derive_permission_rule(&rec.tool_name, &rec.title, &rec.args, &session_cwd));
    let Some(rule) = derived_rule else {
      error!(
        session_id = %session_id,
        request_id = ?req.request_id,
        scope,
        "failed to derive permission rule for approval scope"
      );
      return (
        StatusCode::BAD_REQUEST,
        Json(json!({ "error": "无法为该审批请求生成标准授权规则" })),
      )
        .into_response();
    };
    Some(rule)
  } else {
    None
  };

  let (tx, rx) = oneshot::channel();
  if let Err(err) = state
    .sessions
    .dispatch(
      &session_id,
      SessionCommand::RespondApproval {
        request_id: req.request_id,
        option_id: req.option_id,
        reply: tx,
      },
    )
    .await
  {
    return (StatusCode::NOT_FOUND, Json(json!({ "error": err.to_string() }))).into_response();
  }

  match rx.await {
    // --- 审批响应成功后再落盘授权规则 ---
    Ok(Ok(())) => {
      if let Some(rule) = pending_rule {
        if scope == "session" {
          if let Err(err) = state.storage.add_session_permission(&session_id, &rule) {
            error!(session_id = %session_id, %rule, error = %err, "failed to save session permission");
            return (
              StatusCode::INTERNAL_SERVER_ERROR,
              Json(json!({ "error": format!("本次已放行，但保存会话授权失败：{err}") })),
            )
              .into_response();
          }
          info!(session_id = %session_id, %rule, "saved session permission rule");
        } else if scope == "global" {
          if let Err(err) = state.global_permissions.add_rule(&rule).await {
            error!(session_id = %session_id, %rule, error = %err, "failed to save global permission to settings.json");
            return (
              StatusCode::CONFLICT,
              Json(json!({ "error": format!("本次已放行，但写入全局授权失败：{err}") })),
            )
              .into_response();
          }
          info!(session_id = %session_id, %rule, "saved global permission rule to settings.json");
        }
      }
      (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
    }
    // --- 审批冲突或失败 ---
    Ok(Err(err)) => command_error_to_response(err),
    // --- Actor 已关闭 ---
    Err(_) => (
      StatusCode::INTERNAL_SERVER_ERROR,
      Json(json!({ "error": "session actor closed" })),
    )
      .into_response(),
  }
}

/// 查询当前会话授权与全局授权列表（`GET /api/v1/permissions`）。
pub async fn list_permissions_handler(
  State(state): State<Arc<AppState>>,
  Query(query): Query<ListPermissionsQuery>,
) -> Response {
  let session_rules = query
    .session_id
    .as_deref()
    .map(str::trim)
    .filter(|s| !s.is_empty())
    .and_then(|sid| state.storage.list_session_permissions(sid).ok())
    .unwrap_or_default();

  let (global_rules, global_error) = match state.global_permissions.list_rules() {
    Ok(rules) => (rules, None),
    Err(err) => {
      error!(error = %err, "failed to read global permissions list");
      (Vec::new(), Some(err.to_string()))
    }
  };

  (
    StatusCode::OK,
    Json(json!({
      "session_rules": session_rules,
      "global_rules": global_rules,
      "global_error": global_error,
    })),
  )
    .into_response()
}

/// 删除单条会话授权或全局授权（`DELETE /api/v1/permissions`）。
pub async fn delete_permission_handler(
  State(state): State<Arc<AppState>>,
  Json(req): Json<DeletePermissionRequest>,
) -> Response {
  let rule = req.rule.trim();
  if rule.is_empty() {
    return (
      StatusCode::BAD_REQUEST,
      Json(json!({ "error": "rule cannot be empty" })),
    )
      .into_response();
  }

  match req.scope.as_str() {
    "session" => {
      let Some(sid) = req.session_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
        return (
          StatusCode::BAD_REQUEST,
          Json(json!({ "error": "session_id is required for session scope" })),
        )
          .into_response();
      };
      match state.storage.remove_session_permission(sid, rule) {
        Ok(()) => (StatusCode::OK, Json(json!({ "ok": true }))).into_response(),
        Err(err) => {
          error!(session_id = %sid, %rule, error = %err, "failed to delete session permission");
          (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
          )
            .into_response()
        }
      }
    }
    "global" => match state.global_permissions.remove_rule(rule).await {
      Ok(_) => (StatusCode::OK, Json(json!({ "ok": true }))).into_response(),
      Err(err) => {
        error!(%rule, error = %err, "failed to delete global permission from settings.json");
        (
          StatusCode::CONFLICT,
          Json(json!({ "error": format!("删除全局授权失败：{err}") })),
        )
          .into_response()
      }
    },
    _ => (
      StatusCode::BAD_REQUEST,
      Json(json!({ "error": "invalid scope, expected 'session' or 'global'" })),
    )
      .into_response(),
  }
}
