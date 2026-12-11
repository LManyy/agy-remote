//! TUI 交互前/后结构守卫：`"No matches"` 恢复与失败/超时 `Escape` 兜底。

use std::time::Duration;

use tracing::{debug, warn};

use super::frame::TuiFrame;
use super::session::TuiSession;
use super::{TuiError, dump_diag_snapshot};

/// 发送任何命令前，严格确保当前帧处于无草稿、无展开面板的干净空闲态。
/// 若检测到底部存在 `"No matches"` 弹层，先兜底发送一次 `Escape` 尝试恢复；仍无法恢复则报错。
pub async fn ensure_clean_idle_before_command(session: &TuiSession) -> Result<TuiFrame, TuiError> {
  let frame = session.capture_frame().await?;
  if frame.is_clean_idle() {
    return Ok(frame);
  }

  if frame.has_no_matches_popup() {
    warn!(
      socket = %session.socket(),
      "detected 'No matches' popup before TUI command, sending Escape to recover"
    );
    session.send_key("Escape").await?;
    let recovered = session
      .wait_frame_progressive(
        "recover from 'No matches' popup",
        Duration::from_millis(1500),
        TuiFrame::is_clean_idle,
      )
      .await;
    if let Ok(clean) = recovered {
      return Ok(clean);
    }
  }

  if let Ok(raw) = session.capture_raw().await {
    dump_diag_snapshot(session.diag_dir(), "pre_command_not_clean_idle", &raw);
  }
  Err(TuiError::UnexpectedState {
    expected: "IdleEmpty with 2 footer lines".to_string(),
    actual: format!(
      "focus={:?}, footer_lines={}",
      frame.focus_state,
      frame.footer_lines.len()
    ),
  })
}

/// 命令执行失败或超时时，兜底发送一次 `Escape` 防止停留在展开面板。
pub async fn recover_escape_after_failure(session: &TuiSession) {
  warn!(
    socket = %session.socket(),
    "sending fallback Escape after TUI command failure or timeout"
  );
  if let Err(err) = session.send_key("Escape").await {
    debug!(socket = %session.socket(), error = %err, "fallback Escape failed");
  }
}

/// 命令执行结束后，按需发送 `Escape` 并严格断言帧回归干净空闲态。
pub async fn assert_returned_clean_idle(
  session: &TuiSession,
  send_escape: bool,
  timeout: Duration,
) -> Result<TuiFrame, TuiError> {
  if send_escape {
    session.send_key("Escape").await?;
  }
  session
    .wait_frame_progressive(
      "return to clean idle after TUI command",
      timeout,
      TuiFrame::is_clean_idle,
    )
    .await
}
