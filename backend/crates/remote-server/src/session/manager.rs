//! 会话路由表、命令分发器、ACP 会话打开/恢复编排与服务级 `Draining` 优雅停机协调器。

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use acp_core::{
  AcpClient, AcpEvent, AvailableCommand, ManagedProcess, RemoteSessionSummary,
  SessionLaunchOptions,
};
use agy_ext::AgentExtension;
use anyhow::{Context, Result, bail};
use chrono::Utc;
use tokio::sync::{RwLock, mpsc, watch};
use tokio::task::{JoinHandle, JoinSet};
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

use crate::session::actor::{SessionActor, SessionActorConfig};
use crate::session::command::SessionCommand;
use crate::session::state::{SessionRunState, SessionRuntimeView, TurnAccumulator};
use crate::storage::{Storage, StoredSession};
use crate::ws::{WsEvent, WsHub};

/// 路由表内单个活跃会话的句柄条目。
pub struct SessionEntry {
  /// 发往对应 `SessionActor` 的命令发送端。
  pub cmd_tx: mpsc::Sender<SessionCommand>,
  /// 供 HTTP 读路径零阻塞读取的只读快照订阅端。
  pub state_rx: watch::Receiver<SessionRuntimeView>,
  /// 该会话的优雅退出信号令牌。
  pub session_token: CancellationToken,
  /// 该会话的总超时强制回收令牌。
  pub force_token: CancellationToken,
  /// `SessionActor` 异步任务句柄（排空等待阶段由 `drain_all` 接管）。
  pub join_handle: Option<JoinHandle<()>>,
}

/// 服务停机阶段会话排空统计报告。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DrainReport {
  /// 在总超时前自然完成收尾的会话数。
  pub graceful_count: usize,
  /// 到达总超时后经由强制回收结束的会话数。
  pub forced_count: usize,
}

/// 会话路由管理器：维护活跃会话映射并负责优雅停机协调。
pub struct SessionManager {
  routes: RwLock<HashMap<String, SessionEntry>>,
  lifecycle_locks: tokio::sync::Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
  storage: Arc<Storage>,
  ws_hub: Arc<WsHub>,
  extension: Arc<dyn AgentExtension>,
}

impl SessionManager {
  /// 创建空的会话路由管理器（通过 `Arc` 注入依赖）。
  pub fn new(
    storage: Arc<Storage>,
    ws_hub: Arc<WsHub>,
    extension: Arc<dyn AgentExtension>,
  ) -> Self {
    Self {
      routes: RwLock::new(HashMap::new()),
      lifecycle_locks: tokio::sync::Mutex::new(HashMap::new()),
      storage,
      ws_hub,
      extension,
    }
  }

  /// 获取指定 `session_id` 的生命周期串行互斥锁（同一会话的打开、重连、`/undo` 严格串行）。
  pub async fn session_lifecycle_lock(&self, session_id: &str) -> Arc<tokio::sync::Mutex<()>> {
    let mut map = self.lifecycle_locks.lock().await;
    Arc::clone(
      map
        .entry(session_id.to_string())
        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
    )
  }

  /// 返回关联存储层引用。
  pub fn storage(&self) -> &Arc<Storage> {
    &self.storage
  }

  /// 返回关联 WebSocket 广播中心引用。
  pub fn ws_hub(&self) -> &Arc<WsHub> {
    &self.ws_hub
  }

  /// 返回关联扩展层引用。
  pub fn extension(&self) -> &Arc<dyn AgentExtension> {
    &self.extension
  }

  /// 通过临时 ACP 子进程查询指定目录下的可加载历史会话列表（`session/list`）。
  pub async fn list_history_sessions(
    &self,
    cwd: &Path,
    agent_program: &str,
    stop_grace: Duration,
  ) -> Result<Vec<RemoteSessionSummary>> {
    let opts = SessionLaunchOptions {
      cwd: cwd.to_path_buf(),
      sandbox: false,
      dangerously_skip_permissions: false,
      program: Some(agent_program.to_string()),
      agent: None,
    };
    let spec = opts.to_process_spec(agent_program, stop_grace);
    let mut proc = ManagedProcess::spawn(spec).context("spawn acp process for session/list")?;
    let (event_tx, _event_rx) = mpsc::channel(64);
    let client = match AcpClient::attach(&mut proc, event_tx) {
      // --- 传输挂载成功 ---
      Ok(c) => c,
      // --- 失败时先优雅回收子进程 ---
      Err(err) => {
        let _ = proc.graceful_terminate(stop_grace).await;
        return Err(err.into());
      }
    };
    if let Err(err) = client.initialize().await {
      drop(client);
      let _ = proc.graceful_terminate(stop_grace).await;
      return Err(err.into());
    }
    let sessions = match client.session_list(cwd).await {
      // --- 查询成功 ---
      Ok(list) => list,
      // --- 失败时先优雅回收子进程 ---
      Err(err) => {
        drop(client);
        let _ = proc.graceful_terminate(stop_grace).await;
        return Err(err.into());
      }
    };
    drop(client);
    let _ = proc.graceful_terminate(stop_grace).await;
    Ok(sessions)
  }

