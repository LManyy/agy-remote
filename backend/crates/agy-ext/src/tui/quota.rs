//! 账号 5h / 7d 配额采集：主路径常驻空会话 TUI `/usage` 精确解析，备用路径 `agy -p "/usage" --output-format json`。

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::process::Command;
use tokio::sync::Mutex;
use tracing::{debug, error, info, warn};

use super::frame::{TuiFrame, UiFocusState};
use super::guard::{
  assert_returned_clean_idle, ensure_clean_idle_before_command, recover_escape_after_failure,
};
use super::session::TuiSession;
use super::{TuiError, dump_diag_snapshot};

/// 备用硬编码开关：默认 `false`（走常驻 `400x100` 空会话 TUI `/usage` 面板精确解析）；
/// 如需切换为 CLI JSON 备用实现，将该常量改为 `true` 并取消下方备用分支注释即可。
pub const USE_CLI_JSON_QUOTA: bool = false;

/// 配额缓存有效期（秒）。
const QUOTA_CACHE_TTL_SECS: u64 = 60;

/// 单个模型分组配额详情。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct QuotaGroupInfo {
  /// 分组名称（如 `"GEMINI MODELS"` / `"CLAUDE AND GPT MODELS"`）。
  pub name: String,
  /// 5 小时窗口剩余百分比（`0.0 ~ 100.0`）。
  pub five_hour_pct: Option<f64>,
  /// 7 天窗口剩余百分比（`0.0 ~ 100.0`）。
  pub weekly_pct: Option<f64>,
  /// 5 小时重置倒计时文本（如 `"4h 49m"`）。
  pub five_hour_reset: String,
  /// 7 天重置倒计时文本（如 `"6d 16h 57m"`）。
  pub weekly_reset: String,
  /// 5 小时重置 Unix 秒级时间戳。
  pub five_hour_reset_at: Option<i64>,
  /// 7 天重置 Unix 秒级时间戳。
  pub weekly_reset_at: Option<i64>,
}

/// 面向前端 `QuotaInfo` 的标准化配额快照。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct QuotaSnapshot {
  /// 主分组（Gemini）5 小时剩余百分比。
  pub five_hour_pct: Option<f64>,
  /// 主分组（Gemini）7 天剩余百分比。
  pub weekly_pct: Option<f64>,
  /// 5 小时重置 Unix 秒级时间戳。
  pub five_hour_reset_at: Option<i64>,
  /// 7 天重置 Unix 秒级时间戳。
  pub weekly_reset_at: Option<i64>,
  /// 5 小时重置倒计时显示文本。
  pub five_hour_reset: String,
  /// 7 天重置倒计时显示文本。
  pub weekly_reset: String,
  /// 采集完成 Unix 秒级时间戳。
  pub updated_at: i64,
  /// 全部分组配额明细。
  pub groups: Vec<QuotaGroupInfo>,
}

/// 配额采集结果（包含缓存陈旧与非阻断错误信息）。
#[derive(Debug, Clone, Serialize)]
pub struct QuotaFetchOutcome {
  /// 当前可用配额（首次失败时为 `None`）。
  pub quota: Option<QuotaSnapshot>,
  /// 是否为过期缓存兜底返回。
  pub stale: bool,
  /// 采集失败时的非阻断错误说明。
  pub error: Option<String>,
}

struct CachedQuota {
  snapshot: QuotaSnapshot,
  fetched_at: Instant,
}

/// 配额采集协调器：默认持有常驻 `400x100` 空会话 TUI，并在服务停机时显式清理。
pub struct QuotaCollector {
  /// 空会话工作目录。
  cwd: PathBuf,
  /// 诊断帧转储目录。
  diag_dir: PathBuf,
  /// `agy` 可执行程序名。
  program: String,
  /// 是否启用真实采集（单测注入 `NoopExtension` 时可关闭）。
  enabled: bool,
  /// 最近一次成功采集缓存。
  cache: Mutex<Option<CachedQuota>>,
  /// 串行保护常驻空会话 TUI 与并发刷新。
  session_gate: Mutex<Option<TuiSession>>,
}

impl QuotaCollector {
  /// 创建真实配额采集器（懒启动常驻 `400x100` 空会话 TUI）。
  pub fn new(cwd: PathBuf, diag_dir: PathBuf) -> Self {
    Self {
      cwd,
      diag_dir,
      program: "agy".to_string(),
      enabled: true,
      cache: Mutex::new(None),
      session_gate: Mutex::new(None),
    }
  }

