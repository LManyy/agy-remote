//! CLI 参数解析、配置文件与环境变量加载。
//!
//! 优先级（高 -> 低）：CLI 参数 > 环境变量 > `<data_dir>/config.json` > 默认值。

use std::env;
use std::fs;
use std::net::IpAddr;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::Parser;
use ipnet::IpNet;
use serde::Deserialize;

/// 服务命令行启动参数。
#[derive(Debug, Clone, Default, Parser)]
#[command(name = "agy-remote", about = "Antigravity CLI ACP remote server")]
pub struct CliArgs {
  /// HTTP 监听地址。
  #[arg(long)]
  pub host: Option<String>,

  /// HTTP 监听端口。
  #[arg(long)]
  pub port: Option<u16>,

  /// 显式指定配置文件路径（默认为 `<data_dir>/config.json`）。
  #[arg(long)]
  pub config: Option<PathBuf>,

  /// 运行时数据根目录（默认为 `~/.local/share/agy-remote`）。
  #[arg(long)]
  pub data_dir: Option<PathBuf>,

  /// 前端静态资源目录（默认为 `frontend/dist`）。
  #[arg(long)]
  pub static_dir: Option<PathBuf>,

  /// Waydroid TTS HTTP 服务地址。
  #[arg(long)]
  pub tts_url: Option<String>,

  /// Waydroid TTS 引擎标识。
  #[arg(long)]
  pub tts_engine: Option<String>,

  /// 默认 TTS 音色名称。
  #[arg(long)]
  pub tts_voice: Option<String>,

  /// 本地翻译 HTTP 网关地址，空值或 off 关闭。
  #[arg(long)]
  pub translate_url: Option<String>,

  /// 本地翻译默认模型，留空使用网关默认值。
  #[arg(long)]
  pub translate_model: Option<String>,
}

/// 磁盘 `config.json` 反序列化结构。
#[derive(Debug, Default, Deserialize)]
struct FileConfig {
  host: Option<String>,
  port: Option<u16>,
  static_dir: Option<PathBuf>,
  allowed_ips: Option<Vec<String>>,
  trusted_proxies: Option<Vec<String>>,
  shutdown_timeout_secs: Option<u64>,
  process_stop_grace_secs: Option<u64>,
  /// Waydroid TTS HTTP 服务地址。
  tts_url: Option<String>,
  /// Waydroid TTS 引擎标识。
  tts_engine: Option<String>,
  /// 默认 TTS 音色名称。
  tts_voice: Option<String>,
  /// 本地翻译 HTTP 网关地址，空值或 off 关闭。
  translate_url: Option<String>,
  /// 本地翻译默认模型，留空使用网关默认值。
  translate_model: Option<String>,
}

/// 环境变量快照，便于单元测试隔离注入。
#[derive(Debug, Default, Clone)]
pub struct EnvOverrides {
  pub host: Option<String>,
  pub port: Option<String>,
  pub data_dir: Option<String>,
  pub static_dir: Option<String>,
  pub allowed_ips: Option<String>,
  pub trusted_proxies: Option<String>,
  pub shutdown_timeout_secs: Option<String>,
  pub process_stop_grace_secs: Option<String>,
  /// Waydroid TTS HTTP 服务地址。
  pub tts_url: Option<String>,
  /// Waydroid TTS 引擎标识。
  pub tts_engine: Option<String>,
  /// 默认 TTS 音色名称。
  pub tts_voice: Option<String>,
  /// 本地翻译 HTTP 网关地址，空值或 off 关闭。
  pub translate_url: Option<String>,
  /// 本地翻译默认模型，留空使用网关默认值。
  pub translate_model: Option<String>,
}

impl EnvOverrides {
  /// 从当前进程环境变量采集覆盖项。
  pub fn from_process() -> Self {
    Self {
      host: env::var("AGY_REMOTE_HOST").ok(),
      port: env::var("AGY_REMOTE_PORT").ok(),
      data_dir: env::var("AGY_REMOTE_DATA_DIR").ok(),
      static_dir: env::var("AGY_REMOTE_STATIC_DIR").ok(),
      allowed_ips: env::var("AGY_REMOTE_ALLOWED_IPS").ok(),
      trusted_proxies: env::var("AGY_REMOTE_TRUSTED_PROXIES").ok(),
      shutdown_timeout_secs: env::var("AGY_REMOTE_SHUTDOWN_TIMEOUT").ok(),
      process_stop_grace_secs: env::var("AGY_REMOTE_PROCESS_GRACE").ok(),
      tts_url: env::var("AGY_REMOTE_TTS_URL").ok(),
      tts_engine: env::var("AGY_REMOTE_TTS_ENGINE").ok(),
      tts_voice: env::var("AGY_REMOTE_TTS_VOICE").ok(),
      translate_url: env::var("AGY_REMOTE_TRANSLATE_URL").ok(),
      translate_model: env::var("AGY_REMOTE_TRANSLATE_MODEL").ok(),

    }
  }
}

