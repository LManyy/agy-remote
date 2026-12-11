//! agy-remote 服务入口：启动装配、信号监听与两级 `Draining` 优雅退出编排。

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use agy_ext::{AgentExtension, AgyExtension};
use anyhow::{Context, Result};
use clap::Parser;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tracing::{error, info, warn};

use remote_server::config::{AppConfig, CliArgs};
use remote_server::logging::{SqliteLogLayer, init_logging};
use remote_server::routes::build_router;
use remote_server::session::SessionManager;
use remote_server::state::{AppState, ServiceState};
use remote_server::storage::Storage;
use remote_server::ws::{WsEvent, WsHub};

#[tokio::main]
async fn main() {
  // 启动阶段任意关键步骤失败均快速退出（fail-fast），并将错误输出至 stderr。
  if let Err(err) = run().await {
    eprintln!("fatal startup error: {err:#}");
    std::process::exit(1);
  }
}

/// 编排服务完整生命周期：初始化配置与存储 -> 绑定监听 -> 运行 HTTP/WS -> 两级优雅停机。
async fn run() -> Result<()> {
  // 1. 解析 CLI 参数并按优先级（CLI > 环境变量 > config.json > 默认值）加载配置。
  let cli = CliArgs::parse();
  let config = Arc::new(AppConfig::load(&cli)?);

  // 2. 打开自有 SQLite（WAL 模式）并执行幂等 Schema v3 迁移，重置重启前的离线会话状态。
  let storage = Arc::new(Storage::open(config.db_path())?);
  storage.migrate()?;
  let (reset_sessions, reset_turns, cleared_approvals) =
    storage.reset_offline_sessions_on_startup()?;

  // 3. 初始化控制台 + 磁盘轮转 + 异步批量 SQLite 日志层。
  let sqlite_layer = SqliteLogLayer::spawn(
    Arc::clone(&storage),
    config.max_log_rows,
    config.max_log_bytes,
  );
  let _log_guard = init_logging(&config.log_dir(), Some(sqlite_layer))?;
  info!(
    host = %config.host,
    port = config.port,
    data_dir = %config.data_dir.display(),
    static_dir = %config.static_dir.display(),
    allowed_ips = config.allowed_ips.len(),
    shutdown_timeout_secs = config.shutdown_timeout_secs,
    "startup: config and logging initialized"
  );
  let stored_sessions_count = storage.list_sessions().map(|v| v.len()).unwrap_or(0);
  info!(
    db_path = %config.db_path().display(),
    stored_sessions = stored_sessions_count,
    reset_sessions = reset_sessions,
    reset_turns = reset_turns,
    cleared_approvals = cleared_approvals,
    "startup: sqlite storage migrated"
  );

  // 4. 装配核心依赖（全部通过 Arc 注入，接入 AgyExtension 只读扩展层）。
  let shutdown_token = CancellationToken::new();
  let http_shutdown_token = CancellationToken::new();
  let ws_hub = Arc::new(WsHub::new(256));
  let extension: Arc<dyn AgentExtension> = Arc::new(AgyExtension::new(config.temp_dir()));
  let sessions = Arc::new(SessionManager::new(
    Arc::clone(&storage),
    Arc::clone(&ws_hub),
    Arc::clone(&extension),
  ));

  // 启动专用 30 秒后台轮询协程，清理外部已删除的非活跃会话。
  let _reaper = sessions.spawn_external_deletion_reaper(
    Duration::from_secs(30),
    shutdown_token.clone(),
  );
  info!(interval_secs = 30, "startup: external deletion reaper spawned");

  // 启动时及后台定期清理超过 15 天的 QA 归档目录（qa/<session_id>.bak）。
  let purged_qa = remote_server::qa::purge_expired_qa_backups(&config.data_dir);
  if purged_qa > 0 {
    info!(purged = purged_qa, "startup: purged expired qa backup directories");
  }
  let qa_data_dir = config.data_dir.clone();
  let qa_shutdown = shutdown_token.clone();
  tokio::spawn(async move {
    let mut ticker = tokio::time::interval(Duration::from_secs(3600));
    ticker.tick().await;
    loop {
      tokio::select! {
        _ = qa_shutdown.cancelled() => break,
        _ = ticker.tick() => {
          let n = remote_server::qa::purge_expired_qa_backups(&qa_data_dir);
          if n > 0 {
            info!(purged = n, "periodic: purged expired qa backup directories");
          }
        }
      }
    }
  });

  let app_state = Arc::new(AppState::new(
    Arc::clone(&config),
    storage,
    ws_hub,
    sessions,
    extension,
    shutdown_token.clone(),
    http_shutdown_token.clone(),
  ));
  info!(
    agy_version = %app_state.agy_version,
    build_id = %app_state.build_id,
    "startup: app state initialized"
  );

  info!(tts_enabled = app_state.tts.is_enabled(), translate_enabled = app_state.translate.is_enabled(),
    "startup: TTS and local translation services initialized");

  // 5. 绑定监听端口后，将服务状态从 Starting 推进至 Running。
  let bind_addr = format!("{}:{}", config.host, config.port);
  let listener = TcpListener::bind(&bind_addr)
    .await
    .with_context(|| format!("failed to bind listener on {bind_addr}"))?;

  app_state.transition_service_state(ServiceState::Running)?;
  info!(
    addr = %bind_addr,
    data_dir = %config.data_dir.display(),
    build_id = %app_state.build_id,
    "agy-remote server started"
  );

  // 6. 启动后台停机协调任务：同时监听 OS 信号与远程重启触发的 shutdown_token，
  // Draining 期间保持 HTTP/WS 在线，待会话排空后再关闭 HTTP 与 WS。
  let coordinator_state = Arc::clone(&app_state);
  let coordinator = tokio::spawn(async move {
    tokio::select! {
      _ = wait_for_shutdown_signal() => {}
      _ = coordinator_state.shutdown_token.cancelled() => {
        info!("shutdown_token cancelled by remote restart request, entering draining phase");
      }
    }
    if let Err(err) = coordinator_state.transition_service_state(ServiceState::Draining) {
      error!(error = %err, "failed to enter draining state");
    } else {
      coordinator_state.ws_hub.broadcast(WsEvent::ServiceStateChanged {
        service_state: ServiceState::Draining,
      });
    }
    coordinator_state.shutdown_token.cancel();

    let drain_timeout = Duration::from_secs(coordinator_state.config.shutdown_timeout_secs);
    info!(
      timeout_secs = coordinator_state.config.shutdown_timeout_secs,
      "entering draining phase, draining active sessions"
    );
    let report = coordinator_state.sessions.drain_all(drain_timeout).await;
    if report.forced_count > 0 {
      warn!(
        graceful = report.graceful_count,
        forced = report.forced_count,
        "session drain completed with forced terminations"
      );
    } else {
      info!(
        graceful = report.graceful_count,
        forced = report.forced_count,
        "session drain completed"
      );
    }
    coordinator_state.quota.shutdown().await;

    if coordinator_state.service_state() == ServiceState::Draining
      && let Err(err) = coordinator_state.transition_service_state(ServiceState::Stopped)
    {
      error!(error = %err, "failed to enter stopped state");
    }
    coordinator_state.http_shutdown_token.cancel();
  });

  // 7. 运行 Axum 服务，仅在二级令牌 http_shutdown_token 触发时关闭监听与长连接。
  let router = build_router(Arc::clone(&app_state));
  let server = axum::serve(
    listener,
    router.into_make_service_with_connect_info::<SocketAddr>(),
  )
  .with_graceful_shutdown(async move {
    http_shutdown_token.cancelled().await;
  });

  server.await.context("axum server exited with error")?;
  let _ = coordinator.await;

  info!("agy-remote server stopped cleanly");
  Ok(())
}

/// 阻塞等待操作系统停机信号（SIGINT 或 Unix SIGTERM）。
async fn wait_for_shutdown_signal() {
  let ctrl_c = async {
    let _ = tokio::signal::ctrl_c().await;
  };

  #[cfg(unix)]
  let terminate = async {
    if let Ok(mut sigterm) =
      tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
    {
      sigterm.recv().await;
    }
  };

  #[cfg(not(unix))]
  let terminate = std::future::pending::<()>();

  tokio::select! {
    // --- 监听 SIGINT 信号 ---
    _ = ctrl_c => {
      info!("received SIGINT, initiating graceful shutdown");
    }
    // --- 监听 SIGTERM 信号 ---
    _ = terminate => {
      info!("received SIGTERM, initiating graceful shutdown");
    }
  }
}
