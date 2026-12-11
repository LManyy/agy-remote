//! 基于隔离无头 `tmux` 的 `agy` TUI 进程生命周期管理与长文本剪贴板粘贴支持。

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tracing::{debug, info, warn};

use super::frame::{
  RawScreenSnapshot, TUI_RUNTIME_GEOMETRY, TuiFrame, is_supported_geometry, parse_tui_frame,
};
use super::{TuiError, dump_diag_snapshot};

/// 超过该字符数或含换行时改走隔离 `tmux` 剪贴板粘贴，避免逐字上屏过慢。
pub const PASTE_THRESHOLD_CHARS: usize = 128;

/// 渐进式轮询步进间隔序列（毫秒）。
const PROGRESSIVE_POLL_MS: [u64; 4] = [50, 100, 150, 250];

static NEXT_SOCKET_SEQ: AtomicU64 = AtomicU64::new(1);

/// 隔离无头 `tmux` 托管的 `agy` TUI 会话句柄。
pub struct TuiSession {
  /// 独立 `tmux -L` 套接字名称。
  socket: String,
  /// 目标列数。
  cols: usize,
  /// 目标行数。
  rows: usize,
  /// 诊断帧转储目录。
  diag_dir: PathBuf,
  /// 是否已完成显式清理。
  closed: bool,
}

impl TuiSession {
  /// 以生产运行固定尺寸（`400x100`）启动隔离 `agy` TUI 会话。
  pub async fn spawn(
    cwd: &Path,
    program: &str,
    args: &[&str],
    diag_dir: PathBuf,
  ) -> Result<Self, TuiError> {
    let (cols, rows) = TUI_RUNTIME_GEOMETRY;
    Self::spawn_with_geometry(cols, rows, cwd, program, args, diag_dir).await
  }

  /// 以显式白名单几何尺寸启动隔离 `agy` TUI 会话（供复核测试覆盖 `320x80`）。
  pub async fn spawn_with_geometry(
    cols: usize,
    rows: usize,
    cwd: &Path,
    program: &str,
    args: &[&str],
    diag_dir: PathBuf,
  ) -> Result<Self, TuiError> {
    if !is_supported_geometry(cols, rows) {
      return Err(TuiError::UnsupportedGeometry { cols, rows });
    }
    let seq = NEXT_SOCKET_SEQ.fetch_add(1, Ordering::Relaxed);
    let socket = format!("agy-remote-tui-{}-{seq}", std::process::id());
    let cols_s = cols.to_string();
    let rows_s = rows.to_string();
    let cwd_s = cwd.to_string_lossy().to_string();

    let mut cmd_args: Vec<&str> = vec![
      "-f",
      "/dev/null",
      "-L",
      &socket,
      "new-session",
      "-d",
      "-s",
      "main",
      "-x",
      &cols_s,
      "-y",
      &rows_s,
      "-c",
      &cwd_s,
      program,
    ];
    cmd_args.extend_from_slice(args);

    info!(
      socket = %socket,
      cols,
      rows,
      cwd = %cwd.display(),
      program = %program,
      "spawning isolated TUI session"
    );
    let output = Command::new("tmux")
      .args(&cmd_args)
      .output()
      .await
      .map_err(|err| TuiError::Process(format!("failed to execute tmux: {err}")))?;
    if !output.status.success() {
      let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
      return Err(TuiError::Process(format!(
        "tmux new-session failed (status={}): {stderr}",
        output.status
      )));
    }

    Ok(Self {
      socket,
      cols,
      rows,
      diag_dir,
      closed: false,
    })
  }

  /// 返回隔离套接字名称。
  pub fn socket(&self) -> &str {
    &self.socket
  }

  /// 返回诊断转储目录。
  pub fn diag_dir(&self) -> &Path {
    &self.diag_dir
  }

