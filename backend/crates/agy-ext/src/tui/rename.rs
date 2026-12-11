//! 短生命周期隔离 TUI `/rename` 执行器：精确校验回写反馈并与活跃 `Idle` ACP 共存无抢占。

use std::path::Path;
use std::time::Duration;

use tracing::{info, warn};

use super::frame::TuiFrame;
use super::guard::{ensure_clean_idle_before_command, recover_escape_after_failure};
use super::session::TuiSession;
use super::{TuiError, dump_diag_snapshot};

/// 会话重命名标题最大字符长度。
pub const MAX_RENAME_TITLE_CHARS: usize = 120;

/// 校验并规范化会话重命名标题（禁止空串、换行与控制字符、超长文本）。
pub fn validate_rename_title(raw: &str) -> Result<String, TuiError> {
  if raw.chars().any(|c| c.is_control()) {
    return Err(TuiError::InvalidInput(
      "会话标题不能包含换行符或控制字符".to_string(),
    ));
  }
  let trimmed = raw.trim();
  if trimmed.is_empty() {
    return Err(TuiError::InvalidInput("会话标题不能为空".to_string()));
  }
  if trimmed.chars().count() > MAX_RENAME_TITLE_CHARS {
    return Err(TuiError::InvalidInput(format!(
      "会话标题长度不能超过 {MAX_RENAME_TITLE_CHARS} 个字符"
    )));
  }
  Ok(trimmed.to_string())
}

/// 在独立 `400x100` 隔离 `tmux` 中执行 `agy --conversation <session_id>` 并内联 `/rename <title>`。
pub async fn rename_conversation_via_tui(
  session_id: &str,
  cwd: &Path,
  raw_title: &str,
  diag_dir: &Path,
) -> Result<String, TuiError> {
  let title = validate_rename_title(raw_title)?;
  info!(
    session_id = %session_id,
    cwd = %cwd.display(),
    title = %title,
    "starting isolated TUI /rename sync"
  );

  let mut session = TuiSession::spawn(
    cwd,
    "agy",
    &["--conversation", session_id],
    diag_dir.to_path_buf(),
  )
  .await?;

  let result = execute_rename_on_session(&session, &title).await;
  session.shutdown().await;

  match result {
    // --- 回写成功 ---
    Ok(()) => {
      info!(session_id = %session_id, title = %title, "isolated TUI /rename confirmed");
      Ok(title)
    }
    // --- 回写失败 ---
    Err(err) => {
      warn!(session_id = %session_id, error = %err, "isolated TUI /rename failed");
      Err(err)
    }
  }
}

/// 在已打开目标会话的 `TuiSession` 上执行 `/rename` 并精确验证内联反馈行。
pub async fn execute_rename_on_session(
  session: &TuiSession,
  title: &str,
) -> Result<(), TuiError> {
  session
    .wait_frame_progressive(
      "wait /rename TUI session clean idle",
      Duration::from_secs(20),
      TuiFrame::is_clean_idle,
    )
    .await?;

  ensure_clean_idle_before_command(session).await?;
  let command_text = format!("/rename {title}");
  session.send_text_auto(&command_text).await?;
  tokio::time::sleep(Duration::from_millis(250)).await;
  session.send_key("Enter").await?;

  let expected_suffix = format!("Conversation renamed to: {title}");
  let wait_result = session
    .wait_frame_progressive("confirm /rename output", Duration::from_secs(10), |frame| {
      frame.is_clean_idle() && has_rename_confirmation(&frame.history_lines, &expected_suffix)
    })
    .await;

  if let Err(err) = wait_result {
    if let Ok(raw) = session.capture_raw().await {
      dump_diag_snapshot(session.diag_dir(), "rename_confirmation_failed", &raw);
    }
    recover_escape_after_failure(session).await;
    return Err(err);
  }
  Ok(())
}

/// 精确校验历史输出区最后一个合法 `> /rename` 行的紧邻下一行是否为 `⎿  Conversation renamed to: <title>`。
pub fn has_rename_confirmation(history_lines: &[String], expected_suffix: &str) -> bool {
  for idx in (0..history_lines.len()).rev() {
    let trimmed = history_lines[idx].trim_start();
    if trimmed.is_empty() || !trimmed.starts_with("> /rename") {
      continue;
    }
    if idx > 0 && history_lines[idx - 1].trim_start().starts_with('─') {
      continue;
    }
    return history_lines
      .get(idx + 1)
      .and_then(|next| next.trim_start().strip_prefix('⎿'))
      .map(str::trim)
      == Some(expected_suffix);
  }
  false
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn rename_title_validation_and_confirmation_check() {
    assert_eq!(validate_rename_title("  测试标题  ").ok().as_deref(), Some("测试标题"));
    assert!(validate_rename_title("").is_err());
    assert!(validate_rename_title("line1\nline2").is_err());
    assert!(validate_rename_title(&"a".repeat(121)).is_err());

    // 空会话顶部输出 + 86 行底部空白填充
    let mut empty_session = vec![
      "".to_string(),
      "> /rename".to_string(),
      "  ⎿  Conversation renamed to: dolphin问题".to_string(),
    ];
    empty_session.extend(std::iter::repeat_n(String::new(), 86));
    assert!(has_rename_confirmation(
      &empty_session,
      "Conversation renamed to: dolphin问题"
    ));
    assert!(!has_rename_confirmation(
      &empty_session,
      "Conversation renamed to: 旧标题"
    ));

    // 历史存在旧确认行，但最后一个 > /rename 尚未确认或标题不一致时必须返回 false
    let stale_history = vec![
      "> /rename".to_string(),
      "  ⎿  Conversation renamed to: 新标题".to_string(),
      "普通对话".to_string(),
      "> /rename".to_string(),
      "  ⎿  Conversation renamed to: 另一标题".to_string(),
    ];
    assert!(!has_rename_confirmation(
      &stale_history,
      "Conversation renamed to: 新标题"
    ));
    assert!(has_rename_confirmation(
      &stale_history,
      "Conversation renamed to: 另一标题"
    ));

    // 上一行为横线时跳过，不误匹配输入区行
    let with_rule = vec![
      "──────────".to_string(),
      "> /rename".to_string(),
      "  ⎿  Conversation renamed to: 误匹配".to_string(),
    ];
    assert!(!has_rename_confirmation(
      &with_rule,
      "Conversation renamed to: 误匹配"
    ));
  }
}
