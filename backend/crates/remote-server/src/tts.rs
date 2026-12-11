//! Waydroid TTS 代理、音色筛选与朗读文本预处理。

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use serde::Serialize;
use serde_json::Value;
use tokio::sync::Semaphore;
use tracing::{debug, info};

use crate::config::AppConfig;
use crate::http_client::{HttpClient, HttpClientError, percent_encode_query};
use crate::logging::truncate_log;

/// 可供前端选择的已安装音色。
#[derive(Debug, Serialize)]
pub struct TtsVoice {
  /// 上游音色唯一名称。
  pub name: String,
  /// 音色语言区域。
  pub locale: String,
  /// 语言区域显示名称。
  pub locale_name: String,
  /// 音色是否已安装。
  pub installed: bool,
}

/// 仅串行化音频合成，探活与音色查询独立进行。
pub struct TtsService {
  /// 启动配置。
  config: Arc<AppConfig>,
  /// 与翻译模块共享的 HTTP 连接池。
  http: HttpClient,
  /// Waydroid 合成独占许可。
  synth_gate: Arc<Semaphore>,
}

impl TtsService {
  /// 以已有配置和共享客户端创建代理。
  pub fn new(config: Arc<AppConfig>, http: HttpClient) -> Self {
    Self { config, http, synth_gate: Arc::new(Semaphore::new(1)) }
  }

  /// 是否配置了上游 TTS。
  pub fn is_enabled(&self) -> bool { self.config.tts_url.is_some() }

  /// 当前上游服务地址。
  pub fn base_url(&self) -> &str { self.config.tts_url.as_deref().unwrap_or("") }

  /// 通过引擎列表检查服务，空响应视为异常。
  pub async fn check_online(&self) -> Result<(), HttpClientError> {
    let bytes = self.http.get_bytes(&format!("{}/api/engines", self.base_url()), Duration::from_secs(3)).await?;
    if bytes.is_empty() {
      return Err(HttpClientError::Decode("empty TTS engine response".to_string()));
    }
    Ok(())
  }

  /// 优先返回中文已安装音色，缺失时返回全部已安装音色。
  pub async fn voices(&self) -> Result<Vec<TtsVoice>, HttpClientError> {
    let url = format!("{}/api/voices?engine={}", self.base_url(), percent_encode_query(&self.config.tts_engine));
    let data: Value = self.http.get_json(&url, Duration::from_secs(5)).await?;
    let items = data.as_array().or_else(|| data.get("data").and_then(Value::as_array))
      .ok_or_else(|| HttpClientError::Decode("expected TTS voice array".to_string()))?;
    let mut voices = Vec::new();
    for item in items {
      let name = item["name"].as_str().unwrap_or("");
      let installed = item["installed"].as_bool().unwrap_or_else(|| {
        !item["features"].to_string().contains("notInstalled")
      });
      if name.is_empty() || !installed { continue; }
      let locale = item["locale"].as_str().unwrap_or("").to_string();
      voices.push(TtsVoice {
        name: name.to_string(),
        locale_name: item["localeName"].as_str().unwrap_or(&locale).to_string(),
        locale,
        installed,
      });
    }
    if voices.iter().any(|voice| voice.locale.to_ascii_lowercase().starts_with("zh")) {
      voices.retain(|voice| voice.locale.to_ascii_lowercase().starts_with("zh"));
    }
    voices.sort_by(|a, b| a.name.cmp(&b.name));
    info!(count = voices.len(), "TTS voices loaded");
    Ok(voices)
  }

  /// 持有单一许可直至 WAV 完整返回或请求 Future 被取消。
  pub async fn synthesize(&self, text: &str, speed: Option<f64>, voice: Option<&str>, pitch: Option<i32>) -> Result<Bytes, HttpClientError> {
    let _permit = self.synth_gate.acquire().await
      .map_err(|err| HttpClientError::Transport(err.to_string()))?;
    let speed = speed.filter(|value| value.is_finite()).unwrap_or(1.2).clamp(1.0, 2.0);
    let rate = (50.0 + speed * 10.0).round() as i32;
    let pitch = pitch.unwrap_or(100).clamp(1, 300);
    let mut url = format!("{}/api/tts?engine={}&rate={rate}&pitch={pitch}&text={}",
      self.base_url(), percent_encode_query(&self.config.tts_engine), percent_encode_query(text));
    if let Some(voice) = voice.filter(|value| !value.trim().is_empty()).or(self.config.tts_voice.as_deref()) {
      url.push_str(&format!("&voice={}", percent_encode_query(voice)));
    }
    debug!(text = %truncate_log(text, 300), rate, pitch, "synthesizing TTS segment");
    let bytes = self.http.get_bytes(&url, Duration::from_secs(30)).await?;
    if !bytes.starts_with(b"RIFF") {
      return Err(HttpClientError::Decode("TTS response is not RIFF WAV".to_string()));
    }
    info!(bytes = bytes.len(), "TTS segment synthesized");
    Ok(bytes)
  }
}

