//! 自有 SQLite WAL 数据库初始化、Schema v3 幂等迁移与会话/轮次/审批/日志持久化。

use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;

use acp_core::{JsonRpcId, PermissionOption, PlanStep, ToolCallUpdate, TurnUsage};
use anyhow::{Context, Result};
use chrono::Utc;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 当前 Schema 版本号（P3 升级至 v3）。
const LATEST_SCHEMA_VERSION: i64 = 3;

/// 持久化会话记录（对应 `sessions` 表）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredSession {
  pub session_id: String,
  pub cwd: String,
  pub title: String,
  #[serde(default)]
  pub custom_title: bool,
  #[serde(default)]
  pub pinned: bool,
  #[serde(default)]
  pub sort_order: i64,
  #[serde(default = "default_true")]
  pub auto_play: bool,
  #[serde(default = "default_true")]
  pub approval_sound: bool,
  pub mode_id: String,
  pub model_id: String,
  pub config_options_json: String,
  pub available_commands_json: String,
  pub sandbox: bool,
  pub skip_permissions: bool,
  pub usage_used: u64,
  pub usage_size: u64,
  pub run_state: String,
  pub created_at: String,
  pub updated_at: String,
}

fn default_true() -> bool {
  true
}

/// 持久化轮次记录（对应 `turns` 表）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredTurn {
  pub id: i64,
  pub session_id: String,
  pub turn_index: i64,
  pub user_text: String,
  pub user_images_json: String,
  pub thinking_text: String,
  pub response_text: String,
  pub tool_calls: Vec<ToolCallUpdate>,
  pub plan_steps: Vec<PlanStep>,
  pub stop_reason: Option<String>,
  pub usage: Option<TurnUsage>,
  pub status: String,
  pub created_at: String,
  pub updated_at: String,
}

/// 持久化待审批记录（对应 `pending_approvals` 表）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingApprovalRecord {
  pub session_id: String,
  pub request_id: JsonRpcId,
  pub tool_call_id: String,
  pub tool_name: String,
  pub title: String,
  pub args: Value,
  pub options: Vec<PermissionOption>,
  pub created_at: String,
}

/// 持久化后端服务日志条目（对应 `service_logs` 表）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServiceLogEntry {
  pub id: i64,
  pub level: String,
  pub target: String,
  pub session_id: Option<String>,
  pub message: String,
  pub unread: bool,
  pub created_at: String,
}

/// 批量写入 `service_logs` 的输入条目。
#[derive(Debug, Clone)]
pub struct NewServiceLog {
  pub level: String,
  pub target: String,
  pub session_id: Option<String>,
  pub message: String,
  pub unread: bool,
  pub created_at: String,
}

/// 会话偏好更新补丁（`PATCH /api/v1/sessions/{id}`）。
#[derive(Debug, Default, Deserialize)]
pub struct SessionPatch {
  pub title: Option<String>,
  pub pinned: Option<bool>,
  pub auto_play: Option<bool>,
  pub approval_sound: Option<bool>,
}

/// 自有 SQLite 存储层（WAL 模式 + 增量空间回收，线程安全互斥连接）。
pub struct Storage {
  db_path: PathBuf,
  conn: Mutex<Connection>,
}

impl Storage {
  /// 打开或创建 SQLite 数据库并配置 WAL、外键约束、增量回收与忙等待超时。
  pub fn open(db_path: PathBuf) -> Result<Self> {
    if let Some(parent) = db_path.parent() {
      fs::create_dir_all(parent)
        .with_context(|| format!("failed to create db directory {}", parent.display()))?;
    }

    let conn = Connection::open(&db_path)
      .with_context(|| format!("failed to open sqlite db {}", db_path.display()))?;

    conn
      .execute_batch(
        "PRAGMA auto_vacuum = INCREMENTAL;
         PRAGMA journal_mode = WAL;
         PRAGMA foreign_keys = ON;
         PRAGMA busy_timeout = 5000;",
      )
      .context("failed to apply sqlite pragmas")?;

    Ok(Self {
      db_path,
      conn: Mutex::new(conn),
    })
  }

  /// 返回数据库文件路径。
  pub fn db_path(&self) -> &PathBuf {
    &self.db_path
  }

