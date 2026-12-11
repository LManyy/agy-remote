//! ACP 核心层强类型错误定义。

use std::path::PathBuf;

use serde_json::Value;
use thiserror::Error;

/// ACP 协议与子进程传输层错误。
#[derive(Debug, Error)]
pub enum AcpError {
  /// 指定的工作目录不存在或不是有效目录。
  #[error("invalid working directory `{path}`: must exist and be a directory")]
  InvalidWorkingDir {
    /// 非法工作目录路径。
    path: PathBuf,
  },

  /// 子进程启动失败。
  #[error("failed to spawn process `{program}`: {source}")]
  SpawnFailed {
    program: String,
    #[source]
    source: std::io::Error,
  },

  /// 子进程管道读写或状态等待失败。
  #[error("process I/O error: {0}")]
  Io(#[from] std::io::Error),

  /// JSON-RPC 帧编解码失败。
  #[error("invalid JSON-RPC frame: {0}")]
  Serialization(#[from] serde_json::Error),

  /// 子进程标准输入已关闭，无法继续写入。
  #[error("process stdin is already closed")]
  StdinClosed,

  /// 底层传输已关闭（例如子进程异常退出导致 stdout EOF）。
  #[error("acp transport closed unexpectedly")]
  TransportClosed,

  /// 远端 Agent 返回标准 JSON-RPC 错误帧。
  #[error("json-rpc error ({code}): {message}")]
  JsonRpc {
    /// 标准 JSON-RPC 错误码。
    code: i64,
    /// 错误摘要信息。
    message: String,
    /// 可选附加错误数据。
    data: Option<Value>,
  },

  /// 协议响应格式不符合预期。
  #[error("acp protocol error: {0}")]
  Protocol(String),

  /// 请求等待响应超时。
  #[error("acp request timed out: {0}")]
  Timeout(String),

  /// 非法状态转移或协议约束违背。
  #[error("protocol state conflict: {0}")]
  ProtocolState(String),
}
