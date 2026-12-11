//! 本地翻译状态与单条翻译接口。

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::json;
use tracing::{info, warn};

use crate::state::AppState;
use super::tts::upstream_error_response;

/// 单条翻译请求。
#[derive(Deserialize)]
pub struct TranslateRequest {
  /// 待翻译原文，最多 16_000 个字符。
  text: String,
  /// 目标语言，默认中文。
  target_lang: Option<String>,
  /// 本次指定的模型。
  model: Option<String>,
}

/// 预热请求参数。
#[derive(Deserialize, Default)]
pub struct WarmupRequest {
  /// 可选指定模型标识。
  model: Option<String>,
}

/// 获取网关在线状态与模型加载信息，失败仍返回 200 与具体原因。
pub async fn status_handler(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
  info!("checking local translation status");
  let enabled = state.translate.is_enabled();
  if !enabled {
    return Json(json!({
      "enabled": false,
      "online": false,
      "base_url": state.translate.base_url(),
      "error": "本地翻译未配置",
    }));
  }
  match state.translate.gateway_status().await {
    // --- 网关在线并返回详细模型状态 ---
    Ok(detail) => Json(json!({
      "enabled": true,
      "online": true,
      "base_url": state.translate.base_url(),
      "error": "",
      "state": detail.get("state").and_then(|v| v.as_str()).unwrap_or("unloaded"),
      "current_model": detail.get("current_model").and_then(|v| v.as_str()),
      "default_model": detail.get("default_model").and_then(|v| v.as_str()),
      "idle_timeout_seconds": detail.get("idle_timeout_seconds").and_then(|v| v.as_i64()),
      "unload_in_seconds": detail.get("unload_in_seconds").and_then(|v| v.as_f64()),
    })),
    // --- /status 不可用时降级探测 /health ---
    Err(status_err) => {
      let error = state
        .translate
        .check_online()
        .await
        .err()
        .map(|err| err.to_string())
        .unwrap_or_default();
      if !error.is_empty() {
        warn!(%error, "translation health check failed");
        return Json(json!({
          "enabled": true,
          "online": false,
          "base_url": state.translate.base_url(),
          "error": error,
        }));
      }
      warn!(error = %status_err, "translation /status unavailable, fallback to /health");
      Json(json!({
        "enabled": true,
        "online": true,
        "base_url": state.translate.base_url(),
        "error": "",
        "state": "unknown",
      }))
    }
  }
}

/// 异步预热本地翻译模型（`POST /api/v1/translate/warmup`）。
pub async fn warmup_handler(
  State(state): State<Arc<AppState>>,
  payload: Option<Json<WarmupRequest>>,
) -> Response {
  let model = payload.and_then(|Json(req)| req.model);
  info!(?model, "received local translation warmup request");
  match state.translate.warmup(model.as_deref()).await {
    // --- 预热受理或已就绪 ---
    Ok(result) => (StatusCode::OK, Json(result)).into_response(),
    // --- 网关离线或超时 ---
    Err(err) => upstream_error_response(err),
  }
}

/// 校验字符数后提交翻译，不持有跨请求串行锁。
pub async fn translate_handler(State(state): State<Arc<AppState>>, Json(request): Json<TranslateRequest>) -> Response {
  info!(chars = request.text.chars().count(), "received local translation request");
  if request.text.chars().count() > 16_000 {
    return (StatusCode::BAD_REQUEST, Json(json!({ "error": "翻译文本超过 16000 字符" }))).into_response();
  }
  match state.translate.translate(&request.text, request.target_lang.as_deref().unwrap_or("zh"), request.model.as_deref()).await {
    // --- 返回翻译结果与缓存状态 ---
    Ok(result) => Json(result).into_response(),
    // --- 网关离线、队列满或超时 ---
    Err(err) => upstream_error_response(err),
  }
}