  /// 创建禁用态采集器（供离线单测隔离，不拉起外部 `tmux`/`agy`）。
  pub fn disabled() -> Self {
    Self {
      cwd: PathBuf::from("."),
      diag_dir: PathBuf::from("."),
      program: "agy".to_string(),
      enabled: false,
      cache: Mutex::new(None),
      session_gate: Mutex::new(None),
    }
  }

  /// 获取最新配额（默认命中 60s 缓存；`force_refresh = true` 强制采集）。
  pub async fn get_quota(&self, force_refresh: bool) -> QuotaFetchOutcome {
    if !self.enabled {
      return QuotaFetchOutcome {
        quota: None,
        stale: false,
        error: None,
      };
    }

    if !force_refresh {
      let guard = self.cache.lock().await;
      if let Some(entry) = guard.as_ref()
        && entry.fetched_at.elapsed() < Duration::from_secs(QUOTA_CACHE_TTL_SECS)
      {
        debug!("returning cached quota snapshot");
        return QuotaFetchOutcome {
          quota: Some(entry.snapshot.clone()),
          stale: false,
          error: None,
        };
      }
    }

    let mut session_guard = self.session_gate.lock().await;
    // 双重检查缓存，避免并发请求穿透重复采集。
    if !force_refresh {
      let cache_guard = self.cache.lock().await;
      if let Some(entry) = cache_guard.as_ref()
        && entry.fetched_at.elapsed() < Duration::from_secs(QUOTA_CACHE_TTL_SECS)
      {
        return QuotaFetchOutcome {
          quota: Some(entry.snapshot.clone()),
          stale: false,
          error: None,
        };
      }
    }

    match self.fetch_fresh_locked(&mut session_guard).await {
      // --- 采集成功，刷新缓存 ---
      Ok(snapshot) => {
        info!(
          five_hour_pct = ?snapshot.five_hour_pct,
          weekly_pct = ?snapshot.weekly_pct,
          groups = snapshot.groups.len(),
          "quota snapshot refreshed"
        );
        let mut cache_guard = self.cache.lock().await;
        *cache_guard = Some(CachedQuota {
          snapshot: snapshot.clone(),
          fetched_at: Instant::now(),
        });
        QuotaFetchOutcome {
          quota: Some(snapshot),
          stale: false,
          error: None,
        }
      }
      // --- 采集失败，非阻断降级并上报错误 ---
      Err(err) => {
        let err_msg = err.to_string();
        error!(error = %err_msg, "failed to collect account quota");
        let cache_guard = self.cache.lock().await;
        if let Some(entry) = cache_guard.as_ref() {
          QuotaFetchOutcome {
            quota: Some(entry.snapshot.clone()),
            stale: true,
            error: Some(err_msg),
          }
        } else {
          QuotaFetchOutcome {
            quota: None,
            stale: false,
            error: Some(err_msg),
          }
        }
      }
    }
  }

  /// 服务优雅停机或重启时强制清理常驻空会话 TUI。
  pub async fn shutdown(&self) {
    let mut session_guard = self.session_gate.lock().await;
    if let Some(mut session) = session_guard.take() {
      session.shutdown().await;
    }
  }

  async fn fetch_fresh_locked(
    &self,
    slot: &mut Option<TuiSession>,
  ) -> Result<QuotaSnapshot, TuiError> {
    // 备用入口（默认由 USE_CLI_JSON_QUOTA = false 屏蔽，将开关改为 true 即可直接切换为 CLI JSON 采集）：
    if USE_CLI_JSON_QUOTA {
      return collect_via_cli_json(&self.cwd, &self.program).await;
    }

    // 主路径：常驻 400x100 空会话 TUI 采集（异常时销毁重建重试一次）。
    let first_attempt = self.collect_via_persistent_tui(slot).await;
    match first_attempt {
      // --- 首次成功 ---
      Ok(snapshot) => Ok(snapshot),
      // --- 首次失败，销毁旧空会话并重建重试一次 ---
      Err(first_err) => {
        warn!(error = %first_err, "persistent TUI quota collection failed, recreating session once");
        if let Some(mut old) = slot.take() {
          old.shutdown().await;
        }
        self.collect_via_persistent_tui(slot).await
      }
    }
  }

