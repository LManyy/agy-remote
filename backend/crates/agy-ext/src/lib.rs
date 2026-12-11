//! agy 专属只读扩展层（严格禁写 `~/.gemini/`）。

pub mod artifacts;
pub mod error;
pub mod projects;
pub mod swarm;
pub mod tui;

use std::collections::{HashMap, HashSet};
use std::env;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::mpsc;

pub use error::ExtensionError;
pub use projects::{ProjectItem, ProjectSessionRef};

/// 扩展层向会话主循环推送的只读元数据事件。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ExtensionEvent {
  /// 扩展层只读元数据更新通知（如 Swarm、配额、产物）。
  MetadataUpdated {
    /// 目标会话 ID。
    session_id: String,
    /// 元数据类别标识。
    kind: String,
    /// 结构化元数据载荷。
    payload: Value,
  },
}

/// Agent 专属扩展接口；接入非 agy 的标准 ACP Agent 时可使用 `NoopExtension` 降级。
pub trait AgentExtension: Send + Sync {
  /// 返回扩展实现名称。
  fn name(&self) -> &str;

  /// 读取指定会话的当前 Swarm 状态快照（无 Swarm 目录时返回 `None`）。
  fn read_swarm_status(&self, _session_id: &str) -> Option<serde_json::Value> {
    None
  }

  /// 订阅指定会话的扩展元数据事件流（如 Swarm 状态）。
  fn subscribe_session(&self, session_id: &str) -> mpsc::Receiver<ExtensionEvent>;

  /// 只读获取按项目分组的历史会话清单。
  fn list_projects(&self) -> Result<Vec<ProjectItem>, ExtensionError> {
    Ok(Vec::new())
  }

  /// 只读读取产物 Markdown 文档（执行严格目录白名单校验）。
  fn read_artifact(&self, path: &Path, session_cwd: Option<&Path>) -> Result<String, ExtensionError> {
    let _ = (path, session_cwd);
    Err(ExtensionError::Unavailable("artifact reader not enabled".to_string()))
  }

  /// 校验只读媒体路径是否位于白名单目录内。
  fn validate_media_path(
    &self,
    path: &Path,
    session_cwd: Option<&Path>,
    uploads_dir: Option<&Path>,
  ) -> Result<PathBuf, ExtensionError> {
    let _ = (path, session_cwd, uploads_dir);
    Err(ExtensionError::Unavailable("media reader not enabled".to_string()))
  }

  /// 获取 `conversation_summaries.db` 文件签名（供 30s 清理协程零成本跳过未变更轮次）。
  fn summaries_signature(&self) -> Option<(u128, u64, u128, u64)> {
    None
  }

  /// 获取 `conversation_summaries.db` 中所有有效会话 ID 集合。
  fn list_valid_session_ids(&self) -> Result<Option<HashSet<String>>, ExtensionError> {
    Ok(None)
  }

  /// 获取 `annotations/*.pbtxt` 目录签名（文件数 + 最大 `mtime_ns`），供巡检协程零开销跳过未变更轮次。
  fn annotations_signature(&self) -> Option<(usize, u128)> {
    None
  }

  /// 全量只读加载 `annotations/*.pbtxt` 中的会话标题映射。
  fn load_annotation_titles(&self) -> HashMap<String, String> {
    HashMap::new()
  }

  /// 是否启用 TUI `/rename` 同步回写（真实 `AgyExtension` 为 `true`，测试 `NoopExtension` 为 `false`）。
  fn supports_tui_rename(&self) -> bool {
    false
  }

  /// 获取 TUI 诊断快照输出目录。
  fn tui_diag_dir(&self) -> PathBuf {
    PathBuf::from(".tmp/tui_diag")
  }
}

/// `agy` 纯文件只读扩展实现（严格禁写 `~/.gemini/`）。
#[derive(Debug, Clone)]
pub struct AgyExtension {
  gemini_dir: PathBuf,
  temp_root: PathBuf,
  swarm_poll_interval: Duration,
  enable_tui: bool,
}

impl AgyExtension {
  /// 使用默认 `~/.gemini` 与指定 `<data_dir>/tmp` 创建扩展实例。
  pub fn new(temp_root: PathBuf) -> Self {
    let gemini_dir = env::var("HOME")
      .map(|h| PathBuf::from(h).join(".gemini"))
      .unwrap_or_else(|_| PathBuf::from(".gemini"));
    let disable_tui = env::var("AGY_REMOTE_DISABLE_TUI")
      .ok()
      .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    Self {
      gemini_dir,
      temp_root,
      swarm_poll_interval: Duration::from_secs(2),
      enable_tui: !disable_tui,
    }
  }

  /// 使用自定义路径与轮询间隔创建扩展实例（供单元测试隔离使用，禁用真实 TUI 调用）。
  pub fn with_paths(
    gemini_dir: PathBuf,
    temp_root: PathBuf,
    swarm_poll_interval: Duration,
  ) -> Self {
    Self {
      gemini_dir,
      temp_root,
      swarm_poll_interval,
      enable_tui: false,
    }
  }
}

impl AgentExtension for AgyExtension {
  fn name(&self) -> &str {
    "agy"
  }

  fn read_swarm_status(&self, session_id: &str) -> Option<serde_json::Value> {
    swarm::read_swarm_status(&self.gemini_dir, session_id)
  }

  fn subscribe_session(&self, session_id: &str) -> mpsc::Receiver<ExtensionEvent> {
    swarm::spawn_swarm_watcher(
      self.gemini_dir.clone(),
      session_id.to_string(),
      self.swarm_poll_interval,
    )
  }

  fn list_projects(&self) -> Result<Vec<ProjectItem>, ExtensionError> {
    projects::list_projects_readonly(&self.gemini_dir, &self.temp_root)
  }

  fn read_artifact(&self, path: &Path, session_cwd: Option<&Path>) -> Result<String, ExtensionError> {
    artifacts::read_artifact_markdown(path, &self.gemini_dir, session_cwd)
  }

  fn validate_media_path(
    &self,
    path: &Path,
    session_cwd: Option<&Path>,
    uploads_dir: Option<&Path>,
  ) -> Result<PathBuf, ExtensionError> {
    artifacts::validate_readonly_path(path, &self.gemini_dir, session_cwd, uploads_dir)
  }

  fn summaries_signature(&self) -> Option<(u128, u64, u128, u64)> {
    projects::summaries_db_signature(&self.gemini_dir)
  }

  fn list_valid_session_ids(&self) -> Result<Option<HashSet<String>>, ExtensionError> {
    projects::list_valid_session_ids(&self.gemini_dir, &self.temp_root).map(Some)
  }

  fn annotations_signature(&self) -> Option<(usize, u128)> {
    projects::annotations_dir_signature(&self.gemini_dir)
  }

  fn load_annotation_titles(&self) -> HashMap<String, String> {
    projects::load_annotation_titles(&self.gemini_dir)
  }

  fn supports_tui_rename(&self) -> bool {
    self.enable_tui
  }

  fn tui_diag_dir(&self) -> PathBuf {
    self.temp_root.join("tui_diag")
  }
}

/// 空操作扩展占位实现，用于非 `agy` 标准 ACP Agent 与基础单元测试。
#[derive(Debug, Default, Clone)]
pub struct NoopExtension;

impl AgentExtension for NoopExtension {
  fn name(&self) -> &str {
    "noop"
  }

  fn subscribe_session(&self, _session_id: &str) -> mpsc::Receiver<ExtensionEvent> {
    let (_tx, rx) = mpsc::channel(1);
    rx
  }
}
