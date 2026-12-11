//! 本地混元翻译网关适配：并发许可、LRU 缓存与冷启动超时。

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, Semaphore};
use tracing::{debug, info};

use crate::config::AppConfig;
use crate::http_client::{HttpClient, HttpClientError};
use crate::logging::truncate_log;

/// 翻译结果与缓存标识。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Translation {
  /// 译文或直接返回的原文。
  pub translation: String,
  /// 本次是否命中本地 LRU 缓存。
  #[serde(default)]
  pub cached: bool,
  /// 网关或本地是否跳过推理。
  #[serde(default)]
  pub short_circuited: bool,
  /// 实际使用的模型。
  pub model: Option<String>,
}

/// 网关请求，未指定模型时省略字段。
#[derive(Serialize)]
struct GatewayRequest<'a> {
  /// 待翻译文本。
  text: &'a str,
  /// 目标语言。
  target_lang: &'a str,
  /// 指定模型或网关默认值。
  #[serde(skip_serializing_if = "Option::is_none")]
  model: Option<&'a str>,
}

/// 翻译服务的连接池、并发许可和最多 256 条的 LRU 缓存。
pub struct TranslateService {
  /// 启动配置。
  config: Arc<AppConfig>,
  /// 与 TTS 模块共享的 HTTP 客户端。
  http: HttpClient,
  /// 最大同时发往网关的请求数。
  gate: Semaphore,
  /// 最近使用的缓存位于队尾。
  cache: Mutex<VecDeque<(String, Translation)>>,
}

impl TranslateService {
  /// 使用共享连接池创建服务。
  pub fn new(config: Arc<AppConfig>, http: HttpClient) -> Self {
    Self { config, http, gate: Semaphore::new(8), cache: Mutex::new(VecDeque::new()) }
  }

  /// 是否启用本地翻译。
  pub fn is_enabled(&self) -> bool { self.config.translate_url.is_some() }

  /// 网关地址。
  pub fn base_url(&self) -> &str { self.config.translate_url.as_deref().unwrap_or("") }

  /// 健康检查仅访问轻量网关，不触发模型加载。
  pub async fn check_online(&self) -> Result<(), HttpClientError> {
    let data: serde_json::Value = self.http.get_json(&format!("{}/health", self.base_url()), Duration::from_secs(2)).await?;
    if data["status"] != "ok" {
      return Err(HttpClientError::Decode("translation gateway health status is not ok".to_string()));
    }
    Ok(())
  }

  /// 查询本地翻译网关详细状态（含模型加载态与预计卸载倒计时）。
  pub async fn gateway_status(&self) -> Result<serde_json::Value, HttpClientError> {
    if !self.is_enabled() {
      return Err(HttpClientError::Transport("本地翻译服务未配置".to_string()));
    }
    self.http.get_json(&format!("{}/status", self.base_url()), Duration::from_secs(3)).await
  }

  /// 触发本地翻译网关异步预热模型，不阻塞调用方。
  pub async fn warmup(&self, model: Option<&str>) -> Result<serde_json::Value, HttpClientError> {
    if !self.is_enabled() {
      return Err(HttpClientError::Transport("本地翻译服务未配置".to_string()));
    }
    let model = model
      .filter(|value| !value.trim().is_empty())
      .or(self.config.translate_model.as_deref());
    let mut payload = serde_json::json!({ "wait": false });
    if let Some(m) = model {
      payload["model"] = serde_json::Value::String(m.to_string());
    }
    info!(?model, "requesting local translation model warmup");
    self.http.post_json(&format!("{}/warmup", self.base_url()), &payload, Duration::from_secs(5)).await
  }

  /// 命中缓存直接返回；未命中时允许最多八个网关请求并行进行。
  pub async fn translate(&self, text: &str, target_lang: &str, model: Option<&str>) -> Result<Translation, HttpClientError> {
    let model = model.filter(|value| !value.trim().is_empty()).or(self.config.translate_model.as_deref());
    let text = text.trim();
    if text.is_empty() || (target_lang.starts_with("zh") && !text.chars().any(|c| c.is_ascii_alphabetic())) {
      return Ok(Translation { translation: text.to_string(), cached: false, short_circuited: true, model: model.map(str::to_string) });
    }
    if !self.is_enabled() {
      return Err(HttpClientError::Transport("本地翻译服务未配置".to_string()));
    }
    let key = format!("{target_lang}|{}|{text}", model.unwrap_or(""));
    if let Some(value) = self.lookup(&key).await { return Ok(value); }
    let _permit = self.gate.acquire().await.map_err(|err| HttpClientError::Transport(err.to_string()))?;
    if let Some(value) = self.lookup(&key).await { return Ok(value); }
    debug!(text = %truncate_log(text, 300), target_lang, ?model, "submitting local translation");
    let mut value: Translation = self.http.post_json(
      &format!("{}/translate", self.base_url()),
      &GatewayRequest { text, target_lang, model },
      Duration::from_secs(90),
    ).await?;
    value.cached = false;
    let mut cache = self.cache.lock().await;
    if let Some(index) = cache.iter().position(|(entry, _)| entry == &key) { cache.remove(index); }
    cache.push_back((key, value.clone()));
    if cache.len() > 256 { cache.pop_front(); }
    info!(chars = value.translation.chars().count(), "local translation completed");
    Ok(value)
  }

  async fn lookup(&self, key: &str) -> Option<Translation> {
    let mut cache = self.cache.lock().await;
    let index = cache.iter().position(|(entry, _)| entry == key)?;
    let (key, mut value) = cache.remove(index)?;
    value.cached = true;
    cache.push_back((key, value.clone()));
    debug!("local translation cache hit");
    Some(value)
  }
}
