//! 短生命周期隔离 TUI `/undo` 单轮回滚执行器：严格字面精确匹配，单次操作完成后立即关闭会话。

use std::path::Path;
use std::time::Duration;

use tracing::{info, warn};

use super::frame::TuiFrame;
use super::guard::ensure_clean_idle_before_command;
use super::session::TuiSession;
use super::{TuiError, dump_diag_snapshot};

const REWIND_HEADER_EXACT: &str = "Rewind Conversation";
const REWIND_CURRENT_EXACT: &str = "> (current)";
const REWIND_FOOTER_EXACT: &str = "Keyboard: ↑/↓ Navigate  enter Select  esc Cancel";

/// 在独立隔离 `tmux` 中打开目标会话并执行一次 `/undo`（仅回滚最后 1 轮），确认完成后立即关闭临时会话。
pub async fn undo_last_turn_via_tui(
  session_id: &str,
  cwd: &Path,
  diag_dir: &Path,
) -> Result<(), TuiError> {
  info!(
    session_id = %session_id,
    cwd = %cwd.display(),
    "starting isolated TUI /undo"
  );

  let mut session = TuiSession::spawn(
    cwd,
    "agy",
    &["--conversation", session_id],
    diag_dir.to_path_buf(),
  )
  .await?;

  let result = execute_single_undo_on_session(&session).await;
  if result.is_err()
    && let Ok(raw) = session.capture_raw().await
  {
    dump_diag_snapshot(session.diag_dir(), "undo_failed", &raw);
  }
  // 无论成功或失败，单次操作后立刻关闭临时 TUI 会话（不管输入框中残留的回填文字）。
  session.shutdown().await;

  match result {
    Ok(()) => {
      info!(session_id = %session_id, "isolated TUI /undo confirmed");
      Ok(())
    }
    Err(err) => {
      warn!(session_id = %session_id, error = %err, "isolated TUI /undo failed");
      Err(err)
    }
  }
}

fn has_exact_trimmed_line(frame: &TuiFrame, expected: &str) -> bool {
  frame
    .footer_lines
    .iter()
    .chain(frame.history_lines.iter())
    .chain(frame.input_lines.iter())
    .any(|line| line.trim() == expected)
}

fn is_rewind_menu_open(frame: &TuiFrame) -> bool {
  has_exact_trimmed_line(frame, REWIND_HEADER_EXACT)
    && has_exact_trimmed_line(frame, REWIND_CURRENT_EXACT)
    && has_exact_trimmed_line(frame, REWIND_FOOTER_EXACT)
}

fn is_rewind_menu_closed(frame: &TuiFrame) -> bool {
  !has_exact_trimmed_line(frame, REWIND_HEADER_EXACT)
    && !has_exact_trimmed_line(frame, REWIND_FOOTER_EXACT)
}

fn has_restored_input_draft(frame: &TuiFrame) -> bool {
  let joined = frame.input_lines.join("\n");
  let trimmed = joined.trim();
  if trimmed.is_empty() || trimmed == ">" {
    return false;
  }
  if trimmed.contains("Auto mode:")
    || trimmed.contains("Ask anything")
    || trimmed.contains("shift+tab to cycle")
  {
    return false;
  }
  true
}

async fn execute_single_undo_on_session(session: &TuiSession) -> Result<(), TuiError> {
  session
    .wait_frame_progressive(
      "wait /undo TUI session clean idle",
      Duration::from_secs(20),
      TuiFrame::is_clean_idle,
    )
    .await?;

  ensure_clean_idle_before_command(session).await?;

  session.send_text_auto("/undo").await?;
  tokio::time::sleep(Duration::from_millis(250)).await;
  session.send_key("Enter").await?;

  // 1. 精确匹配 Rewind Conversation 菜单就绪（不使用正则）
  session
    .wait_frame_progressive(
      "wait exact Rewind Conversation menu",
      Duration::from_secs(10),
      is_rewind_menu_open,
    )
    .await?;

  // 2. 选中最后 1 轮，先检查是否被 agy 标记为不可回滚（can't rewind here），再决定是否回车确认
  session.send_key("Up").await?;
  tokio::time::sleep(Duration::from_millis(250)).await;
  let after_up = session.capture_frame().await?;
  if after_up
    .footer_lines
    .iter()
    .chain(after_up.history_lines.iter())
    .chain(after_up.input_lines.iter())
    .any(|line| line.contains("can't rewind here"))
  {
    let _ = session.send_key("Escape").await;
    return Err(TuiError::InvalidInput(
      "当前检查点已被 agy 压缩清理（can't rewind here），无法执行 /undo".to_string(),
    ));
  }
  session.send_key("Enter").await?;

  // 3. 精确匹配菜单消失且回到空闲态（或输入框出现回填草稿）
  // agy v1.6.1 回滚成功后输入框可能恢复为空占位符，不再强依赖输入框草稿
  let settled = session
    .wait_frame_progressive(
      "confirm /undo menu closed and settled",
      Duration::from_secs(12),
      |f| is_rewind_menu_closed(f) && (f.is_clean_idle() || has_restored_input_draft(f)),
    )
    .await?;

  // 4. 间隔 300ms 二次采样，确认画面已完全稳定
  tokio::time::sleep(Duration::from_millis(300)).await;
  let verify = session.capture_frame().await?;
  if !is_rewind_menu_closed(&verify) || !has_restored_input_draft(&verify) {
    return Err(TuiError::Timeout("verify stable post-/undo screen".to_string()));
  }
  if settled.history_lines != verify.history_lines || settled.input_lines != verify.input_lines {
    tokio::time::sleep(Duration::from_millis(300)).await;
    let verify2 = session.capture_frame().await?;
    if !is_rewind_menu_closed(&verify2) || !has_restored_input_draft(&verify2) {
      return Err(TuiError::Timeout("verify stable post-/undo screen (retry)".to_string()));
    }
  }

  Ok(())
}