  /// 新建或打开历史会话：
  /// - 已在路由表活跃时直接复用；
  /// - 无 `session_id` 时调用 `session/new`；
  /// - 有 `session_id` 且本地已有 `turns` 缓存时走 `session/resume`（不重复回放）；
  /// - 首次打开未缓存历史会话时走 `session/load` 并重建多轮 `turns` 幂等写入数据库。
  pub async fn open_or_resume_session(
    &self,
    options: SessionLaunchOptions,
    session_id: Option<String>,
    default_program: &str,
    stop_grace: Duration,
  ) -> Result<SessionRuntimeView> {
    let _guard = if let Some(ref sid) = session_id {
      let lock = self.session_lifecycle_lock(sid).await;
      Some(lock.lock_owned().await)
    } else {
      None
    };
    self
      .open_or_resume_session_unlocked(options, session_id, default_program, stop_grace)
      .await
  }

  /// 内部实现：调用方已持有对应 `session_id` 的生命周期锁（或新建无 `session_id` 会话）。
  pub async fn open_or_resume_session_unlocked(
    &self,
    options: SessionLaunchOptions,
    session_id: Option<String>,
    default_program: &str,
    stop_grace: Duration,
  ) -> Result<SessionRuntimeView> {
    if let Some(existing_id) = &session_id {
      let existing_state = {
        let routes = self.routes.read().await;
        routes
          .get(existing_id)
          .map(|entry| entry.state_rx.borrow().clone())
      };
      if let Some(view) = existing_state {
        if matches!(
          view.run_state,
          SessionRunState::Faulted | SessionRunState::Closing
        ) {
          // P2-R6: 命中失效会话时自动移除并触发旧 Actor 退出，随后走 session/resume 重建恢复。
          if let Some(stale) = self.remove_session(existing_id).await {
            stale.session_token.cancel();
          }
        } else {
          return Ok(view);
        }
      }
    }

    let spec = options.to_process_spec(default_program, stop_grace);
    let agent_program = spec.program.clone();
    let mut proc = ManagedProcess::spawn(spec).context("spawn acp process")?;

    let (acp_tx, mut acp_rx) = mpsc::channel::<AcpEvent>(256);
    let client = match AcpClient::attach(&mut proc, acp_tx.clone()) {
      // --- 传输挂载成功 ---
      Ok(c) => c,
      // --- 挂载失败显式回收子进程 ---
      Err(err) => {
        let _ = proc.graceful_terminate(stop_grace).await;
        return Err(err.into());
      }
    };
    if let Err(err) = client.initialize().await {
      drop(client);
      let _ = proc.graceful_terminate(stop_grace).await;
      return Err(err).context("acp initialize failed");
    }

    let mut initial_title = String::new();
    let mut initial_commands: Vec<AvailableCommand> = Vec::new();
    let mut replayed_turns: Vec<TurnAccumulator> = Vec::new();

    let requested_session_id = session_id.clone();
    let init_res = match session_id {
      // --- 新建会话 ---
      None => {
        await_init_with_metadata_drain(
          client.session_new(&options.cwd),
          &mut acp_rx,
          &mut initial_title,
          &mut initial_commands,
        )
        .await
      }
      // --- 打开已有会话：走 session/load 获取最新历史并与本地库最后一轮对比，增量补齐新增轮次 ---
      Some(target_id) => {
        let load_res = await_load_with_replay_drain(
          &target_id,
          client.session_load(&target_id, &options.cwd),
          &mut acp_rx,
          &mut replayed_turns,
          &mut initial_title,
          &mut initial_commands,
        )
        .await;
        match load_res {
          Ok(res) => Ok(res),
          // 仅当 Agent 不支持 session/load（-32601）时回退 session/resume
          Err(acp_core::AcpError::JsonRpc { code: -32601, .. }) => {
            await_init_with_metadata_drain(
              client.session_resume(&target_id, &options.cwd),
              &mut acp_rx,
              &mut initial_title,
              &mut initial_commands,
            )
            .await
          }
          Err(err) => Err(err),
        }
      }
    };
    let init_result = match init_res {
      // --- 会话初始化成功 ---
      Ok(res) => res,
      // --- 仅当明确返回 -32002（会话不存在）时清理自有库；-32603 读取失败保留本地历史 ---
      Err(acp_core::AcpError::JsonRpc { code, message, .. }) if code == -32002 => {
        drop(client);
        let _ = proc.graceful_terminate(stop_grace).await;
        if let Some(target_id) = &requested_session_id {
          warn!(session_id = %target_id, code, %message, "pruning missing session after ACP open error");
          let _ = self.storage.delete_session(target_id);
          self.ws_hub.broadcast(WsEvent::SessionDeleted {
            session_id: target_id.clone(),
          });
        }
        bail!("session_not_found_in_agent: {message}");
      }
      // --- 失败时先释放 client 再优雅回收子进程 ---
      Err(err) => {
        drop(client);
        let _ = proc.graceful_terminate(stop_grace).await;
        return Err(err.into());
      }
    };

    let real_session_id = init_result.session_id.clone();
    if real_session_id.is_empty() {
      drop(client);
      let _ = proc.graceful_terminate(stop_grace).await;
      bail!("acp server returned empty session_id");
    }

    // 消费初始化附带通知（如 available_commands_update / session_info_update）。
    drain_init_metadata(&mut acp_rx, &mut initial_title, &mut initial_commands);

    let mut mode_id = init_result
      .current_mode_id()
      .unwrap_or_else(|| "default".to_string());
    let mut model_id = init_result.current_model_id().unwrap_or_default();
    let mut config_options = init_result.config_options;

    // 永久化默认配置策略：已手动选过则恢复入库值，否则默认应用 Auto 模式与默认模型/思考深度。
    let (saved_model, saved_thought, saved_mode) = self
      .storage
      .get_selected_session_prefs(&real_session_id)
      .unwrap_or((None, None, None));
    config_options = apply_preferred_session_config(
      &client,
      &real_session_id,
      config_options,
      saved_model.as_deref(),
      saved_thought.as_deref(),
      saved_mode.as_deref(),
    )
    .await;
    if let Some(md) = config_options.iter().find(|o| o.id == "mode")
      && !md.current_value.is_empty()
    {
      mode_id = md.current_value.clone();
    }
    if let Some(m) = config_options.iter().find(|o| o.id == "model")
      && !m.current_value.is_empty()
    {
      model_id = m.current_value.clone();
    }

    info!(
      session_id = %real_session_id,
      cwd = %options.cwd.display(),
      mode_id = %mode_id,
      model_id = %model_id,
      sandbox = options.sandbox,
      skip_permissions = options.dangerously_skip_permissions,
      replayed_turns = replayed_turns.len(),
      "acp session initialized"
    );

    let now = Utc::now().to_rfc3339();
    let existing_pinned = self
      .storage
      .get_session(&real_session_id)
      .ok()
      .flatten()
      .map(|s| s.pinned)
      .unwrap_or(false);
    let stored_session = StoredSession {
      session_id: real_session_id.clone(),
      cwd: options.cwd.to_string_lossy().to_string(),
      title: initial_title.clone(),
      custom_title: false,
      pinned: existing_pinned,
      sort_order: 0,
      auto_play: true,
      approval_sound: true,
      mode_id: mode_id.clone(),
      model_id: model_id.clone(),
      config_options_json: serde_json::to_string(&config_options)
        .unwrap_or_else(|_| "[]".to_string()),
      available_commands_json: serde_json::to_string(&initial_commands)
        .unwrap_or_else(|_| "[]".to_string()),
      sandbox: options.sandbox,
      skip_permissions: options.dangerously_skip_permissions,
      usage_used: 0,
      usage_size: 0,
      run_state: "idle".to_string(),
      created_at: now.clone(),
      updated_at: now,
    };
    self.storage.upsert_session(&stored_session)?;

    if !replayed_turns.is_empty() {
      let last_db = self
        .storage
        .list_turns(&real_session_id, 1, None)
        .ok()
        .and_then(|mut v| v.pop());
      match last_db {
        None => {
          for acc in replayed_turns {
            let stored_turn = acc.to_stored_turn("done", Some("end_turn".to_string()), None);
            let _ = self.storage.upsert_turn(&stored_turn);
          }
        }
        Some(db_last) => {
          let replayed_indices: std::collections::HashSet<i64> =
            replayed_turns.iter().map(|acc| acc.turn_index).collect();
          let mut deleted = 0usize;
          if let Ok(db_indices) = self.storage.list_turn_indices(&real_session_id) {
            for idx in db_indices {
              if !replayed_indices.contains(&idx)
                && self.storage.delete_turn_by_index(&real_session_id, idx).is_ok()
              {
                deleted += 1;
              }
            }
          }

          let acp_last = replayed_turns.last().unwrap();
          let acp_last_index = acp_last.turn_index;
          let same_last = deleted == 0
            && db_last.turn_index == acp_last_index
            && db_last.user_text.trim() == acp_last.user_text.trim()
            && db_last.response_text.trim() == acp_last.response_text.trim();
          if !same_last {
            let mut synced = 0usize;
            for acc in replayed_turns {
              let should_upsert = acc.turn_index > db_last.turn_index
                || (acc.turn_index == db_last.turn_index
                  && (db_last.user_text.trim() != acc.user_text.trim()
                    || db_last.response_text.trim() != acc.response_text.trim()))
                || (deleted > 0 && acc.turn_index == acp_last_index);
              if should_upsert {
                let stored_turn = acc.to_stored_turn("done", Some("end_turn".to_string()), None);
                if self.storage.upsert_turn(&stored_turn).is_ok() {
                  synced += 1;
                }
              }
            }
            if synced > 0 || deleted > 0 {
              tracing::info!(
                session_id = %real_session_id,
                db_last_index = db_last.turn_index,
                synced_turns = synced,
                deleted_turns = deleted,
                "synced incremental turns from ACP replay"
              );
            }
          }
        }
      }
    }

    let (cmd_tx, cmd_rx) = mpsc::channel(64);
    let ext_rx = self.extension.subscribe_session(&real_session_id);
    let initial_view = SessionRuntimeView::initial(
      real_session_id.clone(),
      options.cwd.clone(),
      proc.state(),
    );
    let (state_tx, state_rx) = watch::channel(initial_view);
    let session_token = CancellationToken::new();
    let force_token = CancellationToken::new();

    let actor = SessionActor::new(SessionActorConfig {
      session_id: real_session_id.clone(),
      cwd: options.cwd,
      title: initial_title,
      mode_id,
      model_id,
      config_options,
      available_commands: initial_commands,
      sandbox: options.sandbox,
      skip_permissions: options.dangerously_skip_permissions,
      agent_program,
      agent_name: options.agent,
      cmd_rx,
      acp_tx: Some(acp_tx),
      acp_rx,
      ext_rx,
      state_tx,
      ws_hub: Arc::clone(&self.ws_hub),
      storage: Some(Arc::clone(&self.storage)),
      acp_client: Some(client),
      process: Some(proc),
      shutdown_token: session_token.clone(),
      force_token: force_token.clone(),
      process_stop_grace: stop_grace,
    });

    let view = state_rx.borrow().clone();
    let join_handle = tokio::spawn(actor.run());
    let register_res = self
      .register_session(
        real_session_id.clone(),
        SessionEntry {
          cmd_tx,
          state_rx,
          session_token: session_token.clone(),
          force_token,
          join_handle: Some(join_handle),
        },
      )
      .await;

    if let Err(err) = register_res {
      // 并发打开同一会话发生注册冲突时，立即优雅回收刚启动的冗余 Actor 与子进程。
      session_token.cancel();
      if let Some(existing) = self.routes.read().await.get(&real_session_id) {
        return Ok(existing.state_rx.borrow().clone());
      }
      return Err(err);
    }

    Ok(view)
  }

