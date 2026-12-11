//! TTS 与本地翻译共享的 HTTP/1.1 连接池、总超时与响应体上限保护。

use std::time::Duration;

use bytes::{Bytes, BytesMut};
use http::{Method, Request, Uri};
use http_body_util::{BodyExt, Full};
use hyper_util::client::legacy::{Client, connect::HttpConnector};
use hyper_util::rt::TokioExecutor;
use serde::{Serialize, de::DeserializeOwned};
use thiserror::Error;
use tracing::debug;

use crate::logging::truncate_log;

/// 单次上游响应体最大字节数。
pub const MAX_UPSTREAM_BODY_BYTES: usize = 16 * 1024 * 1024;

/// 上游请求错误，供路由统一映射状态码。
#[derive(Debug, Error)]
pub enum HttpClientError {
  /// 地址非法或使用了不支持的协议。
  #[error("invalid HTTP URL: {0}")]
  InvalidUrl(String),
  /// 请求与响应体读取的总时限已到。
  #[error("upstream request timed out after {0:?}")]
  Timeout(Duration),
  /// 连接、传输或许可获取失败。
  #[error("upstream transport failed: {0}")]
  Transport(String),
  /// 上游返回非成功状态码。
  #[error("upstream returned HTTP {status}: {body}")]
  UpstreamStatus {
    /// 上游 HTTP 状态码。
    status: u16,
    /// 截断后的上游错误响应。
    body: String,
  },
  /// JSON、响应体大小或音频格式不符合约定。
  #[error("invalid upstream response: {0}")]
  Decode(String),
}

/// 可克隆的共享连接池。
#[derive(Clone)]
pub struct HttpClient {
  /// 仅支持本机或内网 HTTP 的连接池。
  client: Client<HttpConnector, Full<Bytes>>,
}

impl Default for HttpClient {
  fn default() -> Self {
    Self::new()
  }
}

impl HttpClient {
  /// 创建 HTTP/1.1 连接池。
  pub fn new() -> Self {
    Self { client: Client::builder(TokioExecutor::new()).build_http() }
  }

  /// 请求原始字节，超时覆盖连接、响应头与完整响应体读取。
  pub async fn get_bytes(&self, url: &str, timeout: Duration) -> Result<Bytes, HttpClientError> {
    self.request(Method::GET, url, Bytes::new(), timeout).await
  }

  /// 获取 JSON 响应。
  pub async fn get_json<T: DeserializeOwned>(&self, url: &str, timeout: Duration) -> Result<T, HttpClientError> {
    let bytes = self.get_bytes(url, timeout).await?;
    serde_json::from_slice(&bytes).map_err(|err| HttpClientError::Decode(err.to_string()))
  }

  /// 提交 JSON 并解析 JSON 响应。
  pub async fn post_json<B: Serialize, T: DeserializeOwned>(
    &self,
    url: &str,
    body: &B,
    timeout: Duration,
  ) -> Result<T, HttpClientError> {
    let bytes = serde_json::to_vec(body).map_err(|err| HttpClientError::Decode(err.to_string()))?;
    let bytes = self.request(Method::POST, url, Bytes::from(bytes), timeout).await?;
    serde_json::from_slice(&bytes).map_err(|err| HttpClientError::Decode(err.to_string()))
  }

  async fn request(&self, method: Method, url: &str, body: Bytes, timeout: Duration) -> Result<Bytes, HttpClientError> {
    let uri: Uri = url.parse().map_err(|_| HttpClientError::InvalidUrl(url.to_string()))?;
    if uri.scheme_str() != Some("http") || uri.host().is_none() {
      return Err(HttpClientError::InvalidUrl(url.to_string()));
    }
    debug!(%method, url = %truncate_log(url, 500), body_bytes = body.len(), "sending upstream HTTP request");
    let request = Request::builder()
      .method(method)
      .uri(uri)
      .header("content-type", "application/json")
      .body(Full::new(body))
      .map_err(|err| HttpClientError::InvalidUrl(err.to_string()))?;
    let result = tokio::time::timeout(timeout, async {
      let response = self.client.request(request).await
        .map_err(|err| HttpClientError::Transport(err.to_string()))?;
      let status = response.status();
      if response.headers().get("content-length")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<usize>().ok())
        .is_some_and(|size| size > MAX_UPSTREAM_BODY_BYTES)
      {
        return Err(HttpClientError::Decode("response exceeds 16 MiB".to_string()));
      }
      let mut body = response.into_body();
      let mut bytes = BytesMut::new();
      while let Some(frame) = body.frame().await {
        let frame = frame.map_err(|err| HttpClientError::Transport(err.to_string()))?;
        if let Ok(data) = frame.into_data() {
          if data.len() > MAX_UPSTREAM_BODY_BYTES.saturating_sub(bytes.len()) {
            return Err(HttpClientError::Decode("response exceeds 16 MiB".to_string()));
          }
          bytes.extend_from_slice(&data);
        }
      }
      if !status.is_success() {
        return Err(HttpClientError::UpstreamStatus {
          status: status.as_u16(),
          body: truncate_log(&String::from_utf8_lossy(&bytes), 500),
        });
      }
      debug!(%status, body_bytes = bytes.len(), "received upstream HTTP response");
      Ok(bytes.freeze())
    }).await.map_err(|_| HttpClientError::Timeout(timeout))?;
    if let Err(err) = &result {
      debug!(error = %err, "upstream HTTP request failed");
    }
    result
  }
}

/// RFC 3986 Query 编码，逐 UTF-8 字节处理并保留非保留字符。
pub fn percent_encode_query(input: &str) -> String {
  use std::fmt::Write;
  let mut output = String::new();
  for byte in input.bytes() {
    if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
      output.push(byte as char);
    } else {
      let _ = write!(output, "%{byte:02X}");
    }
  }
  output
}
