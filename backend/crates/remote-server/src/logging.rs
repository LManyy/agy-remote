//! 结构化日志初始化：控制台输出 + 按日轮转文件 + 异步批量 SQLite `service_logs` 入库与定容清理。

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result};
use chrono::Utc;
use tokio::sync::mpsc;
use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::layer::{Context as LayerContext, SubscriberExt};
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, Layer, fmt};

use crate::storage::{NewServiceLog, Storage};

/// 磁盘日志保留天数与总大小上限（7 天 / 50 MiB）。
const MAX_LOG_FILE_AGE_SECS: u64 = 7 * 24 * 3600;
const MAX_LOG_DIR_BYTES: u64 = 50 * 1024 * 1024;

/// 日志字段安全截断：防止长文本、base64 或大 JSON 刷屏，超长追加总字符长度说明。
pub fn truncate_log(raw: &str, max_chars: usize) -> String {
  let count = raw.chars().count();
  if count <= max_chars {
    return raw.to_string();
  }
  let head: String = raw.chars().take(max_chars).collect();
  format!("{head}...(len={count})")
}

/// 日志后台写入守护句柄；持有至进程退出前确保缓冲刷新。
pub struct LogGuard {
  _file_guard: WorkerGuard,
}

/// 异步批量写入 `service_logs` 的 `tracing::Layer`（分离 INFO 与 WARN/ERROR 通道优先保护告警）。
pub struct SqliteLogLayer {
  info_tx: mpsc::Sender<NewServiceLog>,
  alert_tx: mpsc::Sender<NewServiceLog>,
}

impl SqliteLogLayer {
  /// 创建异步日志层并启动独立批写协程（每 50 条或 500ms 批量事务落库）。
  pub fn spawn(storage: Arc<Storage>, max_rows: usize, max_bytes: u64) -> Self {
    let (info_tx, mut info_rx) = mpsc::channel::<NewServiceLog>(256);
    let (alert_tx, mut alert_rx) = mpsc::channel::<NewServiceLog>(256);
    tokio::spawn(async move {
      let mut batch: Vec<NewServiceLog> = Vec::with_capacity(50);
      let mut ticker = tokio::time::interval(Duration::from_millis(500));
      loop {
        tokio::select! {
          biased;

          // --- 优先消费 WARN/ERROR 日志 ---
          item = alert_rx.recv() => {
            match item {
              // --- 加入批处理缓冲 ---
              Some(entry) => {
                batch.push(entry);
                if batch.len() >= 50 {
                  let _ = storage.insert_service_logs_batch(&batch, max_rows, max_bytes);
                  batch.clear();
                }
              }
              // --- 通道关闭前刷新剩余日志 ---
              None => {
                if !batch.is_empty() {
                  let _ = storage.insert_service_logs_batch(&batch, max_rows, max_bytes);
                }
                break;
              }
            }
          }

          // --- 消费 INFO 日志 ---
          item = info_rx.recv() => {
            if let Some(entry) = item {
              batch.push(entry);
              if batch.len() >= 50 {
                let _ = storage.insert_service_logs_batch(&batch, max_rows, max_bytes);
                batch.clear();
              }
            }
          }

          // --- 周期 500ms 刷盘 ---
          _ = ticker.tick() => {
            if !batch.is_empty() {
              let _ = storage.insert_service_logs_batch(&batch, max_rows, max_bytes);
              batch.clear();
            }
          }
        }
      }
    });
    Self { info_tx, alert_tx }
  }
}

#[derive(Default)]
struct MessageVisitor {
  message: String,
  session_id: Option<String>,
}

impl Visit for MessageVisitor {
  fn record_str(&mut self, field: &Field, value: &str) {
    if field.name() == "message" {
      self.message = value.to_string();
    } else if field.name() == "session_id" {
      self.session_id = Some(value.to_string());
    } else {
      if !self.message.is_empty() {
        self.message.push(' ');
      }
      self.message.push_str(&format!("{}={}", field.name(), value));
    }
  }

  fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
    if field.name() == "message" {
      self.message = format!("{value:?}");
    } else if field.name() == "session_id" {
      self.session_id = Some(format!("{value:?}").trim_matches('"').to_string());
    } else {
      if !self.message.is_empty() {
        self.message.push(' ');
      }
      self.message.push_str(&format!("{}={:?}", field.name(), value));
    }
  }
}