  /// 执行幂等 Schema 迁移（v1 -> v2 -> v3）。
  pub fn migrate(&self) -> Result<()> {
    let conn = self.lock_conn()?;
    conn
      .execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
          version INTEGER PRIMARY KEY,
          applied_at TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS settings (
          key TEXT PRIMARY KEY,
          value_json TEXT NOT NULL,
          updated_at TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS sessions (
          session_id TEXT PRIMARY KEY,
          cwd TEXT NOT NULL,
          title TEXT NOT NULL DEFAULT '',
          custom_title INTEGER NOT NULL DEFAULT 0,
          pinned INTEGER NOT NULL DEFAULT 0,
          sort_order INTEGER NOT NULL DEFAULT 0,
          auto_play INTEGER NOT NULL DEFAULT 1,
          approval_sound INTEGER NOT NULL DEFAULT 1,
          mode_id TEXT NOT NULL DEFAULT 'default',
          model_id TEXT NOT NULL DEFAULT '',
          config_options_json TEXT NOT NULL DEFAULT '[]',
          available_commands_json TEXT NOT NULL DEFAULT '[]',
          sandbox INTEGER NOT NULL DEFAULT 0,
          skip_permissions INTEGER NOT NULL DEFAULT 0,
          usage_used INTEGER NOT NULL DEFAULT 0,
          usage_size INTEGER NOT NULL DEFAULT 0,
          run_state TEXT NOT NULL DEFAULT 'idle',
          created_at TEXT NOT NULL,
          updated_at TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS turns (
          id INTEGER PRIMARY KEY AUTOINCREMENT,
          session_id TEXT NOT NULL,
          turn_index INTEGER NOT NULL,
          user_text TEXT NOT NULL DEFAULT '',
          user_images_json TEXT NOT NULL DEFAULT '[]',
          thinking_text TEXT NOT NULL DEFAULT '',
          response_text TEXT NOT NULL DEFAULT '',
          tool_calls_json TEXT NOT NULL DEFAULT '[]',
          plan_steps_json TEXT NOT NULL DEFAULT '[]',
          stop_reason TEXT,
          usage_json TEXT,
          status TEXT NOT NULL DEFAULT 'running',
          created_at TEXT NOT NULL,
          updated_at TEXT NOT NULL,
          UNIQUE(session_id, turn_index),
          FOREIGN KEY(session_id) REFERENCES sessions(session_id) ON DELETE CASCADE
        );
        CREATE INDEX IF NOT EXISTS idx_turns_session_index ON turns(session_id, turn_index DESC);
        CREATE TABLE IF NOT EXISTS pending_approvals (
          session_id TEXT NOT NULL,
          request_id TEXT NOT NULL,
          request_id_kind TEXT NOT NULL,
          tool_call_id TEXT NOT NULL DEFAULT '',
          tool_name TEXT NOT NULL DEFAULT '',
          title TEXT NOT NULL DEFAULT '',
          args_json TEXT NOT NULL DEFAULT '{}',
          options_json TEXT NOT NULL DEFAULT '[]',
          created_at TEXT NOT NULL,
          PRIMARY KEY(session_id, request_id),
          FOREIGN KEY(session_id) REFERENCES sessions(session_id) ON DELETE CASCADE
        );
        CREATE TABLE IF NOT EXISTS session_permissions (
          session_id TEXT NOT NULL,
          rule TEXT NOT NULL,
          created_at TEXT NOT NULL,
          PRIMARY KEY(session_id, rule),
          FOREIGN KEY(session_id) REFERENCES sessions(session_id) ON DELETE CASCADE
        );
        CREATE TABLE IF NOT EXISTS service_logs (
          id INTEGER PRIMARY KEY AUTOINCREMENT,
          level TEXT NOT NULL,
          target TEXT NOT NULL DEFAULT '',
          session_id TEXT,
          message TEXT NOT NULL,
          unread INTEGER NOT NULL DEFAULT 0,
          created_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_service_logs_level_id ON service_logs(level, id DESC);",
      )
      .context("failed to apply schema v3 tables")?;

    // 兼容从 v2 库升级：查询 PRAGMA table_info(sessions) 按需追加 v3 新增列。
    let existing_cols = query_table_columns(&conn, "sessions")?;
    let extra_cols = [
      ("custom_title", "INTEGER NOT NULL DEFAULT 0"),
      ("pinned", "INTEGER NOT NULL DEFAULT 0"),
      ("sort_order", "INTEGER NOT NULL DEFAULT 0"),
      ("auto_play", "INTEGER NOT NULL DEFAULT 1"),
      ("approval_sound", "INTEGER NOT NULL DEFAULT 1"),
      ("selected_model", "TEXT NOT NULL DEFAULT ''"),
      ("selected_thought_level", "TEXT NOT NULL DEFAULT ''"),
      ("selected_mode", "TEXT NOT NULL DEFAULT ''"),
    ];
    for (col_name, col_def) in extra_cols {
      if !existing_cols.contains(col_name) {
        let sql = format!("ALTER TABLE sessions ADD COLUMN {col_name} {col_def}");
        conn
          .execute(&sql, [])
          .with_context(|| format!("failed to add column sessions.{col_name}"))?;
      }
    }

    for ver in 1..=LATEST_SCHEMA_VERSION {
      let applied: Option<i64> = conn
        .query_row(
          "SELECT version FROM schema_migrations WHERE version = ?1",
          params![ver],
          |row| row.get(0),
        )
        .optional()
        .context("failed to query schema_migrations")?;
      if applied.is_none() {
        let now = Utc::now().to_rfc3339();
        conn
          .execute(
            "INSERT INTO schema_migrations (version, applied_at) VALUES (?1, ?2)",
            params![ver, now],
          )
          .context("failed to record schema migration version")?;
      }
    }

    Ok(())
  }

  /// 读取指定配置键的 JSON 字符串。
  pub fn get_setting(&self, key: &str) -> Result<Option<String>> {
    let conn = self.lock_conn()?;
    let value = conn
      .query_row(
        "SELECT value_json FROM settings WHERE key = ?1",
        params![key],
        |row| row.get(0),
      )
      .optional()
      .context("failed to query setting")?;
    Ok(value)
  }

  /// 写入或更新指定配置键的 JSON 字符串。
  pub fn set_setting(&self, key: &str, value_json: &str) -> Result<()> {
    let conn = self.lock_conn()?;
    let now = Utc::now().to_rfc3339();
    conn
      .execute(
        "INSERT INTO settings (key, value_json, updated_at)
         VALUES (?1, ?2, ?3)
         ON CONFLICT(key) DO UPDATE SET
           value_json = excluded.value_json,
           updated_at = excluded.updated_at",
        params![key, value_json, now],
      )
      .context("failed to upsert setting")?;
    Ok(())
  }

  /// 幂等写入或更新会话元数据（保留用户手动重命名与 UI 偏好）。
  pub fn upsert_session(&self, session: &StoredSession) -> Result<()> {
    let conn = self.lock_conn()?;
    conn
      .execute(
        "INSERT INTO sessions (
           session_id, cwd, title, custom_title, pinned, sort_order, auto_play, approval_sound,
           mode_id, model_id, config_options_json, available_commands_json,
           sandbox, skip_permissions, usage_used, usage_size,
           run_state, created_at, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)
         ON CONFLICT(session_id) DO UPDATE SET
           cwd = excluded.cwd,
           title = CASE
             WHEN sessions.custom_title = 1 THEN sessions.title
             WHEN excluded.title != '' THEN excluded.title
             ELSE sessions.title
           END,
           mode_id = excluded.mode_id,
           model_id = excluded.model_id,
           config_options_json = excluded.config_options_json,
           available_commands_json = excluded.available_commands_json,
           sandbox = excluded.sandbox,
           skip_permissions = excluded.skip_permissions,
           usage_used = excluded.usage_used,
           usage_size = excluded.usage_size,
           run_state = excluded.run_state,
           updated_at = excluded.updated_at",
        params![
          session.session_id,
          session.cwd,
          session.title,
          i64::from(session.custom_title),
          i64::from(session.pinned),
          session.sort_order,
          i64::from(session.auto_play),
          i64::from(session.approval_sound),
          session.mode_id,
          session.model_id,
          session.config_options_json,
          session.available_commands_json,
          i64::from(session.sandbox),
          i64::from(session.skip_permissions),
          session.usage_used as i64,
          session.usage_size as i64,
          session.run_state,
          session.created_at,
          session.updated_at,
        ],
      )
      .context("failed to upsert session")?;
    Ok(())
  }

  /// 查询全部已持久化会话（按置顶、自定义排序与最近更新时间排序）。
  pub fn list_sessions(&self) -> Result<Vec<StoredSession>> {
    let conn = self.lock_conn()?;
    let mut stmt = conn.prepare(
      "SELECT session_id, cwd, title, custom_title, pinned, sort_order, auto_play, approval_sound,
              mode_id, model_id, config_options_json, available_commands_json,
              sandbox, skip_permissions, usage_used, usage_size, run_state, created_at, updated_at
       FROM sessions
       ORDER BY pinned DESC, sort_order ASC, updated_at DESC",
    )?;
    let iter = stmt.query_map([], map_session_row)?;
    let mut out = Vec::new();
    for item in iter {
      out.push(item?);
    }
    Ok(out)
  }

  /// 查询单条会话记录。
  pub fn get_session(&self, session_id: &str) -> Result<Option<StoredSession>> {
    let conn = self.lock_conn()?;
    let item = conn
      .query_row(
        "SELECT session_id, cwd, title, custom_title, pinned, sort_order, auto_play, approval_sound,
                mode_id, model_id, config_options_json, available_commands_json,
                sandbox, skip_permissions, usage_used, usage_size, run_state, created_at, updated_at
         FROM sessions WHERE session_id = ?1",
        params![session_id],
        map_session_row,
      )
      .optional()?;
    Ok(item)
  }

  /// 读取会话手动选择并入库的 `(selected_model, selected_thought_level, selected_mode)`。
  pub fn get_selected_session_prefs(
    &self,
    session_id: &str,
  ) -> Result<(Option<String>, Option<String>, Option<String>)> {
    let conn = self.lock_conn()?;
    let row: Option<(String, String, String)> = conn
      .query_row(
        "SELECT COALESCE(selected_model, ''),
                COALESCE(selected_thought_level, ''),
                COALESCE(selected_mode, '')
         FROM sessions WHERE session_id = ?1",
        params![session_id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
      )
      .optional()?;
    let Some((m, t, mode)) = row else {
      return Ok((None, None, None));
    };
    let model = (!m.trim().is_empty()).then_some(m);
    let thought = (!t.trim().is_empty()).then_some(t);
    let mode_opt = (!mode.trim().is_empty()).then_some(mode);
    Ok((model, thought, mode_opt))
  }

  /// 持久化用户手动选择的模型、思考深度或执行模式到 `sessions` 表。
  pub fn set_selected_session_pref(
    &self,
    session_id: &str,
    model: Option<&str>,
    thought_level: Option<&str>,
    mode: Option<&str>,
  ) -> Result<()> {
    let conn = self.lock_conn()?;
    let now = Utc::now().to_rfc3339();
    if let Some(m) = model {
      conn.execute(
        "UPDATE sessions SET selected_model = ?2, updated_at = ?3 WHERE session_id = ?1",
        params![session_id, m.trim(), now],
      )?;
    }
    if let Some(t) = thought_level {
      conn.execute(
        "UPDATE sessions SET selected_thought_level = ?2, updated_at = ?3 WHERE session_id = ?1",
        params![session_id, t.trim(), now],
      )?;
    }
    if let Some(md) = mode {
      conn.execute(
        "UPDATE sessions SET selected_mode = ?2, updated_at = ?3 WHERE session_id = ?1",
        params![session_id, md.trim(), now],
      )?;
    }
    Ok(())
  }

  /// 更新会话 UI 偏好字段（重命名置 `custom_title=1`、置顶、自动播报、审批提示音）。
  pub fn patch_session(&self, session_id: &str, patch: &SessionPatch) -> Result<Option<StoredSession>> {
    let conn = self.lock_conn()?;
    let now = Utc::now().to_rfc3339();
    if let Some(title) = &patch.title {
      conn.execute(
        "UPDATE sessions SET title = ?2, custom_title = 1, updated_at = ?3 WHERE session_id = ?1",
        params![session_id, title.trim(), now],
      )?;
    }
    if let Some(pinned) = patch.pinned {
      conn.execute(
        "UPDATE sessions SET pinned = ?2, updated_at = ?3 WHERE session_id = ?1",
        params![session_id, i64::from(pinned), now],
      )?;
    }
    if let Some(auto_play) = patch.auto_play {
      conn.execute(
        "UPDATE sessions SET auto_play = ?2, updated_at = ?3 WHERE session_id = ?1",
        params![session_id, i64::from(auto_play), now],
      )?;
    }
    if let Some(approval_sound) = patch.approval_sound {
      conn.execute(
        "UPDATE sessions SET approval_sound = ?2, updated_at = ?3 WHERE session_id = ?1",
        params![session_id, i64::from(approval_sound), now],
      )?;
    }
    drop(conn);
    self.get_session(session_id)
  }

  /// 批量更新会话标签排序。
  pub fn reorder_sessions(&self, ordered_ids: &[String]) -> Result<()> {
    let mut conn = self.lock_conn()?;
    let tx = conn.transaction()?;
    for (idx, cid) in ordered_ids.iter().enumerate() {
      tx.execute(
        "UPDATE sessions SET sort_order = ?2 WHERE session_id = ?1",
        params![cid, idx as i64],
      )?;
    }
    tx.commit()?;
    Ok(())
  }

  /// 服务启动时重置自有库中所有离线会话状态（内存路由表为空，所有旧活跃状态统一置为 `faulted`）。
  pub fn reset_offline_sessions_on_startup(&self) -> Result<(usize, usize, usize)> {
    let conn = self.lock_conn()?;
    let now = Utc::now().to_rfc3339();
    let reset_sessions = conn.execute(
      "UPDATE sessions
       SET run_state = 'faulted', updated_at = ?1
       WHERE run_state != 'faulted'",
      params![now],
    )?;
    let reset_turns = conn.execute(
      "UPDATE turns
       SET status = 'error', stop_reason = 'server_restarted', updated_at = ?1
       WHERE status = 'running'",
      params![now],
    )?;
    let cleared_approvals = conn.execute("DELETE FROM pending_approvals", [])?;
    Ok((reset_sessions, reset_turns, cleared_approvals))
  }

  /// 删除自有库中的会话记录（级联删除 `turns` 与 `pending_approvals`，绝不触碰 `~/.gemini/`）。
  pub fn delete_session(&self, session_id: &str) -> Result<bool> {
    let conn = self.lock_conn()?;
    let affected = conn
      .execute(
        "DELETE FROM sessions WHERE session_id = ?1",
        params![session_id],
      )
      .context("failed to delete session")?;
    Ok(affected > 0)
  }

  /// 更新会话启动级开关（`sandbox` / `skip_permissions`）。
  pub fn update_session_launch_flags(
    &self,
    session_id: &str,
    sandbox: bool,
    skip_permissions: bool,
  ) -> Result<()> {
    let conn = self.lock_conn()?;
    let now = Utc::now().to_rfc3339();
    conn
      .execute(
        "UPDATE sessions SET sandbox = ?2, skip_permissions = ?3, updated_at = ?4
         WHERE session_id = ?1",
        params![
          session_id,
          i64::from(sandbox),
          i64::from(skip_permissions),
          now
        ],
      )
      .context("failed to update session launch flags")?;
    Ok(())
  }

  /// 查询指定会话已缓存的所有 `turn_index`。
  pub fn list_turn_indices(&self, session_id: &str) -> Result<Vec<i64>> {
    let conn = self.lock_conn()?;
    let mut stmt = conn.prepare(
      "SELECT turn_index FROM turns WHERE session_id = ?1 ORDER BY turn_index ASC",
    )?;
    let indices = stmt
      .query_map(params![session_id], |row| row.get::<_, i64>(0))?
      .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(indices)
  }

  /// 按 `(session_id, turn_index)` 单条删除指定轮次记录。
  pub fn delete_turn_by_index(&self, session_id: &str, turn_index: i64) -> Result<()> {
    let conn = self.lock_conn()?;
    conn
      .execute(
        "DELETE FROM turns WHERE session_id = ?1 AND turn_index = ?2",
        params![session_id, turn_index],
      )
      .context("failed to delete turn by index")?;
    Ok(())
  }

  /// 查询指定会话已缓存的轮次数量。
  pub fn count_turns(&self, session_id: &str) -> Result<i64> {
    let conn = self.lock_conn()?;
    let count: i64 = conn
      .query_row(
        "SELECT COUNT(*) FROM turns WHERE session_id = ?1",
        params![session_id],
        |row| row.get(0),
      )
      .context("failed to count turns")?;
    Ok(count)
  }

  /// 计算指定会话的下一个单调递增 `turn_index`。
  pub fn next_turn_index(&self, session_id: &str) -> Result<i64> {
    let conn = self.lock_conn()?;
    let max_idx: Option<i64> = conn
      .query_row(
        "SELECT MAX(turn_index) FROM turns WHERE session_id = ?1",
        params![session_id],
        |row| row.get(0),
      )
      .context("failed to query max turn_index")?;
    Ok(max_idx.map_or(0, |v| v + 1))
  }

  /// 幂等写入或更新单轮对话记录（按 `(session_id, turn_index)` 唯一约束）。
  pub fn upsert_turn(&self, turn: &StoredTurn) -> Result<i64> {
    let conn = self.lock_conn()?;
    let tool_calls_json = serde_json::to_string(&turn.tool_calls)?;
    let plan_steps_json = serde_json::to_string(&turn.plan_steps)?;
    let usage_json = turn
      .usage
      .as_ref()
      .map(serde_json::to_string)
      .transpose()?;

    conn
      .execute(
        "INSERT INTO turns (
           session_id, turn_index, user_text, user_images_json,
           thinking_text, response_text, tool_calls_json, plan_steps_json,
           stop_reason, usage_json, status, created_at, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
         ON CONFLICT(session_id, turn_index) DO UPDATE SET
           user_text = excluded.user_text,
           user_images_json = excluded.user_images_json,
           thinking_text = excluded.thinking_text,
           response_text = excluded.response_text,
           tool_calls_json = excluded.tool_calls_json,
           plan_steps_json = excluded.plan_steps_json,
           stop_reason = excluded.stop_reason,
           usage_json = excluded.usage_json,
           status = excluded.status,
           updated_at = excluded.updated_at",
        params![
          turn.session_id,
          turn.turn_index,
          turn.user_text,
          turn.user_images_json,
          turn.thinking_text,
          turn.response_text,
          tool_calls_json,
          plan_steps_json,
          turn.stop_reason,
          usage_json,
          turn.status,
          turn.created_at,
          turn.updated_at,
        ],
      )
      .context("failed to upsert turn")?;

    let id: i64 = conn
      .query_row(
        "SELECT id FROM turns WHERE session_id = ?1 AND turn_index = ?2",
        params![turn.session_id, turn.turn_index],
        |row| row.get(0),
      )
      .context("failed to query upserted turn id")?;
    Ok(id)
  }

  /// 分页查询会话轮次历史（按 `turn_index DESC` 截取后正序返回）。
  pub fn list_turns(
    &self,
    session_id: &str,
    limit: usize,
    before_turn_index: Option<i64>,
  ) -> Result<Vec<StoredTurn>> {
    let conn = self.lock_conn()?;
    let limit_i64 = limit.clamp(1, 200) as i64;
    let mut rows_out = Vec::new();

    if let Some(before) = before_turn_index {
      let mut stmt = conn.prepare(
        "SELECT id, session_id, turn_index, user_text, user_images_json,
                thinking_text, response_text, tool_calls_json, plan_steps_json,
                stop_reason, usage_json, status, created_at, updated_at
         FROM turns
         WHERE session_id = ?1 AND turn_index < ?2
         ORDER BY turn_index DESC
         LIMIT ?3",
      )?;
      let iter = stmt.query_map(params![session_id, before, limit_i64], map_turn_row)?;
      for item in iter {
        rows_out.push(item?);
      }
    } else {
      let mut stmt = conn.prepare(
        "SELECT id, session_id, turn_index, user_text, user_images_json,
                thinking_text, response_text, tool_calls_json, plan_steps_json,
                stop_reason, usage_json, status, created_at, updated_at
         FROM turns
         WHERE session_id = ?1
         ORDER BY turn_index DESC
         LIMIT ?2",
      )?;
      let iter = stmt.query_map(params![session_id, limit_i64], map_turn_row)?;
      for item in iter {
        rows_out.push(item?);
      }
    }

    rows_out.reverse();
    Ok(rows_out)
  }

  /// 持久化挂起权限审批记录。
  pub fn insert_pending_approval(&self, record: &PendingApprovalRecord) -> Result<()> {
    let conn = self.lock_conn()?;
    let (req_id_str, req_id_kind) = encode_json_rpc_id(&record.request_id);
    let args_json = serde_json::to_string(&record.args)?;
    let options_json = serde_json::to_string(&record.options)?;
    conn
      .execute(
        "INSERT OR REPLACE INTO pending_approvals (
           session_id, request_id, request_id_kind, tool_call_id,
           tool_name, title, args_json, options_json, created_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
          record.session_id,
          req_id_str,
          req_id_kind,
          record.tool_call_id,
          record.tool_name,
          record.title,
          args_json,
          options_json,
          record.created_at,
        ],
      )
      .context("failed to insert pending approval")?;
    Ok(())
  }

  /// 删除单条已处理的权限审批记录。
  /// 查询指定会话已保存的会话级授权规则列表。
  pub fn list_session_permissions(&self, session_id: &str) -> Result<Vec<String>> {
    let conn = self.lock_conn()?;
    let mut stmt = conn.prepare(
      "SELECT rule FROM session_permissions WHERE session_id = ?1 ORDER BY created_at ASC, rule ASC",
    )?;
    let rows = stmt
      .query_map(params![session_id], |row| row.get::<_, String>(0))?
      .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
  }

  /// 幂等新增一条会话级授权规则。
  pub fn add_session_permission(&self, session_id: &str, rule: &str) -> Result<()> {
    let trimmed = rule.trim();
    if trimmed.is_empty() {
      return Ok(());
    }
    let conn = self.lock_conn()?;
    let now = Utc::now().to_rfc3339();
    conn.execute(
      "INSERT OR IGNORE INTO session_permissions (session_id, rule, created_at) VALUES (?1, ?2, ?3)",
      params![session_id, trimmed, now],
    )?;
    Ok(())
  }

  /// 幂等删除一条会话级授权规则。
  pub fn remove_session_permission(&self, session_id: &str, rule: &str) -> Result<()> {
    let conn = self.lock_conn()?;
    conn.execute(
      "DELETE FROM session_permissions WHERE session_id = ?1 AND rule = ?2",
      params![session_id, rule.trim()],
    )?;
    Ok(())
  }

  pub fn delete_pending_approval(&self, session_id: &str, request_id: &JsonRpcId) -> Result<()> {
    let conn = self.lock_conn()?;
    let (req_id_str, _) = encode_json_rpc_id(request_id);
    conn
      .execute(
        "DELETE FROM pending_approvals WHERE session_id = ?1 AND request_id = ?2",
        params![session_id, req_id_str],
      )
      .context("failed to delete pending approval")?;
    Ok(())
  }

  /// 清空指定会话的全部残留权限审批。
  pub fn clear_session_approvals(&self, session_id: &str) -> Result<()> {
    let conn = self.lock_conn()?;
    conn
      .execute(
        "DELETE FROM pending_approvals WHERE session_id = ?1",
        params![session_id],
      )
      .context("failed to clear session approvals")?;
    Ok(())
  }

  /// 查询全部待审批记录。
  pub fn list_pending_approvals(&self) -> Result<Vec<PendingApprovalRecord>> {
    let conn = self.lock_conn()?;
    let mut stmt = conn.prepare(
      "SELECT session_id, request_id, request_id_kind, tool_call_id,
              tool_name, title, args_json, options_json, created_at
       FROM pending_approvals
       ORDER BY created_at ASC",
    )?;
    let iter = stmt.query_map([], |row| {
      let req_id_str: String = row.get(1)?;
      let req_id_kind: String = row.get(2)?;
      let args_json: String = row.get(6)?;
      let options_json: String = row.get(7)?;
      Ok(PendingApprovalRecord {
        session_id: row.get(0)?,
        request_id: decode_json_rpc_id(&req_id_str, &req_id_kind),
        tool_call_id: row.get(3)?,
        tool_name: row.get(4)?,
        title: row.get(5)?,
        args: serde_json::from_str(&args_json).unwrap_or(Value::Object(Default::default())),
        options: serde_json::from_str(&options_json).unwrap_or_default(),
        created_at: row.get(8)?,
      })
    })?;

    let mut items = Vec::new();
    for item in iter {
      items.push(item?);
    }
    Ok(items)
  }

  /// 事务批量写入 `service_logs` 并在超出双阈值时自动淘汰最旧 20% 记录。
  pub fn insert_service_logs_batch(
    &self,
    batch: &[NewServiceLog],
    max_rows: usize,
    max_bytes: u64,
  ) -> Result<()> {
    if batch.is_empty() {
      return Ok(());
    }
    let mut conn = self.lock_conn()?;
    let tx = conn.transaction()?;
    {
      let mut stmt = tx.prepare(
        "INSERT INTO service_logs (level, target, session_id, message, unread, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
      )?;
      for item in batch {
        stmt.execute(params![
          item.level,
          item.target,
          item.session_id,
          item.message,
          i64::from(item.unread),
          item.created_at,
        ])?;
      }
    }
    tx.commit()?;

    // 检查行数与内容字节双阈值，超限时按 id ASC 删除最旧 20% 并执行增量回收。
    let (row_count, total_bytes): (i64, i64) = conn.query_row(
      "SELECT COUNT(*), COALESCE(SUM(LENGTH(message) + LENGTH(target) + 32), 0) FROM service_logs",
      [],
      |row| Ok((row.get(0)?, row.get(1)?)),
    )?;

    if (max_rows > 0 && row_count as usize > max_rows)
      || (max_bytes > 0 && total_bytes as u64 > max_bytes)
    {
      let delete_count = ((row_count as f64) * 0.2).ceil().max(1.0) as i64;
      conn.execute(
        "DELETE FROM service_logs WHERE id IN (
           SELECT id FROM service_logs ORDER BY id ASC LIMIT ?1
         )",
        params![delete_count],
      )?;
      let _ = conn.execute_batch("PRAGMA incremental_vacuum(200);");
    }

    Ok(())
  }