  /// 抓取当前屏幕原始纯文本行与硬件光标坐标。
  pub async fn capture_raw(&self) -> Result<RawScreenSnapshot, TuiError> {
    let meta_out = self
      .run_tmux(&[
        "display-message",
        "-p",
        "-t",
        "main:0.0",
        "#{pane_width} #{pane_height} #{cursor_x} #{cursor_y}",
      ])
      .await?;
    let parts: Vec<&str> = meta_out.split_whitespace().collect();
    if parts.len() != 4 {
      return Err(TuiError::Process(format!(
        "unexpected tmux geometry metadata: {meta_out:?}"
      )));
    }
    let cols = parts[0]
      .parse::<usize>()
      .map_err(|err| TuiError::Process(format!("invalid pane_width: {err}")))?;
    let rows = parts[1]
      .parse::<usize>()
      .map_err(|err| TuiError::Process(format!("invalid pane_height: {err}")))?;
    let cursor_x = parts[2]
      .parse::<usize>()
      .map_err(|err| TuiError::Process(format!("invalid cursor_x: {err}")))?;
    let cursor_y = parts[3]
      .parse::<usize>()
      .map_err(|err| TuiError::Process(format!("invalid cursor_y: {err}")))?;

    let pane_out = self
      .run_tmux(&["capture-pane", "-p", "-t", "main:0.0"])
      .await?;
    let mut lines: Vec<String> = pane_out.lines().map(ToString::to_string).collect();
    if lines.len() < rows {
      lines.resize(rows, String::new());
    } else if lines.len() > rows {
      lines.truncate(rows);
    }

    Ok(RawScreenSnapshot {
      cols,
      rows,
      cursor_x,
      cursor_y,
      lines,
    })
  }

  /// 抓取并严格解析当前帧；失败时自动转储诊断快照。
  pub async fn capture_frame(&self) -> Result<TuiFrame, TuiError> {
    let raw = self.capture_raw().await?;
    match parse_tui_frame(&raw) {
      // --- 帧解析成功 ---
      Ok(frame) => Ok(frame),
      // --- 帧结构异常，立即转储并报错 ---
      Err(err) => {
        dump_diag_snapshot(&self.diag_dir, &err.to_string(), &raw);
        Err(err)
      }
    }
  }

  /// 发送文本：短文本直接逐字上屏，长文本或含换行自动走隔离 `tmux` 剪贴板粘贴。
  pub async fn send_text_auto(&self, text: &str) -> Result<(), TuiError> {
    let char_count = text.chars().count();
    if char_count <= PASTE_THRESHOLD_CHARS && !text.contains('\n') {
      debug!(socket = %self.socket, chars = char_count, mode = "literal", "sending TUI text");
      self
        .run_tmux(&["send-keys", "-t", "main:0.0", "-l", "--", text])
        .await?;
      return Ok(());
    }

    debug!(socket = %self.socket, chars = char_count, mode = "paste_buffer", "sending TUI long text");
    let mut child = Command::new("tmux")
      .args([
        "-f",
        "/dev/null",
        "-L",
        &self.socket,
        "load-buffer",
        "-b",
        "agy_paste",
        "-",
      ])
      .stdin(Stdio::piped())
      .stdout(Stdio::null())
      .stderr(Stdio::piped())
      .spawn()
      .map_err(|err| TuiError::Process(format!("failed to spawn tmux load-buffer: {err}")))?;

    if let Some(mut stdin) = child.stdin.take() {
      stdin
        .write_all(text.as_bytes())
        .await
        .map_err(|err| TuiError::Process(format!("failed to write tmux paste buffer: {err}")))?;
      let _ = stdin.shutdown().await;
    }
    let output = child
      .wait_with_output()
      .await
      .map_err(|err| TuiError::Process(format!("failed waiting tmux load-buffer: {err}")))?;
    if !output.status.success() {
      let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
      return Err(TuiError::Process(format!(
        "tmux load-buffer failed: {stderr}"
      )));
    }
    self
      .run_tmux(&[
        "paste-buffer",
        "-p",
        "-d",
        "-b",
        "agy_paste",
        "-t",
        "main:0.0",
      ])
      .await?;
    Ok(())
  }

