//! TTS 状态、音色、文本准备与 WAV 合成接口。

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::json;
use tracing::{debug, info, warn};

use crate::http_client::HttpClientError;
use crate::logging::truncate_log;
use crate::state::AppState;
use crate::tts::{normalize_for_tts, split_tts_segments};

/// 文本预处理请求。
#[derive(Deserialize)]
pub struct PrepareRequest {
  /// 原始 Markdown 或纯文本。
  text: String,
  /// 每段字符数上限。
  max_chars: Option<usize>,
}

/// 单段语音合成请求。
#[derive(Deserialize)]
pub struct SynthesizeRequest {
  /// 待朗读文本。
  text: String,
  /// 播放语速参数。
  speed: Option<f64>,
  /// 本次选择的音色。
  voice: Option<String>,
  /// 上游音调参数。
  pitch: Option<i32>,
}

/// 返回离线或在线状态，探活失败不影响首屏加载。
pub async fn status_handler(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
  info!("checking TTS status");
  let enabled = state.tts.is_enabled();
  let error = if enabled {
    state.tts.check_online().await.err().map(|err| err.to_string()).unwrap_or_default()
  } else {
    "TTS 未配置".to_string()
  };
  if enabled && !error.is_empty() { warn!(%error, "TTS health check failed"); }
  Json(json!({ "enabled": enabled, "online": enabled && error.is_empty(),
    "base_url": state.tts.base_url(), "source_dir": "", "error": error }))
}

/// 获取音色，异常时返回空列表。
pub async fn voices_handler(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
  info!("listing TTS voices");
  if !state.tts.is_enabled() { return Json(json!({ "voices": [] })); }
  match state.tts.voices().await {
    // --- 上游音色可用 ---
    Ok(voices) => Json(json!({ "voices": voices })),
    // --- 上游离线或返回异常 ---
    Err(err) => {
      warn!(error = %err, "TTS voices unavailable");
      Json(json!({ "voices": [] }))
    }
  }
}

/// 返回经过过滤和分段的朗读文本。
pub async fn prepare_handler(Json(request): Json<PrepareRequest>) -> Json<serde_json::Value> {
  let segments = split_tts_segments(&request.text, request.max_chars.unwrap_or(180));
  info!(count = segments.len(), "TTS text prepared");
  Json(json!({ "segments": segments }))
}

/// 生成单段 WAV，参数和上游错误统一使用 JSON 错误体。
pub async fn synthesize_handler(State(state): State<Arc<AppState>>, Json(request): Json<SynthesizeRequest>) -> Response {
  let text = normalize_for_tts(&request.text);
  info!(chars = text.chars().count(), "received TTS synthesis request");
  debug!(text = %truncate_log(&text, 300), "TTS synthesis parameters");
  if text.is_empty() {
    return (StatusCode::BAD_REQUEST, Json(json!({ "error": "待合成文本为空" }))).into_response();
  }
  if !state.tts.is_enabled() {
    return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({ "error": "TTS 服务未配置" }))).into_response();
  }
  match state.tts.synthesize(&text, request.speed, request.voice.as_deref(), request.pitch).await {
    // --- 返回原始 WAV 字节 ---
    Ok(bytes) => ([(header::CONTENT_TYPE, "audio/wav"), (header::CACHE_CONTROL, "no-store")], bytes).into_response(),
    // --- 上游请求或音频格式异常 ---
    Err(err) => upstream_error_response(err),
  }
}

/// 将上游请求错误映射为网关状态码，翻译端点保留队列满的 429。
pub fn upstream_error_response(err: HttpClientError) -> Response {
  let status = match &err {
    // --- 上游超时 ---
    HttpClientError::Timeout(_) => StatusCode::GATEWAY_TIMEOUT,
    // --- 翻译队列满 ---
    HttpClientError::UpstreamStatus { status: 429, .. } => StatusCode::TOO_MANY_REQUESTS,
    // --- 上游不可用或响应格式异常 ---
    _ => StatusCode::SERVICE_UNAVAILABLE,
  };
  tracing::debug!(error = %err, %status, "upstream service request failed");
  (status, Json(json!({ "error": err.to_string() }))).into_response()
}
