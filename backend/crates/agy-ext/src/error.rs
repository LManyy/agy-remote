//! agy 扩展层错误定义。

use thiserror::Error;

/// 扩展层只读数据访问错误。
#[derive(Debug, Error)]
pub enum ExtensionError {
  /// 目标资源不可用或暂未实现。
  #[error("extension capability unavailable: {0}")]
  Unavailable(String),

  /// 请求路径越界或不在允许的白名单目录内（映射 HTTP 403）。
  #[error("forbidden path access: {0}")]
  Forbidden(String),

  /// 目标文件或资源不存在（映射 HTTP 404）。
  #[error("resource not found: {0}")]
  NotFound(String),

  /// 文件体积超过只读预览上限。
  #[error("file size exceeds limit ({0} bytes)")]
  TooLarge(u64),

  /// 只读 SQLite 访问错误。
  #[error("readonly database error: {0}")]
  Database(String),

  /// 文件系统或只读存储访问错误。
  #[error("extension I/O error: {0}")]
  Io(#[from] std::io::Error),
}