  /// 查询服务日志（支持按级别过滤：`error`/`warn`/`info`）。
  pub fn list_service_logs(
    &self,
    levels: Option<&[&str]>,
    limit: usize,
  ) -> Result<Vec<ServiceLogEntry>> {
    let conn = self.lock_conn()?;
    let limit_i64 = limit.clamp(1, 500) as i64;
    let mut out = Vec::new();

    if let Some(lvls) = levels
      && !lvls.is_empty()
    {
      let placeholders = lvls.iter().map(|_| "?").collect::<Vec<_>>().join(",");
      let sql = format!(
        "SELECT id, level, target, session_id, message, unread, created_at
         FROM service_logs
         WHERE level IN ({placeholders})
         ORDER BY id DESC
         LIMIT ?"
      );
      let mut stmt = conn.prepare(&sql)?;
      let mut params_vec: Vec<rusqlite::types::Value> = lvls
        .iter()
        .map(|s| rusqlite::types::Value::Text((*s).to_string()))
        .collect();
      params_vec.push(rusqlite::types::Value::Integer(limit_i64));
      let iter = stmt.query_map(rusqlite::params_from_iter(params_vec), map_log_row)?;
      for item in iter {
        out.push(item?);
      }
    } else {
      let mut stmt = conn.prepare(
        "SELECT id, level, target, session_id, message, unread, created_at
         FROM service_logs
         ORDER BY id DESC
         LIMIT ?1",
      )?;
      let iter = stmt.query_map(params![limit_i64], map_log_row)?;
      for item in iter {
        out.push(item?);
      }
    }

    Ok(out)
  }