/// 服务运行时最终生效配置。
#[derive(Debug, Clone)]
pub struct AppConfig {
  /// HTTP 监听地址。
  pub host: String,
  /// HTTP 监听端口。
  pub port: u16,
  /// 运行时数据根目录（DB/日志/配置）。
  pub data_dir: PathBuf,
  /// 前端静态资源目录。
  pub static_dir: PathBuf,
  /// 允许访问控制面的 IP/CIDR 列表（不默认信任 `127.0.0.1`）。
  pub allowed_ips: Vec<IpNet>,
  /// 受信任反向代理 IP/CIDR 列表。
  pub trusted_proxies: Vec<IpNet>,
  /// 优雅退出总超时秒数（需小于 systemd TimeoutStopSec=45）。
  pub shutdown_timeout_secs: u64,
  /// 子进程每阶段等待优雅退出的宽限秒数。
  pub process_stop_grace_secs: u64,
  /// `service_logs` 表最大保留行数阈值（默认 20_000）。
  pub max_log_rows: usize,
  /// `service_logs` 表最大占用字节阈值（默认 20 MiB）。
  pub max_log_bytes: u64,
  /// Waydroid TTS HTTP 服务地址。
  pub tts_url: Option<String>,
  /// Waydroid TTS 引擎标识。
  pub tts_engine: String,
  /// 默认 TTS 音色名称。
  pub tts_voice: Option<String>,
  /// 本地翻译 HTTP 网关地址，空值或 off 关闭。
  pub translate_url: Option<String>,
  /// 本地翻译默认模型，留空使用网关默认值。
  pub translate_model: Option<String>,
}

impl AppConfig {
  /// 基于进程环境与 CLI 参数加载配置；若配置文件损坏或 CIDR 非法则快速失败。
  pub fn load(cli: &CliArgs) -> Result<Self> {
    let env_overrides = EnvOverrides::from_process();
    Self::load_with_env(cli, &env_overrides)
  }