  /// 注册活跃会话条目；若会话 ID 已存在则返回冲突错误。
  pub async fn register_session(&self, id: String, entry: SessionEntry) -> Result<()> {
    let mut routes = self.routes.write().await;
    if routes.contains_key(&id) {
      bail!("session `{id}` is already registered");
    }
    routes.insert(id, entry);
    Ok(())
  }

  /// 从路由表移除并返回指定会话条目。
  pub async fn remove_session(&self, id: &str) -> Option<SessionEntry> {
    let mut routes = self.routes.write().await;
    routes.remove(id)
  }

  /// 向目标会话分发命令；查表克隆 `Sender` 后立即释放路由表读锁，绝不持锁 await。
  pub async fn dispatch(&self, id: &str, cmd: SessionCommand) -> Result<()> {
    let cmd_tx = {
      let routes = self.routes.read().await;
      routes.get(id).map(|entry| entry.cmd_tx.clone())
    };

    let Some(tx) = cmd_tx else {
      bail!("session `{id}` not found");
    };

    tx.send(cmd)
      .await
      .map_err(|_| anyhow::anyhow!("session `{id}` actor channel closed"))?;
    Ok(())
  }

  /// 按会话 ID 直读单个活跃会话的只读运行快照。
  pub async fn get_runtime_view(&self, id: &str) -> Option<SessionRuntimeView> {
    let routes = self.routes.read().await;
    routes.get(id).map(|entry| entry.state_rx.borrow().clone())
  }