  /// 统计未读 `warn`/`error` 日志数量。
  pub fn unread_error_count(&self) -> Result<i64> {
    let conn = self.lock_conn()?;
    let count: i64 = conn.query_row(
      "SELECT COUNT(*) FROM service_logs WHERE unread = 1 AND level = 'error'",
      [],
      |row| row.get(0),
    )?;
    Ok(count)
  }

  /// 将全部未读 `warn`/`error` 日志标为已读。
  pub fn ack_errors(&self) -> Result<()> {
    let conn = self.lock_conn()?;
    conn.execute("UPDATE service_logs SET unread = 0 WHERE unread = 1", [])?;
    Ok(())
  }

  /// 清空 `warn`/`error` 日志记录。
  pub fn clear_errors(&self) -> Result<()> {
    let conn = self.lock_conn()?;
    conn.execute(
      "DELETE FROM service_logs WHERE level = 'error'",
      [],
    )?;
    Ok(())
  }

  /// 查询当前数据库是否可正常执行只读检查。
  pub fn health_check(&self) -> Result<()> {
    let conn = self.lock_conn()?;
    let _: i64 = conn
      .query_row("SELECT 1", [], |row| row.get(0))
      .context("sqlite health check failed")?;
    Ok(())
  }

  /// 读取当前日志模式。
  pub fn journal_mode(&self) -> Result<String> {
    let conn = self.lock_conn()?;
    let mode: String = conn
      .query_row("PRAGMA journal_mode;", [], |row| row.get(0))
      .context("failed to query journal_mode")?;
    Ok(mode)
  }