  async fn collect_via_persistent_tui(
    &self,
    slot: &mut Option<TuiSession>,
  ) -> Result<QuotaSnapshot, TuiError> {
    let need_spawn = match slot.as_ref() {
      // --- 已有会话，探活 ---
      Some(sess) => !sess.is_alive().await,
      // --- 尚未启动 ---
      None => true,
    };
    if need_spawn {
      if let Some(mut stale) = slot.take() {
        stale.shutdown().await;
      }
      let session = TuiSession::spawn(&self.cwd, &self.program, &[], self.diag_dir.clone()).await?;
      session
        .wait_frame_progressive(
          "persistent empty TUI startup clean idle",
          Duration::from_secs(25),
          TuiFrame::is_clean_idle,
        )
        .await?;
      *slot = Some(session);
    }

    let Some(session) = slot.as_ref() else {
      return Err(TuiError::Process("persistent TUI session unavailable".to_string()));
    };

    collect_usage_from_session(session).await
  }
}

/// 在已就绪的 `TuiSession` 上执行 `/usage`、严格解析面板并恢复空闲态（同时供 `400x100` 与 `320x80` 测试复用）。
pub async fn collect_usage_from_session(session: &TuiSession) -> Result<QuotaSnapshot, TuiError> {
  ensure_clean_idle_before_command(session).await?;
  session.send_text_auto("/usage").await?;
  tokio::time::sleep(Duration::from_millis(200)).await;
  session.send_key("Enter").await?;

  let panel_frame = match session
    .wait_frame_progressive("open /usage panel", Duration::from_secs(12), |frame| {
      frame.focus_state == UiFocusState::FooterFocused
        && frame
          .footer_lines
          .first()
          .map(|line| line.trim())
          == Some("└ Models & Quota")
        && parse_usage_panel(&frame.footer_lines, Utc::now().timestamp()).is_ok()
    })
    .await
  {
    // --- 面板就绪 ---
    Ok(frame) => frame,
    // --- 打开超时或异常，兜底 Escape ---
    Err(err) => {
      recover_escape_after_failure(session).await;
      return Err(err);
    }
  };

  let parsed = parse_usage_panel(&panel_frame.footer_lines, Utc::now().timestamp());
  if let Err(err) = &parsed {
    if let Ok(raw) = session.capture_raw().await {
      dump_diag_snapshot(session.diag_dir(), &err.to_string(), &raw);
    }
    recover_escape_after_failure(session).await;
    return parsed;
  }

  if let Err(err) = assert_returned_clean_idle(session, true, Duration::from_secs(5)).await {
    recover_escape_after_failure(session).await;
    return Err(err);
  }
  parsed
}

/// 严格按行结构解析 `/usage` 面板的 `footer_lines`（零整屏模糊正则）。
pub fn parse_usage_panel(
  footer_lines: &[String],
  now_ts: i64,
) -> Result<QuotaSnapshot, TuiError> {
  let Some(header) = footer_lines.first() else {
    return Err(TuiError::UnexpectedLayout("empty /usage footer".to_string()));
  };
  if header.trim() != "└ Models & Quota" {
    return Err(TuiError::UnexpectedLayout(format!(
      "expected '└ Models & Quota' at footer[0], got {:?}",
      header.trim()
    )));
  }

  let mut groups: Vec<QuotaGroupInfo> = Vec::new();
  let mut idx = 1usize;
  while idx < footer_lines.len() {
    let trimmed = footer_lines[idx].trim();
    if is_usage_group_heading(trimmed) {
      let mut group = QuotaGroupInfo {
        name: trimmed.to_string(),
        five_hour_pct: None,
        weekly_pct: None,
        five_hour_reset: String::new(),
        weekly_reset: String::new(),
        five_hour_reset_at: None,
        weekly_reset_at: None,
      };
      idx += 1;
      while idx < footer_lines.len() {
        let line = footer_lines[idx].trim();
        if is_usage_group_heading(line) || line.starts_with('│') || line.starts_with("↑/↓") {
          break;
        }
        if line == "Weekly Limit Remaining" || line == "Five Hour Limit Remaining" {
          let is_weekly = line == "Weekly Limit Remaining";
          let bar_line = footer_lines.get(idx + 1).ok_or_else(|| {
            TuiError::UnexpectedLayout(format!("missing progress bar line after '{line}'"))
          })?;
          let reset_line = footer_lines.get(idx + 2).ok_or_else(|| {
            TuiError::UnexpectedLayout(format!("missing refresh line after '{line}'"))
          })?;
          let pct = parse_progress_bar_pct(bar_line)?;
          let (reset_text, reset_at) = parse_refresh_line(reset_line, now_ts)?;
          if is_weekly {
            group.weekly_pct = Some(pct);
            group.weekly_reset = reset_text;
            group.weekly_reset_at = reset_at;
          } else {
            group.five_hour_pct = Some(pct);
            group.five_hour_reset = reset_text;
            group.five_hour_reset_at = reset_at;
          }
          idx += 3;
          continue;
        }
        idx += 1;
      }
      groups.push(group);
      continue;
    }
    idx += 1;
  }

  let primary = groups
    .iter()
    .find(|g| g.name.eq_ignore_ascii_case("GEMINI MODELS"))
    .or_else(|| groups.first())
    .ok_or_else(|| {
      TuiError::UnexpectedLayout("no model quota group found in /usage panel".to_string())
    })?;

  if primary.five_hour_pct.is_none() || primary.weekly_pct.is_none() {
    return Err(TuiError::UnexpectedLayout(format!(
      "incomplete quota metrics in primary group '{}'",
      primary.name
    )));
  }

  Ok(QuotaSnapshot {
    five_hour_pct: primary.five_hour_pct,
    weekly_pct: primary.weekly_pct,
    five_hour_reset_at: primary.five_hour_reset_at,
    weekly_reset_at: primary.weekly_reset_at,
    five_hour_reset: primary.five_hour_reset.clone(),
    weekly_reset: primary.weekly_reset.clone(),
    updated_at: now_ts,
    groups,
  })
}