  /// 零阻塞遍历所有活跃会话的只读运行快照（供 HTTP `GET /api/v1/sessions` 直读）。
  pub async fn list_runtime_views(&self) -> Vec<SessionRuntimeView> {
    let pinned_map: std::collections::HashMap<String, bool> = self
      .storage
      .list_sessions()
      .unwrap_or_default()
      .into_iter()
      .map(|s| (s.session_id, s.pinned))
      .collect();
    let routes = self.routes.read().await;
    routes
      .values()
      .map(|entry| {
        let mut view = entry.state_rx.borrow().clone();
        if let Some(&pinned) = pinned_map.get(&view.session_id) {
          view.pinned = pinned;
        }
        view
      })
      .collect()
  }

  /// 返回当前已注册的活跃会话数量。
  pub async fn active_count(&self) -> usize {
    self.routes.read().await.len()
  }

  /// 启动专用后台轮询协程：周期检查 `conversation_summaries.db` 签名变化并清理外部已删除的非活跃会话。
  pub fn spawn_external_deletion_reaper(
    self: &Arc<Self>,
    interval: Duration,
    shutdown_token: CancellationToken,
  ) -> JoinHandle<()> {
    let mgr = Arc::clone(self);
    tokio::spawn(async move {
      let mut last_sig: Option<(u128, u64, u128, u64)> = None;
      let mut last_ann_sig: Option<(usize, u128)> = None;
      let mut ticker = tokio::time::interval(interval);
      loop {
        tokio::select! {
          // --- 优雅停机退出 ---
          _ = shutdown_token.cancelled() => {
            break;
          }
          // --- 周期对账外部删会话与 annotations/*.pbtxt 标题变更 ---
          _ = ticker.tick() => {
            // 1. 外部删除对账
            let sig = mgr.extension.summaries_signature();
            if sig.is_some() && (last_sig.is_none() || sig != last_sig) {
              last_sig = sig;
              if let (Ok(Some(valid_ids)), Ok(stored_sessions)) = (
                mgr.extension.list_valid_session_ids(),
                mgr.storage.list_sessions(),
              ) {
                let active_views: std::collections::HashMap<String, SessionRuntimeView> = mgr
                  .list_runtime_views()
                  .await
                  .into_iter()
                  .map(|v| (v.session_id.clone(), v))
                  .collect();
                for sess in stored_sessions {
                  if valid_ids.contains(&sess.session_id) {
                    continue;
                  }
                  if let Some(view) = active_views.get(&sess.session_id) {
                    let is_idle_or_faulted = matches!(
                      view.run_state,
                      SessionRunState::Idle | SessionRunState::Faulted
                    );
                    let has_history_turns = mgr.storage.count_turns(&sess.session_id).unwrap_or(0) > 0;
                    if !is_idle_or_faulted || !has_history_turns {
                      continue;
                    }
                    let (tx, rx) = tokio::sync::oneshot::channel();
                    if mgr
                      .dispatch(&sess.session_id, SessionCommand::Close { reply: tx })
                      .await
                      .is_ok()
                    {
                      let _ = rx.await;
                      mgr.remove_session(&sess.session_id).await;
                    }
                  }
                  if mgr.storage.delete_session(&sess.session_id).unwrap_or(false) {
                    info!(
                      session_id = %sess.session_id,
                      pinned = sess.pinned,
                      "pruned externally deleted session"
                    );
                    mgr.ws_hub.broadcast(WsEvent::SessionDeleted {
                      session_id: sess.session_id,
                    });
                  }
                }
              }
            }

            // 2. 外部 annotations/*.pbtxt 会话标题变更同步
            let ann_sig = mgr.extension.annotations_signature();
            if ann_sig.is_some() && (last_ann_sig.is_none() || ann_sig != last_ann_sig) {
              last_ann_sig = ann_sig;
              let titles = mgr.extension.load_annotation_titles();
              if !titles.is_empty()
                && let Ok(stored_sessions) = mgr.storage.list_sessions()
              {
                for sess in stored_sessions {
                  let Some(ext_title) = titles.get(&sess.session_id) else {
                    continue;
                  };
                  if ext_title.is_empty() || ext_title == &sess.title {
                    continue;
                  }
                  let patch = crate::storage::SessionPatch {
                    title: Some(ext_title.clone()),
                    pinned: None,
                    auto_play: None,
                    approval_sound: None,
                  };
                  if mgr.storage.patch_session(&sess.session_id, &patch).is_ok() {
                    info!(
                      session_id = %sess.session_id,
                      old_title = %sess.title,
                      new_title = %ext_title,
                      "synced externally renamed session title from annotations"
                    );
                    let _ = mgr
                      .dispatch(
                        &sess.session_id,
                        SessionCommand::UpdateTitle {
                          title: ext_title.clone(),
                        },
                      )
                      .await;
                  }
                }
              }
            }
          }
        }
      }
    })
  }