/// 过滤代码、链接、Markdown 与装饰符号，保留可朗读文本。
pub fn normalize_for_tts(raw: &str) -> String {
  let mut prepared = String::new();
  let mut remaining = raw;
  let mut in_fence = false;
  while !remaining.is_empty() {
    if remaining.starts_with("```") || remaining.starts_with("~~~") {
      in_fence = !in_fence;
      remaining = &remaining[3..];
      prepared.push(' ');
      continue;
    }
    if in_fence {
      if let Some(c) = remaining.chars().next() { remaining = &remaining[c.len_utf8()..]; }
      continue;
    }
    let image = remaining.starts_with("![");
    let link = if image { &remaining[1..] } else { remaining };
    if link.starts_with('[')
      && let Some(end_label) = link.find("](")
      && let Some(end_url) = link[end_label + 2..].find(')')
    {
      if !image { prepared.push_str(&link[1..end_label]); }
      prepared.push(' ');
      remaining = &link[end_label + 3 + end_url..];
      continue;
    }
    if remaining.starts_with("http://") || remaining.starts_with("https://") {
      let end = remaining.find(|c: char| c.is_whitespace() || "，。！？；<>".contains(c)).unwrap_or(remaining.len());
      remaining = &remaining[end..];
      prepared.push(' ');
      continue;
    }
    if let Some(c) = remaining.chars().next() {
      prepared.push(c);
      remaining = &remaining[c.len_utf8()..];
    }
  }
  let mut output = String::new();
  let mut pending_space = false;
  for c in prepared.chars() {
    let keep = c.is_ascii_alphanumeric() || is_cjk(c) || "，。！？；、：,.!?;:%％".contains(c);
    if !keep {
      pending_space = true;
      continue;
    }
    if pending_space && !output.is_empty() {
      let prev = output.chars().next_back();
      if !(prev.is_some_and(is_cjk) && is_cjk(c)) && !"，。！？；、：".contains(c) {
        output.push(' ');
      }
    }
    output.push(c);
    pending_space = false;
  }
  output.trim().to_string()
}

fn is_cjk(c: char) -> bool {
  matches!(c, '\u{3400}'..='\u{9fff}' | '\u{20000}'..='\u{2fa1f}')
}

/// 先对完整输入过滤代码块，再按段落和标点进行 UTF-8 安全分段。
pub fn split_tts_segments(raw: &str, max_chars: usize) -> Vec<String> {
  let max_chars = max_chars.max(1);
  // 保留段落边界，同时保证跨行围栏代码内容不会进入朗读。
  let mut paragraphs = String::new();
  let mut in_fence = false;
  for part in raw.split_inclusive('\n') {
    let mut rest = part;
    while let Some(index) = rest.find("```").or_else(|| rest.find("~~~")) {
      if !in_fence { paragraphs.push_str(&rest[..index]); }
      in_fence = !in_fence;
      rest = &rest[index + 3..];
    }
    if !in_fence { paragraphs.push_str(rest); }
    paragraphs.push('\n');
  }
  let mut segments: Vec<String> = Vec::new();
  for paragraph in paragraphs.lines() {
    let text = normalize_for_tts(paragraph);
    let mut chars: Vec<char> = text.chars().collect();
    while !chars.is_empty() {
      let limit = max_chars.min(chars.len());
      let boundary = if chars.len() <= max_chars {
        chars.len()
      } else {
        let sentence = (0..limit).rev().find(|&i| {
          "。！？；.!?;".contains(chars[i])
            && !(chars[i] == '.' && i > 0 && chars[i - 1].is_ascii_digit() && chars.get(i + 1).is_some_and(char::is_ascii_digit))
        });
        sentence.or_else(|| (0..limit).rev().find(|&i| "，、,".contains(chars[i])))
          .map(|i| i + 1).unwrap_or(limit)
      };
      let segment: String = chars.drain(..boundary).collect();
      let segment = segment.trim();
      if segment.is_empty() { continue; }
      if let Some(previous) = segments.last_mut()
        && (previous.chars().count() < 20 || segment.chars().count() < 20)
        && previous.chars().count() + segment.chars().count() < max_chars
      {
        previous.push(' ');
        previous.push_str(segment);
      } else {
        segments.push(segment.to_string());
      }
    }
  }
  segments
}