fn is_usage_group_heading(trimmed: &str) -> bool {
  !trimmed.is_empty()
    && trimmed.ends_with("MODELS")
    && trimmed
      .chars()
      .all(|c| c.is_ascii_uppercase() || c == ' ' || c == '&')
}

fn parse_progress_bar_pct(line: &str) -> Result<f64, TuiError> {
  let trimmed = line.trim();
  let Some(bracket_end) = trimmed.rfind(']') else {
    return Err(TuiError::UnexpectedLayout(format!(
      "progress bar line missing ']': {trimmed:?}"
    )));
  };
  let pct_part = trimmed[bracket_end + 1..].trim();
  let Some(num_str) = pct_part.strip_suffix('%') else {
    return Err(TuiError::UnexpectedLayout(format!(
      "progress bar suffix missing '%': {trimmed:?}"
    )));
  };
  let value = num_str.trim().parse::<f64>().map_err(|err| {
    TuiError::UnexpectedLayout(format!("invalid quota percentage {num_str:?}: {err}"))
  })?;
  if !(0.0..=100.0).contains(&value) {
    return Err(TuiError::UnexpectedLayout(format!(
      "quota percentage out of range: {value}"
    )));
  }
  Ok(value)
}

fn parse_refresh_line(line: &str, now_ts: i64) -> Result<(String, Option<i64>), TuiError> {
  let trimmed = line.trim();
  if trimmed == "Quota available" {
    return Ok((String::new(), None));
  }
  let Some(duration_str) = trimmed.strip_prefix("Refreshes in ") else {
    return Err(TuiError::UnexpectedLayout(format!(
      "unexpected refresh line format: {trimmed:?}"
    )));
  };
  let seconds = parse_relative_duration_secs(duration_str)?;
  Ok((duration_str.to_string(), Some(now_ts + seconds)))
}

fn parse_relative_duration_secs(input: &str) -> Result<i64, TuiError> {
  let trimmed = input.trim();
  if trimmed == "<1m" {
    return Ok(60);
  }
  let mut total_secs = 0i64;
  let mut matched_any = false;
  for token in trimmed.split_whitespace() {
    if let Some(days) = token.strip_suffix('d') {
      let v = days.parse::<i64>().map_err(|err| {
        TuiError::UnexpectedLayout(format!("invalid days token {token:?}: {err}"))
      })?;
      total_secs += v * 86_400;
      matched_any = true;
    } else if let Some(hours) = token.strip_suffix('h') {
      let v = hours.parse::<i64>().map_err(|err| {
        TuiError::UnexpectedLayout(format!("invalid hours token {token:?}: {err}"))
      })?;
      total_secs += v * 3_600;
      matched_any = true;
    } else if let Some(mins) = token.strip_suffix('m') {
      let v = mins.parse::<i64>().map_err(|err| {
        TuiError::UnexpectedLayout(format!("invalid minutes token {token:?}: {err}"))
      })?;
      total_secs += v * 60;
      matched_any = true;
    } else {
      return Err(TuiError::UnexpectedLayout(format!(
        "unsupported duration token {token:?} in {trimmed:?}"
      )));
    }
  }
  if !matched_any {
    return Err(TuiError::UnexpectedLayout(format!(
      "empty duration in {trimmed:?}"
    )));
  }
  Ok(total_secs)
}