  /// 执行服务停机排空：
  /// 1. 保留路由表条目以支持 Draining 期查询与审批/取消分发，同时触发所有会话 `session_token`；
  /// 2. 并发等待各会话自然退出并逐个从路由表移除；
  /// 3. 到达总超时后并发触发剩余会话 `force_token` 并等待全部回收完成。
  pub async fn drain_all(&self, timeout: Duration) -> DrainReport {
    let mut pending_force: HashMap<String, CancellationToken> = HashMap::new();
    let mut waiters: JoinSet<(String, bool)> = JoinSet::new();

    {
      let mut routes = self.routes.write().await;
      if routes.is_empty() {
        return DrainReport {
          graceful_count: 0,
          forced_count: 0,
        };
      }
      info!(count = routes.len(), "draining active sessions");
      for (session_id, entry) in routes.iter_mut() {
        entry.session_token.cancel();
        pending_force.insert(session_id.clone(), entry.force_token.clone());
        if let Some(handle) = entry.join_handle.take() {
          let sid = session_id.clone();
          waiters.spawn(async move {
            let ok = handle.await.is_ok();
            (sid, ok)
          });
        }
      }
    }

    let deadline = tokio::time::Instant::now() + timeout;
    let mut graceful_count = 0usize;
    let mut forced_count = 0usize;

    // 阶段 1：并发等待在总超时前自然完成的会话，退出即从路由表移除。
    while !waiters.is_empty() {
      let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
      if remaining.is_zero() {
        break;
      }
      match tokio::time::timeout(remaining, waiters.join_next()).await {
        // --- 会话在超时前退出 ---
        Ok(Some(Ok((session_id, ok)))) => {
          pending_force.remove(&session_id);
          self.remove_session(&session_id).await;
          if ok {
            graceful_count += 1;
          } else {
            warn!(session_id = %session_id, "session actor panicked during drain");
            forced_count += 1;
          }
        }
        // --- 外层等待任务异常 ---
        Ok(Some(Err(join_err))) => {
          warn!(error = %join_err, "drain waiter task failed");
          forced_count += 1;
        }
        // --- 全部完成 ---
        Ok(None) => break,
        // --- 到达总超时 ---
        Err(_) => break,
      }
    }

    // 阶段 2：对仍未退出的全部会话并发触发强制回收令牌，避免串行叠加超时。
    if !pending_force.is_empty() {
      warn!(
        remaining = pending_force.len(),
        "drain timeout reached, forcing concurrent termination"
      );
      for token in pending_force.values() {
        token.cancel();
      }
    }

    while let Some(res) = waiters.join_next().await {
      if let Ok((session_id, _)) = res {
        self.remove_session(&session_id).await;
      }
      forced_count += 1;
    }

    self.routes.write().await.clear();

    DrainReport {
      graceful_count,
      forced_count,
    }
  }
}

