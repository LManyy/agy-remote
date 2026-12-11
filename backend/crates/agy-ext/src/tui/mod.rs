//! `agy` TUI 精确采集与交互框架：零颜色依赖、严格几何锚定与 Fail-Fast 诊断转储。

pub mod frame;
pub mod guard;
pub mod quota;
pub mod rename;
pub mod session;
pub mod undo;

use std::fs;
use std::path::{Path, PathBuf};

use chrono::Utc;
use serde::Serialize;
use thiserror::Error;
use tracing::warn;

pub use frame::{
  RawScreenSnapshot, TUI_RUNTIME_GEOMETRY, TUI_VERIFY_GEOMETRY, TuiFrame, UiFocusState,
  is_supported_geometry, parse_tui_frame,
};
pub use quota::{
  QuotaCollector, QuotaGroupInfo, QuotaSnapshot, USE_CLI_JSON_QUOTA, parse_cli_usage_json,
  parse_usage_panel,
};
pub use rename::{rename_conversation_via_tui, validate_rename_title};
pub use session::{PASTE_THRESHOLD_CHARS, TuiSession};
pub use undo::undo_last_turn_via_tui;

/// 诊断快照保留上限。
const MAX_DIAG_FILES: usize = 20;

/// TUI 采集与解析错误（严格 Fail-Fast，不降级模糊匹配）。
#[derive(Debug, Error)]
pub enum TuiError {
  /// 终端尺寸不在受支持白名单（运行固定 400x100，复核 320x80）。
  #[error("unsupported TUI geometry: {cols}x{rows} (only 400x100 and 320x80 are supported)")]
  UnsupportedGeometry {
    /// 当前列数。
    cols: usize,
    /// 当前行数。
    rows: usize,
  },
  /// 未找到满足几何不变量的输入框上下全宽横线对。
  #[error("input anchor rules not found (rules={rules:?})")]
  InputAnchorNotFound {
    /// 屏幕中全部全宽横线行号。
    rules: Vec<usize>,
  },
  /// 命中多组输入框横线对，存在歧义拒绝猜测。
  #[error("ambiguous input anchor candidates: {candidates:?}")]
  AmbiguousInputAnchor {
    /// 冲突候选对列表。
    candidates: Vec<(usize, usize)>,
  },
  /// 输入框下横线下方出现超出预期的多条全宽横线。
  #[error("unexpected extra full-width rules below input box: {extra_rules:?}")]
  UnexpectedExtraRules {
    /// 额外全宽横线行号。
    extra_rules: Vec<usize>,
  },
  /// 当前帧未处于预期的空闲或面板焦点状态。
  #[error("unexpected TUI state: expected {expected}, got {actual}")]
  UnexpectedState {
    /// 期望状态说明。
    expected: String,
    /// 实际状态说明。
    actual: String,
  },
  /// 信息面板或内联命令返回结构与规范不符（需要适配）。
  #[error("unexpected TUI panel or output layout: {0}")]
  UnexpectedLayout(String),
  /// 等待帧进入目标状态超时。
  #[error("timed out waiting for TUI state: {0}")]
  Timeout(String),
  /// 输入参数不合法。
  #[error("invalid TUI argument: {0}")]
  InvalidInput(String),
  /// 底层 tmux 或子进程调用失败。
  #[error("TUI backend process failed: {0}")]
  Process(String),
}

/// 写入诊断目录的非空行记录。
#[derive(Debug, Serialize)]
struct DiagLine<'a> {
  row: usize,
  len: usize,
  text: &'a str,
}

/// 诊断帧 JSON 结构。
#[derive(Debug, Serialize)]
struct DiagSnapshot<'a> {
  timestamp: String,
  reason: &'a str,
  cols: usize,
  rows: usize,
  cursor_x: usize,
  cursor_y: usize,
  non_empty_lines: Vec<DiagLine<'a>>,
}

/// 将异常帧转储至指定诊断目录（保留最近 `MAX_DIAG_FILES` 份），返回写入路径。
pub fn dump_diag_snapshot(
  diag_dir: &Path,
  reason: &str,
  snap: &RawScreenSnapshot,
) -> Option<PathBuf> {
  if let Err(err) = fs::create_dir_all(diag_dir) {
    warn!(dir = %diag_dir.display(), error = %err, "failed to create TUI diag directory");
    return None;
  }
  let ts = Utc::now().format("%Y%m%dT%H%M%S%.3fZ").to_string();
  let file_path = diag_dir.join(format!("tui_err_{ts}.json"));
  let non_empty_lines: Vec<DiagLine<'_>> = snap
    .lines
    .iter()
    .enumerate()
    .filter(|(_, line)| !line.trim().is_empty())
    .map(|(row, line)| DiagLine {
      row,
      len: line.chars().count(),
      text: line.as_str(),
    })
    .collect();
  let payload = DiagSnapshot {
    timestamp: ts,
    reason,
    cols: snap.cols,
    rows: snap.rows,
    cursor_x: snap.cursor_x,
    cursor_y: snap.cursor_y,
    non_empty_lines,
  };
  match serde_json::to_vec_pretty(&payload) {
    // --- 序列化成功并写入磁盘 ---
    Ok(bytes) => {
      if let Err(err) = fs::write(&file_path, bytes) {
        warn!(path = %file_path.display(), error = %err, "failed to write TUI diag snapshot");
        return None;
      }
      prune_old_diag_files(diag_dir);
      warn!(path = %file_path.display(), %reason, "dumped TUI diagnostic snapshot");
      Some(file_path)
    }
    // --- 序列化失败 ---
    Err(err) => {
      warn!(error = %err, "failed to serialize TUI diag snapshot");
      None
    }
  }
}

fn prune_old_diag_files(diag_dir: &Path) {
  let Ok(entries) = fs::read_dir(diag_dir) else {
    return;
  };
  let mut files: Vec<PathBuf> = entries
    .flatten()
    .map(|entry| entry.path())
    .filter(|path| {
      path
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with("tui_err_") && name.ends_with(".json"))
    })
    .collect();
  if files.len() <= MAX_DIAG_FILES {
    return;
  }
  files.sort();
  let remove_count = files.len().saturating_sub(MAX_DIAG_FILES);
  for stale in files.into_iter().take(remove_count) {
    let _ = fs::remove_file(stale);
  }
}