  /// 发送单个控制按键（如 `Enter`、`Escape`、`C-u`）。
  pub async fn send_key(&self, key: &str) -> Result<(), TuiError> {
    debug!(socket = %self.socket, key = %key, "sending TUI key");
    self.run_tmux(&["send-keys", "-t", "main:0.0", key]).await?;
    Ok(())
  }

  /// 渐进式轮询等待帧满足谓词条件（`50ms -> 100ms -> 150ms -> 250ms` 封顶）。
  pub async fn wait_frame_progressive<F>(
    &self,
    label: &str,
    timeout: Duration,
    mut predicate: F,
  ) -> Result<TuiFrame, TuiError>
  where
    F: FnMut(&TuiFrame) -> bool,
  {
    let deadline = Instant::now() + timeout;
    let mut step_idx = 0usize;
    let mut last_err: Option<String> = None;

    loop {
      let raw = self.capture_raw().await?;
      match parse_tui_frame(&raw) {
        // --- 帧锚定成功，执行谓词校验 ---
        Ok(frame) => {
          if predicate(&frame) {
            return Ok(frame);
          }
        }
        // --- 帧锚定暂未就绪（例如启动中），记录最近错误 ---
        Err(err) => {
          last_err = Some(err.to_string());
        }
      }

      if Instant::now() >= deadline {
        dump_diag_snapshot(&self.diag_dir, label, &raw);
        let detail = last_err
          .map(|err| format!("{label} (last_parse_err={err})"))
          .unwrap_or_else(|| label.to_string());
        return Err(TuiError::Timeout(detail));
      }

      let sleep_ms = PROGRESSIVE_POLL_MS[step_idx.min(PROGRESSIVE_POLL_MS.len() - 1)];
      step_idx += 1;
      tokio::time::sleep(Duration::from_millis(sleep_ms)).await;
    }
  }

  /// 检查底层隔离 `tmux` 会话是否仍存活。
  pub async fn is_alive(&self) -> bool {
    if self.closed {
      return false;
    }
    self
      .run_tmux(&["has-session", "-t", "main"])
      .await
      .is_ok()
  }

  /// 显式销毁隔离 `tmux` 服务并终止其托管的 `agy` 子进程。
  pub async fn shutdown(&mut self) {
    if self.closed {
      return;
    }
    self.closed = true;
    info!(socket = %self.socket, cols = self.cols, rows = self.rows, "shutting down isolated TUI session");
    let _ = Command::new("tmux")
      .args(["-f", "/dev/null", "-L", &self.socket, "kill-server"])
      .stdout(Stdio::null())
      .stderr(Stdio::null())
      .status()
      .await;
  }

  async fn run_tmux(&self, args: &[&str]) -> Result<String, TuiError> {
    let output = Command::new("tmux")
      .args(["-f", "/dev/null", "-L", &self.socket])
      .args(args)
      .output()
      .await
      .map_err(|err| TuiError::Process(format!("failed to invoke tmux: {err}")))?;
    if !output.status.success() {
      let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
      return Err(TuiError::Process(format!(
        "tmux {:?} failed (status={}): {stderr}",
        args.first().copied().unwrap_or(""),
        output.status
      )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
  }
}

impl Drop for TuiSession {
  fn drop(&mut self) {
    if self.closed {
      return;
    }
    self.closed = true;
    let status = std::process::Command::new("tmux")
      .args(["-f", "/dev/null", "-L", &self.socket, "kill-server"])
      .stdout(Stdio::null())
      .stderr(Stdio::null())
      .status();
    if let Err(err) = status {
      warn!(socket = %self.socket, error = %err, "drop cleanup failed to kill isolated tmux server");
    }
  }
}