/// 处理单条 `session/load` 历史回放事件。
fn apply_replay_event(
  session_id: &str,
  ev: AcpEvent,
  current: &mut Option<TurnAccumulator>,
  turns: &mut Vec<TurnAccumulator>,
  title: &mut String,
  commands: &mut Vec<AvailableCommand>,
) {
  match ev {
    // --- 遇到新用户输入即开启新一轮 ---
    AcpEvent::UserMessageChunk { text } => {
      if let Some(prev) = current.take() {
        turns.push(prev);
      }
      let idx = turns.len() as i64;
      *current = Some(TurnAccumulator::new(
        0,
        session_id.to_string(),
        idx,
        text,
        "[]".to_string(),
      ));
    }
    // --- 归集思考分块 ---
    AcpEvent::AgentThoughtChunk { text, .. } => {
      if let Some(acc) = current.as_mut() {
        acc.apply_thought_chunk(&text);
      }
    }
    // --- 归集正文分块 ---
    AcpEvent::AgentMessageChunk { text } => {
      if let Some(acc) = current.as_mut() {
        acc.apply_message_chunk(&text);
      }
    }
    // --- 归集工具调用与计划 ---
    AcpEvent::ToolCallUpdated { tool_call } => {
      if let Some(acc) = current.as_mut() {
        acc.upsert_tool_call(tool_call);
      }
    }
    // --- 同步标题 ---
    AcpEvent::SessionInfoUpdated { title: Some(t) } if !t.trim().is_empty() => {
      *title = t;
    }
    // --- 同步命令 ---
    AcpEvent::AvailableCommandsUpdated { commands: cmds } => {
      *commands = cmds;
    }
    // --- 其余事件忽略 ---
    _ => {}
  }
}

