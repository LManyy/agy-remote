//! 服务级生命周期状态机与共享 `AppState` 依赖注入容器。

use std::sync::Arc;

use agy_ext::AgentExtension;
use agy_ext::tui::QuotaCollector;
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use tracing::warn;

use crate::config::AppConfig;
use crate::http_client::HttpClient;
use crate::permissions::GlobalPermissionsStore;
use crate::tts::TtsService;
use crate::translate::TranslateService;
use crate::session::SessionManager;
use crate::storage::Storage;
use crate::ws::WsHub;

/// 服务级生命周期状态机。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceState {
  /// 进程已启动，正在执行配置、日志、数据库与端口初始化。
  Starting,
  /// 初始化完成，正常对外提供 HTTP 与 WebSocket 服务。
  Running,
  /// 已收到停机信号，拒绝新会话与新任务，等待活跃任务收尾或总超时。
  Draining,
  /// 服务已停止或初始化失败终止。
  Stopped,
}

impl ServiceState {
  /// 校验服务状态转移合法性。
  pub fn can_transition_to(self, next: ServiceState) -> bool {
    match (self, next) {
      // --- 启动阶段合法流转 ---
      (ServiceState::Starting, ServiceState::Running | ServiceState::Stopped) => true,
      // --- 运行阶段合法流转 ---
      (ServiceState::Running, ServiceState::Draining) => true,
      // --- 停机收尾阶段合法流转 ---
      (ServiceState::Draining, ServiceState::Stopped) => true,
      // --- 其余均为非法转移 ---
      _ => false,
    }
  }
}

/// 服务全局共享状态，通过 `Arc` 注入路由与会话管理器（禁止全局 `static` 单例）。
pub struct AppState {
  /// 运行时配置。
  pub config: Arc<AppConfig>,
  /// Waydroid TTS 代理服务。
  pub tts: Arc<TtsService>,
  /// 本地翻译网关服务。
  pub translate: Arc<TranslateService>,
  /// 账号 5h/7d 配额采集器（常驻 400x100 空会话 TUI + 备用 CLI JSON）。
  pub quota: Arc<QuotaCollector>,
  /// 自有 SQLite 存储层。
  pub storage: Arc<Storage>,
  /// 全局授权（`settings.json`）串行原子读写器。
  pub global_permissions: Arc<GlobalPermissionsStore>,
  /// WebSocket 广播中心。
  pub ws_hub: Arc<WsHub>,
  /// 会话路由表与优雅退出协调器。
  pub sessions: Arc<SessionManager>,
  /// Agent 专属只读扩展实现。
  pub extension: Arc<dyn AgentExtension>,
  /// 服务状态写入端。
  pub service_state_tx: watch::Sender<ServiceState>,
  /// 服务状态只读订阅端。
  pub service_state_rx: watch::Receiver<ServiceState>,
  /// 一级停机信号令牌（收到 SIGTERM/SIGINT 时触发，驱动 Draining 与会话排空）。
  pub shutdown_token: CancellationToken,
  /// 二级 HTTP/WS 停机令牌（会话排空完成后触发，关闭 HTTP 监听与所有 WS 连接）。
  pub http_shutdown_token: CancellationToken,
  /// 服务本次启动的构建标识（Unix 秒级时间戳）。
  pub build_id: String,
  /// 本机 `agy --version` 版本号（探测失败时为 `"unknown"`）。
  pub agy_version: String,
}

impl AppState {
  /// 装配 `AppState`，初始服务状态为 `ServiceState::Starting`。
  pub fn new(
    config: Arc<AppConfig>,
    storage: Arc<Storage>,
    ws_hub: Arc<WsHub>,
    sessions: Arc<SessionManager>,
    extension: Arc<dyn AgentExtension>,
    shutdown_token: CancellationToken,
    http_shutdown_token: CancellationToken,
  ) -> Self {
    let (service_state_tx, service_state_rx) = watch::channel(ServiceState::Starting);
    let build_id = chrono::Utc::now().timestamp().to_string();
    let agy_version = detect_agy_version();

    let http = HttpClient::new();
    let tts = Arc::new(TtsService::new(Arc::clone(&config), http.clone()));
    let translate = Arc::new(TranslateService::new(Arc::clone(&config), http));
    let quota = if extension.supports_tui_rename() {
      let cwd = std::env::var("HOME")
        .ok()
        .filter(|h| !h.trim().is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| config.data_dir.clone());
      Arc::new(QuotaCollector::new(cwd, extension.tui_diag_dir()))
    } else {
      Arc::new(QuotaCollector::disabled())
    };

    let settings_path = std::env::var("HOME")
      .ok()
      .filter(|h| !h.trim().is_empty())
      .map(|h| std::path::PathBuf::from(h).join(".gemini/antigravity-cli/settings.json"))
      .unwrap_or_else(|| config.data_dir.join("settings.json"));
    let global_permissions = Arc::new(GlobalPermissionsStore::new(settings_path));

    Self {
      config,
      tts,
      translate,
      quota,
      storage,
      global_permissions,
      ws_hub,
      sessions,
      extension,
      service_state_tx,
      service_state_rx,
      shutdown_token,
      http_shutdown_token,
      build_id,
      agy_version,
    }
  }

  /// 读取当前服务生命周期状态。
  pub fn service_state(&self) -> ServiceState {
    *self.service_state_rx.borrow()
  }

  /// 严格按状态机规则推进服务状态，非法转移记录告警并返回错误。
  pub fn transition_service_state(&self, next: ServiceState) -> Result<()> {
    let current = self.service_state();
    if !current.can_transition_to(next) {
      warn!(
        from = ?current,
        to = ?next,
        "rejected illegal service state transition"
      );
      bail!("illegal service state transition: {:?} -> {:?}", current, next);
    }
    let _ = self.service_state_tx.send_replace(next);
    Ok(())
  }
}

fn detect_agy_version() -> String {
  let output = std::process::Command::new("agy")
    .arg("--version")
    .output();
  match output {
    // --- 提取首行版本号 ---
    Ok(out) if out.status.success() => {
      let raw = String::from_utf8_lossy(&out.stdout);
      let first = raw.lines().next().unwrap_or("").trim();
      if first.is_empty() {
        "unknown".to_string()
      } else {
        first.to_string()
      }
    }
    // --- 探测失败降级 ---
    _ => "unknown".to_string(),
  }
}