/// 备用采集路径：执行 `agy -p "/usage" --output-format json` 并解析强类型 JSON。
pub async fn collect_via_cli_json(cwd: &Path, program: &str) -> Result<QuotaSnapshot, TuiError> {
  info!(program = %program, "collecting quota via backup CLI JSON command");
  let output = tokio::time::timeout(
    Duration::from_secs(20),
    Command::new(program)
      .current_dir(cwd)
      .args(["-p", "/usage", "--output-format", "json"])
      .output(),
  )
  .await
  .map_err(|_| TuiError::Timeout("agy -p /usage --output-format json timed out".to_string()))?
  .map_err(|err| TuiError::Process(format!("failed to invoke {program}: {err}")))?;

  if !output.status.success() {
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    return Err(TuiError::Process(format!(
      "{program} -p /usage failed (status={}): {stderr}",
      output.status
    )));
  }
  let stdout = String::from_utf8_lossy(&output.stdout);
  parse_cli_usage_json(&stdout, Utc::now().timestamp())
}

#[derive(Debug, Deserialize)]
struct CliUsageOutput {
  status: String,
  command: Option<CliUsageCommand>,
}

#[derive(Debug, Deserialize)]
struct CliUsageCommand {
  name: String,
  data: CliUsageData,
}

#[derive(Debug, Deserialize)]
struct CliUsageData {
  groups: Vec<CliUsageGroup>,
}

#[derive(Debug, Deserialize)]
struct CliUsageGroup {
  name: String,
  buckets: Vec<CliUsageBucket>,
}

#[derive(Debug, Deserialize)]
struct CliUsageBucket {
  window: String,
  remaining_fraction: f64,
  reset_time: Option<String>,
}

/// 解析 `agy -p "/usage" --output-format json` 标准输出。
pub fn parse_cli_usage_json(raw_json: &str, now_ts: i64) -> Result<QuotaSnapshot, TuiError> {
  let parsed: CliUsageOutput = serde_json::from_str(raw_json).map_err(|err| {
    TuiError::UnexpectedLayout(format!("invalid CLI usage JSON: {err}"))
  })?;
  if parsed.status != "SUCCESS" {
    return Err(TuiError::UnexpectedLayout(format!(
      "CLI usage status is not SUCCESS: {}",
      parsed.status
    )));
  }
  let Some(command) = parsed.command else {
    return Err(TuiError::UnexpectedLayout("missing command payload in CLI usage JSON".to_string()));
  };
  if command.name != "usage" {
    return Err(TuiError::UnexpectedLayout(format!(
      "unexpected CLI command name: {}",
      command.name
    )));
  }

  let mut groups = Vec::new();
  for group in command.data.groups {
    let mut info = QuotaGroupInfo {
      name: group.name,
      five_hour_pct: None,
      weekly_pct: None,
      five_hour_reset: String::new(),
      weekly_reset: String::new(),
      five_hour_reset_at: None,
      weekly_reset_at: None,
    };
    for bucket in group.buckets {
      let pct = (bucket.remaining_fraction * 100.0 * 100.0).round() / 100.0;
      let (reset_text, reset_at) = match bucket.reset_time.as_deref() {
        // --- RFC 3339 重置时间戳 ---
        Some(ts_str) if !ts_str.trim().is_empty() => {
          let dt = DateTime::parse_from_rfc3339(ts_str).map_err(|err| {
            TuiError::UnexpectedLayout(format!("invalid reset_time {ts_str:?}: {err}"))
          })?;
          let ts = dt.timestamp();
          (format_remaining_duration((ts - now_ts).max(0)), Some(ts))
        }
        // --- 无重置时间戳（满额可用） ---
        _ => (String::new(), None),
      };
      match bucket.window.as_str() {
        // --- 7 天窗口 ---
        "weekly" => {
          info.weekly_pct = Some(pct);
          info.weekly_reset = reset_text;
          info.weekly_reset_at = reset_at;
        }
        // --- 5 小时窗口 ---
        "5h" => {
          info.five_hour_pct = Some(pct);
          info.five_hour_reset = reset_text;
          info.five_hour_reset_at = reset_at;
        }
        // --- 忽略未知窗口类型 ---
        _ => {}
      }
    }
    groups.push(info);
  }

  let primary = groups
    .iter()
    .find(|g| g.name.eq_ignore_ascii_case("Gemini Models"))
    .or_else(|| groups.first())
    .ok_or_else(|| TuiError::UnexpectedLayout("no groups in CLI usage JSON".to_string()))?;

  Ok(QuotaSnapshot {
    five_hour_pct: primary.five_hour_pct,
    weekly_pct: primary.weekly_pct,
    five_hour_reset_at: primary.five_hour_reset_at,
    weekly_reset_at: primary.weekly_reset_at,
    five_hour_reset: primary.five_hour_reset.clone(),
    weekly_reset: primary.weekly_reset.clone(),
    updated_at: now_ts,
    groups,
  })
}

