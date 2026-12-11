//! 产物 Markdown 文档与媒体文件只读预览（严格目录白名单 + 体积上限）。

use std::fs;
use std::path::{Path, PathBuf};

use tracing::{debug, warn};

use crate::error::ExtensionError;

/// 单文件只读预览最大体积上限（5 MiB）。
const MAX_ARTIFACT_BYTES: u64 = 5 * 1024 * 1024;

/// 校验目标路径位于允许的白名单目录内（`~/.gemini/.../brain/`、`session_cwd` 或 `uploads_dir`）。
pub fn validate_readonly_path(
  target: &Path,
  gemini_dir: &Path,
  session_cwd: Option<&Path>,
  uploads_dir: Option<&Path>,
) -> Result<PathBuf, ExtensionError> {
  if !target.exists() {
    return Err(ExtensionError::NotFound(target.display().to_string()));
  }
  let canonical = fs::canonicalize(target)?;

  let mut allowed_roots = vec![
    gemini_dir.join("antigravity-cli/brain"),
    gemini_dir.join("antigravity/brain"),
  ];
  if let Some(cwd) = session_cwd {
    allowed_roots.push(cwd.to_path_buf());
  }
  if let Some(uploads) = uploads_dir {
    allowed_roots.push(uploads.to_path_buf());
  }

  for root in allowed_roots {
    if let Ok(canon_root) = fs::canonicalize(&root)
      && canonical.starts_with(&canon_root)
    {
      debug!(path = %canonical.display(), "readonly path validated");
      return Ok(canonical);
    }
  }

  warn!(path = %canonical.display(), "blocked readonly path outside allowlist");
  Err(ExtensionError::Forbidden(canonical.display().to_string()))
}

/// 在白名单校验通过后只读读取 Markdown 文本内容（上限 5 MiB）。
pub fn read_artifact_markdown(
  target: &Path,
  gemini_dir: &Path,
  session_cwd: Option<&Path>,
) -> Result<String, ExtensionError> {
  let canonical = validate_readonly_path(target, gemini_dir, session_cwd, None)?;
  let meta = fs::metadata(&canonical)?;
  if meta.len() > MAX_ARTIFACT_BYTES {
    warn!(path = %canonical.display(), bytes = meta.len(), "artifact exceeds 5MiB limit");
    return Err(ExtensionError::TooLarge(meta.len()));
  }
  let text = fs::read_to_string(&canonical)?;
  debug!(path = %canonical.display(), bytes = text.len(), "artifact markdown read");
  Ok(text)
}