  /// 基于显式环境变量快照与 CLI 参数加载配置，供单元测试使用。
  pub fn load_with_env(cli: &CliArgs, env_ov: &EnvOverrides) -> Result<Self> {
    let data_dir = cli
      .data_dir
      .clone()
      .or_else(|| env_ov.data_dir.as_deref().map(PathBuf::from))
      .unwrap_or_else(default_data_dir);

    let config_path = cli
      .config
      .clone()
      .unwrap_or_else(|| data_dir.join("config.json"));

    let file_cfg = load_file_config(&config_path)?;

    let mut host = "0.0.0.0".to_string();
    let mut port: u16 = 18765;
    let mut static_dir = PathBuf::from("frontend/dist");
    let mut allowed_raw = vec![
      "192.168.2.2/32".to_string(),
      "192.168.2.3/32".to_string(),
    ];
    let mut trusted_raw: Vec<String> = Vec::new();
    let mut shutdown_timeout_secs: u64 = 120;
    let mut process_stop_grace_secs: u64 = 5;
    let max_log_rows: usize = 20_000;
    let max_log_bytes: u64 = 20 * 1024 * 1024;

    if let Some(v) = file_cfg.host {
      host = v;
    }
    if let Some(v) = file_cfg.port {
      port = v;
    }
    if let Some(v) = file_cfg.static_dir {
      static_dir = v;
    }
    if let Some(v) = file_cfg.allowed_ips {
      allowed_raw = v;
    }
    if let Some(v) = file_cfg.trusted_proxies {
      trusted_raw = v;
    }
    if let Some(v) = file_cfg.shutdown_timeout_secs {
      shutdown_timeout_secs = v;
    }
    if let Some(v) = file_cfg.process_stop_grace_secs {
      process_stop_grace_secs = v;
    }

    if let Some(v) = env_ov.host.as_deref().filter(|s| !s.trim().is_empty()) {
      host = v.trim().to_string();
    }
    if let Some(v) = env_ov.port.as_deref().filter(|s| !s.trim().is_empty()) {
      port = v
        .trim()
        .parse::<u16>()
        .with_context(|| format!("invalid AGY_REMOTE_PORT: {v}"))?;
    }
    if let Some(v) = env_ov.static_dir.as_deref().filter(|s| !s.trim().is_empty()) {
      static_dir = PathBuf::from(v.trim());
    }
    if let Some(v) = env_ov.allowed_ips.as_deref() {
      allowed_raw = split_csv(v);
    }
    if let Some(v) = env_ov.trusted_proxies.as_deref() {
      trusted_raw = split_csv(v);
    }
    if let Some(v) = env_ov
      .shutdown_timeout_secs
      .as_deref()
      .filter(|s| !s.trim().is_empty())
    {
      shutdown_timeout_secs = v
        .trim()
        .parse::<u64>()
        .with_context(|| format!("invalid AGY_REMOTE_SHUTDOWN_TIMEOUT: {v}"))?;
    }
    if let Some(v) = env_ov
      .process_stop_grace_secs
      .as_deref()
      .filter(|s| !s.trim().is_empty())
    {
      process_stop_grace_secs = v
        .trim()
        .parse::<u64>()
        .with_context(|| format!("invalid AGY_REMOTE_PROCESS_GRACE: {v}"))?;
    }

    if let Some(v) = &cli.host {
      host = v.clone();
    }
    if let Some(v) = cli.port {
      port = v;
    }
    if let Some(v) = &cli.static_dir {
      static_dir = v.clone();
    }

    let tts_url = cli
      .tts_url
      .clone()
      .or_else(|| env_ov.tts_url.clone())
      .or(file_cfg.tts_url);
    let tts_url = normalize_http_url(tts_url, "tts_url", false)?;
    let tts_engine = cli
      .tts_engine
      .clone()
      .or_else(|| env_ov.tts_engine.clone())
      .or(file_cfg.tts_engine)
      .or_else(|| Some("com.google.android.tts".to_string()));
    let tts_engine = tts_engine
      .unwrap_or_default()
      .trim()
      .to_string();
    let tts_voice = cli
      .tts_voice
      .clone()
      .or_else(|| env_ov.tts_voice.clone())
      .or(file_cfg.tts_voice);
    let tts_voice = tts_voice
      .map(|value| value.trim().to_string())
      .filter(|value| !value.is_empty());
    let translate_url = cli
      .translate_url
      .clone()
      .or_else(|| env_ov.translate_url.clone())
      .or(file_cfg.translate_url)
      .or_else(|| Some("http://127.0.0.1:8787".to_string()));
    let translate_url = normalize_http_url(translate_url, "translate_url", true)?;
    let translate_model = cli
      .translate_model
      .clone()
      .or_else(|| env_ov.translate_model.clone())
      .or(file_cfg.translate_model);
    let translate_model = translate_model
      .map(|value| value.trim().to_string())
      .filter(|value| !value.is_empty());

    let allowed_ips = parse_ip_nets(&allowed_raw, "allowed_ips")?;
    let trusted_proxies = parse_ip_nets(&trusted_raw, "trusted_proxies")?;

    Ok(Self {
      host,
      port,
      data_dir,
      static_dir,
      allowed_ips,
      trusted_proxies,
      shutdown_timeout_secs,
      process_stop_grace_secs,
      max_log_rows,
      max_log_bytes,
      tts_url,
      tts_engine,
      tts_voice,
      translate_url,
      translate_model,
    })
  }

  /// 返回 SQLite 数据库文件路径。
  pub fn db_path(&self) -> PathBuf {
    self.data_dir.join("agy_remote.db")
  }

  /// 返回日志目录路径。
  pub fn log_dir(&self) -> PathBuf {
    self.data_dir.join("logs")
  }

  /// 返回临时工作目录路径（用于只读 WAL 快照等）。
  pub fn temp_dir(&self) -> PathBuf {
    self.data_dir.join("tmp")
  }

  /// 返回图片上传目录路径。
  pub fn uploads_dir(&self) -> PathBuf {
    self.data_dir.join("uploads")
  }
}

fn default_data_dir() -> PathBuf {
  if let Ok(home) = env::var("HOME") {
    return PathBuf::from(home).join(".local/share/agy-remote");
  }
  PathBuf::from(".local/share/agy-remote")
}

fn load_file_config(path: &Path) -> Result<FileConfig> {
  if !path.exists() {
    return Ok(FileConfig::default());
  }
  let content = fs::read_to_string(path)
    .with_context(|| format!("failed to read config file {}", path.display()))?;
  let parsed: FileConfig = serde_json::from_str(&content)
    .with_context(|| format!("invalid JSON in config file {}", path.display()))?;
  Ok(parsed)
}

fn split_csv(raw: &str) -> Vec<String> {
  raw.split(',')
    .map(str::trim)
    .filter(|item| !item.is_empty())
    .map(ToOwned::to_owned)
    .collect()
}