/// 并发驱动 `session/load` 与回放通道消费，避免长会话回放帧超过有界通道容量（256）导致双向死锁。
async fn await_load_with_replay_drain<F, T>(
  session_id: &str,
  fut: F,
  rx: &mut mpsc::Receiver<AcpEvent>,
  turns: &mut Vec<TurnAccumulator>,
  title: &mut String,
  commands: &mut Vec<AvailableCommand>,
) -> Result<T, acp_core::AcpError>
where
  F: std::future::Future<Output = Result<T, acp_core::AcpError>>,
{
  let mut current: Option<TurnAccumulator> = None;
  let mut channel_closed = false;
  tokio::pin!(fut);

  let res = loop {
    tokio::select! {
      r = &mut fut => break r,
      ev = rx.recv(), if !channel_closed => {
        match ev {
          // --- 实时消费回放事件 ---
          Some(event) => apply_replay_event(session_id, event, &mut current, turns, title, commands),
          // --- 通道关闭停止监听 ---
          None => channel_closed = true,
        }
      }
    }
  };

  if res.is_ok() {
    while let Ok(ev) = rx.try_recv() {
      apply_replay_event(session_id, ev, &mut current, turns, title, commands);
    }
    if let Some(last) = current {
      turns.push(last);
    }
  }
  res
}

/// 并发驱动 `session/new` / `session/resume` 与初始化元数据事件消费，防止通道写满阻塞。
async fn await_init_with_metadata_drain<F, T>(
  fut: F,
  rx: &mut mpsc::Receiver<AcpEvent>,
  title: &mut String,
  commands: &mut Vec<AvailableCommand>,
) -> Result<T, acp_core::AcpError>
where
  F: std::future::Future<Output = Result<T, acp_core::AcpError>>,
{
  let mut channel_closed = false;
  tokio::pin!(fut);

  let res = loop {
    tokio::select! {
      r = &mut fut => break r,
      ev = rx.recv(), if !channel_closed => {
        match ev {
          // --- 同步标题 ---
          Some(AcpEvent::SessionInfoUpdated { title: Some(t) }) if !t.trim().is_empty() => {
            *title = t;
          }
          // --- 同步可用命令 ---
          Some(AcpEvent::AvailableCommandsUpdated { commands: cmds }) => {
            *commands = cmds;
          }
          // --- 其余事件忽略 ---
          Some(_) => {}
          // --- 通道关闭 ---
          None => channel_closed = true,
        }
      }
    }
  };

  if res.is_ok() {
    drain_init_metadata(rx, title, commands);
  }
  res
}

