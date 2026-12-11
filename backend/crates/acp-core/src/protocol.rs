//! JSON-RPC 2.0 基础帧结构定义。

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// JSON-RPC 2.0 请求标识。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum JsonRpcId {
  /// 整型请求 ID。
  Number(i64),
  /// 字符串请求 ID。
  String(String),
}

/// JSON-RPC 2.0 错误对象。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonRpcError {
  /// 标准错误码。
  pub code: i64,
  /// 错误摘要信息。
  pub message: String,
  /// 可选附加数据。
  #[serde(skip_serializing_if = "Option::is_none")]
  pub data: Option<Value>,
}

/// JSON-RPC 2.0 通用帧（请求、响应或通知）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonRpcFrame {
  /// 固定为 `"2.0"`。
  pub jsonrpc: String,
  /// 请求或响应 ID；通知帧为 `None`。
  #[serde(skip_serializing_if = "Option::is_none")]
  pub id: Option<JsonRpcId>,
  /// 请求或通知方法名；响应帧为 `None`。
  #[serde(skip_serializing_if = "Option::is_none")]
  pub method: Option<String>,
  /// 请求或通知参数。
  #[serde(skip_serializing_if = "Option::is_none")]
  pub params: Option<Value>,
  /// 成功响应结果。
  #[serde(skip_serializing_if = "Option::is_none")]
  pub result: Option<Value>,
  /// 失败响应错误。
  #[serde(skip_serializing_if = "Option::is_none")]
  pub error: Option<JsonRpcError>,
}

impl JsonRpcFrame {
  /// 构造标准 JSON-RPC 2.0 通知帧。
  pub fn notification(method: impl Into<String>, params: Value) -> Self {
    Self {
      jsonrpc: "2.0".to_string(),
      id: None,
      method: Some(method.into()),
      params: Some(params),
      result: None,
      error: None,
    }
  }

  /// 构造标准 JSON-RPC 2.0 请求帧。
  pub fn request(id: JsonRpcId, method: impl Into<String>, params: Value) -> Self {
    Self {
      jsonrpc: "2.0".to_string(),
      id: Some(id),
      method: Some(method.into()),
      params: Some(params),
      result: None,
      error: None,
    }
  }
}