/// 解析 IP 或 CIDR 列表；单个 IP 自动转换为 `/32` 或 `/128` 网段。
pub fn parse_ip_nets(items: &[String], field: &str) -> Result<Vec<IpNet>> {
  let mut nets = Vec::with_capacity(items.len());
  for raw in items {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
      continue;
    }
    if let Ok(net) = trimmed.parse::<IpNet>() {
      nets.push(net);
      continue;
    }
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
      nets.push(IpNet::from(ip));
      continue;
    }
    bail!("invalid IP or CIDR in `{field}`: `{trimmed}`");
  }
  Ok(nets)
}

fn normalize_http_url(value: Option<String>, field: &str, allow_off: bool) -> Result<Option<String>> {
  let Some(value) = value else { return Ok(None) };
  let value = value.trim().trim_end_matches('/');
  if value.is_empty() || (allow_off && value.eq_ignore_ascii_case("off")) {
    return Ok(None);
  }
  let uri = value.parse::<http::Uri>()
    .with_context(|| format!("invalid HTTP URL in `{field}`"))?;
  if uri.scheme_str() != Some("http") || uri.host().is_none() {
    bail!("`{field}` must be an absolute http:// URL");
  }
  Ok(Some(value.to_string()))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn p4_config_defaults_and_overrides() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../.tmp")
      .join(format!("p4-config-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&root).expect("create config test directory");
    let mut cli = CliArgs { data_dir: Some(root.clone()), ..Default::default() };
    let cfg = AppConfig::load_with_env(&cli, &EnvOverrides::default()).expect("defaults");
    assert_eq!(cfg.tts_url, None);
    assert_eq!(cfg.tts_engine, "com.google.android.tts");
    assert_eq!(cfg.tts_voice, None);
    assert_eq!(cfg.translate_url.as_deref(), Some("http://127.0.0.1:8787"));
    assert_eq!(cfg.translate_model, None);
    fs::write(root.join("config.json"), r#"{"tts_url":"http://localhost:1/","tts_engine":"file-engine","tts_voice":"file-voice","translate_url":"http://localhost:2/","translate_model":"q4"}"#).expect("file");
    let cfg = AppConfig::load_with_env(&cli, &EnvOverrides::default()).expect("file config");
    assert_eq!(cfg.tts_url.as_deref(), Some("http://localhost:1"));
    assert_eq!(cfg.tts_engine, "file-engine");
    assert_eq!(cfg.tts_voice.as_deref(), Some("file-voice"));
    assert_eq!(cfg.translate_url.as_deref(), Some("http://localhost:2"));
    assert_eq!(cfg.translate_model.as_deref(), Some("q4"));
    let env = EnvOverrides {
      tts_url: Some("http://localhost:3/".into()), tts_engine: Some("env-engine".into()),
      tts_voice: Some("env-voice".into()), translate_url: Some("http://localhost:4/".into()),
      translate_model: Some("q8".into()), ..Default::default()
    };
    let cfg = AppConfig::load_with_env(&cli, &env).expect("environment config");
    assert_eq!(cfg.tts_url.as_deref(), Some("http://localhost:3"));
    assert_eq!(cfg.tts_engine, "env-engine");
    assert_eq!(cfg.tts_voice.as_deref(), Some("env-voice"));
    assert_eq!(cfg.translate_url.as_deref(), Some("http://localhost:4"));
    assert_eq!(cfg.translate_model.as_deref(), Some("q8"));
    cli.tts_url = Some("http://localhost:5/".into());
    cli.tts_engine = Some("cli-engine".into());
    cli.tts_voice = Some("cli-voice".into());
    cli.translate_url = Some("http://localhost:6/".into());
    cli.translate_model = Some("cli-model".into());
    let cfg = AppConfig::load_with_env(&cli, &env).expect("CLI config");
    assert_eq!(cfg.tts_url.as_deref(), Some("http://localhost:5"));
    assert_eq!(cfg.tts_engine, "cli-engine");
    assert_eq!(cfg.tts_voice.as_deref(), Some("cli-voice"));
    assert_eq!(cfg.translate_url.as_deref(), Some("http://localhost:6"));
    assert_eq!(cfg.translate_model.as_deref(), Some("cli-model"));
    for disabled in ["", "off"] {
      cli.translate_url = Some(disabled.into());
      cli.tts_url = Some("".into());
      let cfg = AppConfig::load_with_env(&cli, &env).expect("disabled");
      assert!(cfg.tts_url.is_none() && cfg.translate_url.is_none());
    }
    cli.tts_url = Some("https://localhost".into());
    assert!(AppConfig::load_with_env(&cli, &env).is_err());
    cli.tts_url = None;
    cli.translate_url = Some("https://localhost".into());
    assert!(AppConfig::load_with_env(&cli, &env).is_err());
    fs::remove_dir_all(root).expect("remove config test directory");
  }
}