  /// 读取外键约束开关状态。
  pub fn foreign_keys_enabled(&self) -> Result<bool> {
    let conn = self.lock_conn()?;
    let enabled: i64 = conn
      .query_row("PRAGMA foreign_keys;", [], |row| row.get(0))
      .context("failed to query foreign_keys")?;
    Ok(enabled == 1)
  }

  fn lock_conn(&self) -> Result<std::sync::MutexGuard<'_, Connection>> {
    self
      .conn
      .lock()
      .map_err(|_| anyhow::anyhow!("sqlite connection mutex poisoned"))
  }
}

fn query_table_columns(conn: &Connection, table: &str) -> Result<HashSet<String>> {
  let sql = format!("PRAGMA table_info({table})");
  let mut stmt = conn.prepare(&sql)?;
  let iter = stmt.query_map([], |row| row.get::<_, String>(1))?;
  let mut cols = HashSet::new();
  for item in iter {
    cols.insert(item?);
  }
  Ok(cols)
}

fn map_session_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<StoredSession> {
  Ok(StoredSession {
    session_id: row.get(0)?,
    cwd: row.get(1)?,
    title: row.get(2)?,
    custom_title: row.get::<_, i64>(3)? != 0,
    pinned: row.get::<_, i64>(4)? != 0,
    sort_order: row.get(5)?,
    auto_play: row.get::<_, i64>(6)? != 0,
    approval_sound: row.get::<_, i64>(7)? != 0,
    mode_id: row.get(8)?,
    model_id: row.get(9)?,
    config_options_json: row.get(10)?,
    available_commands_json: row.get(11)?,
    sandbox: row.get::<_, i64>(12)? != 0,
    skip_permissions: row.get::<_, i64>(13)? != 0,
    usage_used: row.get::<_, i64>(14)?.max(0) as u64,
    usage_size: row.get::<_, i64>(15)?.max(0) as u64,
    run_state: row.get(16)?,
    created_at: row.get(17)?,
    updated_at: row.get(18)?,
  })
}