fn format_remaining_duration(secs: i64) -> String {
  if secs <= 60 {
    return "<1m".to_string();
  }
  let days = secs / 86_400;
  let hours = (secs % 86_400) / 3_600;
  let mins = (secs % 3_600) / 60;
  let mut parts = Vec::new();
  if days > 0 {
    parts.push(format!("{days}d"));
  }
  if hours > 0 {
    parts.push(format!("{hours}h"));
  }
  if mins > 0 && days == 0 {
    parts.push(format!("{mins}m"));
  }
  parts.join(" ")
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn p5_u5_usage_panel_and_cli_json_parsers() {
    let lines: Vec<String> = vec![
      "└ Models & Quota",
      "",
      "  Account: user@example.com",
      "",
      "GEMINI MODELS",
      "  Models within this group: Gemini 4 Neon",
      "",
      "  Weekly Limit Remaining",
      "    [█████████████████████████████████████████████░░░░░] 90.39%",
      "    Refreshes in 6d 16h 57m",
      "",
      "  Five Hour Limit Remaining",
      "    [████████████████████████████████████████████████░░] 95.56%",
      "    Refreshes in 4h 49m",
      "",
      "CLAUDE AND GPT MODELS",
      "  Weekly Limit Remaining",
      "    [██████████████████████████████████████████████████] 100.00%",
      "    Quota available",
      "  Five Hour Limit Remaining",
      "    [██████████████████████████████████████████████████] 100.00%",
      "    Quota available",
      "  ↑/↓ Scroll · esc Close",
    ]
    .into_iter()
    .map(ToString::to_string)
    .collect();

    let snap = parse_usage_panel(&lines, 1_700_000_000).expect("valid /usage panel");
    assert_eq!(snap.five_hour_pct, Some(95.56));
    assert_eq!(snap.weekly_pct, Some(90.39));
    assert_eq!(snap.five_hour_reset, "4h 49m");
    assert_eq!(snap.weekly_reset, "6d 16h 57m");
    assert_eq!(snap.groups.len(), 2);

    // 破坏首行结构必须报错
    let mut bad = lines.clone();
    bad[0] = "Unknown Panel".to_string();
    assert!(matches!(
      parse_usage_panel(&bad, 1_700_000_000),
      Err(TuiError::UnexpectedLayout(_))
    ));

    // 验证备用 CLI JSON 解析器
    let cli_json = r#"{
      "conversation_id": "",
      "status": "SUCCESS",
      "command": {
        "name": "usage",
        "data": {
          "groups": [
            {
              "name": "Gemini Models",
              "buckets": [
                {"window": "weekly", "remaining_fraction": 0.8895, "reset_time": "2026-12-21T07:14:35Z"},
                {"window": "5h", "remaining_fraction": 0.8978, "reset_time": "2026-12-14T19:07:07Z"}
              ]
            }
          ]
        }
      }
    }"#;
    let cli_snap = parse_cli_usage_json(cli_json, 1_797_260_000).expect("valid CLI JSON");
    assert_eq!(cli_snap.five_hour_pct, Some(89.78));
    assert_eq!(cli_snap.weekly_pct, Some(88.95));
    assert!(cli_snap.five_hour_reset_at.is_some());
    assert!(cli_snap.weekly_reset_at.is_some());
  }
}