impl<S: Subscriber> Layer<S> for SqliteLogLayer {
  fn on_event(&self, event: &Event<'_>, _ctx: LayerContext<'_, S>) {
    let meta = event.metadata();
    let level = match *meta.level() {
      // --- ERROR 级别 ---
      Level::ERROR => "error",
      // --- WARN 级别 ---
      Level::WARN => "warn",
      // --- INFO 级别 ---
      Level::INFO => "info",
      // --- DEBUG/TRACE 不入库 ---
      _ => return,
    };

    let mut visitor = MessageVisitor::default();
    event.record(&mut visitor);

    let target = match (meta.file(), meta.line()) {
      // --- 同时包含文件名与行号 ---
      (Some(file), Some(line)) => format!("{} ({file}:{line})", meta.target()),
      // --- 仅包含文件名 ---
      (Some(file), None) => format!("{} ({file})", meta.target()),
      // --- 无源码位置元信息 ---
      _ => meta.target().to_string(),
    };

    let entry = NewServiceLog {
      level: level.to_string(),
      target,
      session_id: visitor.session_id,
      message: visitor.message,
      unread: level == "error",
      created_at: Utc::now().to_rfc3339(),
    };

    // R7: WARN/ERROR 走独立高优通道，避免高并发 INFO 日志挤占丢失告警。
    if level == "info" {
      let _ = self.info_tx.try_send(entry);
    } else {
      let _ = self.alert_tx.try_send(entry);
    }
  }
}

/// 初始化全局 tracing 订阅器（可选挂载 `SqliteLogLayer`）。
pub fn init_logging(
  log_dir: &Path,
  sqlite_layer: Option<SqliteLogLayer>,
) -> Result<LogGuard> {
  fs::create_dir_all(log_dir)
    .with_context(|| format!("failed to create log directory {}", log_dir.display()))?;
  cleanup_old_log_files(log_dir, MAX_LOG_FILE_AGE_SECS, MAX_LOG_DIR_BYTES);

  let file_appender = tracing_appender::rolling::daily(log_dir, "agy-remote.log");
  let (non_blocking, file_guard) = tracing_appender::non_blocking(file_appender);

  let env_filter = EnvFilter::try_from_default_env()
    .unwrap_or_else(|_| EnvFilter::new("info,remote_server=debug,acp_core=debug,agy_ext=debug"));

  let stdout_layer = fmt::layer()
    .with_target(true)
    .with_file(true)
    .with_line_number(true)
    .with_ansi(true);
  let file_layer = fmt::layer()
    .with_target(true)
    .with_file(true)
    .with_line_number(true)
    .with_ansi(false)
    .with_writer(non_blocking);

  tracing_subscriber::registry()
    .with(env_filter)
    .with(stdout_layer)
    .with(file_layer)
    .with(sqlite_layer)
    .try_init()
    .context("failed to initialize tracing subscriber")?;

  Ok(LogGuard {
    _file_guard: file_guard,
  })
}

/// 按保留天数与总大小上限清理 `<data_dir>/logs/agy-remote.log.*` 旧磁盘文件。
pub fn cleanup_old_log_files(log_dir: &Path, max_age_secs: u64, max_total_bytes: u64) {
  let Ok(entries) = fs::read_dir(log_dir) else {
    return;
  };
  let now = SystemTime::now();
  let mut files: Vec<(std::path::PathBuf, SystemTime, u64)> = Vec::new();

  for entry in entries.flatten() {
    let path = entry.path();
    if !path.is_file() {
      continue;
    }
    let Ok(meta) = entry.metadata() else {
      continue;
    };
    let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
    if now
      .duration_since(mtime)
      .is_ok_and(|age| age.as_secs() > max_age_secs)
    {
      let _ = fs::remove_file(&path);
      continue;
    }
    files.push((path, mtime, meta.len()));
  }

  files.sort_by_key(|(_, mtime, _)| *mtime);
  let mut total_bytes: u64 = files.iter().map(|(_, _, sz)| *sz).sum();
  for (path, _, sz) in files {
    if total_bytes <= max_total_bytes {
      break;
    }
    if fs::remove_file(&path).is_ok() {
      total_bytes = total_bytes.saturating_sub(sz);
    }
  }
}