fn drain_init_metadata(
  rx: &mut mpsc::Receiver<AcpEvent>,
  title: &mut String,
  commands: &mut Vec<AvailableCommand>,
) {
  while let Ok(ev) = rx.try_recv() {
    match ev {
      // --- 同步标题 ---
      AcpEvent::SessionInfoUpdated { title: Some(t) } if !t.trim().is_empty() => {
        *title = t;
      }
      // --- 同步可用命令 ---
      AcpEvent::AvailableCommandsUpdated { commands: cmds } => {
        *commands = cmds;
      }
      // --- 其余事件忽略 ---
      _ => {}
    }
  }
}

/// 永久默认模型 ID（未手动选择时生效）。
pub(super) const DEFAULT_MODEL_ID: &str = "gemini-4-neon";
/// 永久默认思考深度（未手动选择时生效）。
pub(super) const DEFAULT_THOUGHT_LEVEL: &str = "low";
/// 永久默认执行模式（未手动选择时生效）。
pub(super) const DEFAULT_MODE_ID: &str = "auto";

/// 按「已入库手动选择优先、否则默认 Auto 模式及默认模型/思考深度」策略同步会话配置项。
pub(super) async fn apply_preferred_session_config(
  client: &AcpClient,
  session_id: &str,
  mut config_options: Vec<acp_core::ConfigOption>,
  saved_model: Option<&str>,
  saved_thought: Option<&str>,
  saved_mode: Option<&str>,
) -> Vec<acp_core::ConfigOption> {
  let target_mode = saved_mode.unwrap_or(DEFAULT_MODE_ID);
  let need_mode = config_options
    .iter()
    .find(|opt| opt.id == "mode")
    .is_some_and(|opt| {
      opt.current_value != target_mode
        && opt.options.iter().any(|choice| choice.value == target_mode)
    });
  if need_mode {
    match client
      .set_config_option(session_id, "mode", target_mode)
      .await
    {
      // --- 模式同步成功 ---
      Ok(updated) => {
        info!(
          session_id = %session_id,
          mode = %target_mode,
          from_saved = saved_mode.is_some(),
          "applied preferred mode"
        );
        if !updated.is_empty() {
          config_options = updated;
        }
      }
      // --- 同步失败仅告警不阻断会话打开 ---
      Err(err) => {
        warn!(
          session_id = %session_id,
          mode = %target_mode,
          error = %err,
          "failed to apply preferred mode"
        );
      }
    }
  }

  if !config_options.iter().any(|opt| opt.id == "model") {
    warn!(
      session_id = %session_id,
      options_count = config_options.len(),
      "acp session initialized without model options; upstream model list fetch may have timed out"
    );
    return config_options;
  }

  let target_model = saved_model.unwrap_or(DEFAULT_MODEL_ID);
  let need_model = config_options
    .iter()
    .find(|opt| opt.id == "model")
    .is_some_and(|opt| {
      opt.current_value != target_model
        && opt.options.iter().any(|choice| choice.value == target_model)
    });
  if need_model {
    match client
      .set_config_option(session_id, "model", target_model)
      .await
    {
      // --- 模型同步成功 ---
      Ok(updated) => {
        info!(
          session_id = %session_id,
          model = %target_model,
          from_saved = saved_model.is_some(),
          "applied preferred model"
        );
        if !updated.is_empty() {
          config_options = updated;
        }
      }
      // --- 同步失败仅告警不阻断会话打开 ---
      Err(err) => {
        warn!(
          session_id = %session_id,
          model = %target_model,
          error = %err,
          "failed to apply preferred model"
        );
      }
    }
  }

  let target_thought = saved_thought.unwrap_or(DEFAULT_THOUGHT_LEVEL);
  let need_thought = config_options
    .iter()
    .find(|opt| opt.id == "thought_level")
    .is_some_and(|opt| {
      opt.current_value != target_thought
        && opt
          .options
          .iter()
          .any(|choice| choice.value == target_thought)
    });
  if need_thought {
    match client
      .set_config_option(session_id, "thought_level", target_thought)
      .await
    {
      // --- 思考深度同步成功 ---
      Ok(updated) => {
        info!(
          session_id = %session_id,
          thought_level = %target_thought,
          from_saved = saved_thought.is_some(),
          "applied preferred thought_level"
        );
        if !updated.is_empty() {
          config_options = updated;
        }
      }
      // --- 同步失败仅告警不阻断会话打开 ---
      Err(err) => {
        warn!(
          session_id = %session_id,
          thought_level = %target_thought,
          error = %err,
          "failed to apply preferred thought_level"
        );
      }
    }
  }

  config_options
}