fn map_turn_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<StoredTurn> {
  let tool_calls_json: String = row.get(7)?;
  let plan_steps_json: String = row.get(8)?;
  let usage_json: Option<String> = row.get(10)?;
  Ok(StoredTurn {
    id: row.get(0)?,
    session_id: row.get(1)?,
    turn_index: row.get(2)?,
    user_text: row.get(3)?,
    user_images_json: row.get(4)?,
    thinking_text: row.get(5)?,
    response_text: row.get(6)?,
    tool_calls: serde_json::from_str(&tool_calls_json).unwrap_or_default(),
    plan_steps: serde_json::from_str(&plan_steps_json).unwrap_or_default(),
    stop_reason: row.get(9)?,
    usage: usage_json.and_then(|s| serde_json::from_str(&s).ok()),
    status: row.get(11)?,
    created_at: row.get(12)?,
    updated_at: row.get(13)?,
  })
}

fn map_log_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ServiceLogEntry> {
  Ok(ServiceLogEntry {
    id: row.get(0)?,
    level: row.get(1)?,
    target: row.get(2)?,
    session_id: row.get(3)?,
    message: row.get(4)?,
    unread: row.get::<_, i64>(5)? != 0,
    created_at: row.get(6)?,
  })
}

fn encode_json_rpc_id(id: &JsonRpcId) -> (String, &'static str) {
  match id {
    // --- 数字类型 ID ---
    JsonRpcId::Number(n) => (n.to_string(), "number"),
    // --- 字符串类型 ID ---
    JsonRpcId::String(s) => (s.clone(), "string"),
  }
}

fn decode_json_rpc_id(raw: &str, kind: &str) -> JsonRpcId {
  if kind == "number"
    && let Ok(n) = raw.parse::<i64>()
  {
    return JsonRpcId::Number(n);
  }
  JsonRpcId::String(raw.to_string())
}
