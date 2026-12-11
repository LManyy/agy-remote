//! QA 链式问答文档存储、文件锁并发控制、3 轮备份与 15 天延迟清理。

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::io::AsRawFd;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::Local;
use serde::{Deserialize, Serialize};
use tracing::warn;

const MAX_BACKUPS: usize = 3;
const RETENTION_SECS: u64 = 15 * 24 * 60 * 60;

const LOCK_SH: i32 = 1;
const LOCK_EX: i32 = 2;
const LOCK_UN: i32 = 8;

unsafe extern "C" {
  fn flock(fd: i32, operation: i32) -> i32;
}

/// 文件锁守卫，离开作用域自动释放。
struct FlockGuard {
  file: File,
}

impl FlockGuard {
  fn lock(path: &Path, exclusive: bool) -> std::io::Result<Self> {
    if let Some(parent) = path.parent() {
      fs::create_dir_all(parent)?;
    }
    let file = OpenOptions::new()
      .create(true)
      .read(true)
      .write(true)
      .truncate(false)
      .open(path)?;
    let op = if exclusive { LOCK_EX } else { LOCK_SH };
    let rc = unsafe { flock(file.as_raw_fd(), op) };
    if rc != 0 {
      return Err(std::io::Error::last_os_error());
    }
    Ok(Self { file })
  }
}

impl Drop for FlockGuard {
  fn drop(&mut self) {
    let _ = unsafe { flock(self.file.as_raw_fd(), LOCK_UN) };
  }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QaNode {
  pub id: String,
  pub role: String,
  pub content: String,
  #[serde(default = "default_true")]
  pub submitted: bool,
  #[serde(default)]
  pub done: bool,
  #[serde(default)]
  pub created_at: String,
}

fn default_true() -> bool {
  true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QaChain {
  pub id: String,
  #[serde(default)]
  pub title: String,
  #[serde(default)]
  pub rev: u64,
  #[serde(default)]
  pub nodes: Vec<QaNode>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QaDocument {
  #[serde(default = "default_version")]
  pub version: u32,
  pub session_id: String,
  #[serde(default)]
  pub rev: u64,
  #[serde(default)]
  pub chains: Vec<QaChain>,
}

fn default_version() -> u32 {
  1
}

impl QaDocument {
  pub fn empty(session_id: &str) -> Self {
    Self {
      version: 1,
      session_id: session_id.to_string(),
      rev: 0,
      chains: Vec::new(),
    }
  }
}

#[derive(Debug)]
pub enum QaError {
  BadRequest(String),
  Conflict { message: String, latest: QaDocument },
  Internal(String),
}

/// 校验 session_id 必须为单一安全路径组件。
pub fn validate_session_id(session_id: &str) -> Result<(), QaError> {
  if session_id.is_empty() || session_id.ends_with(".bak") {
    return Err(QaError::BadRequest("invalid session_id".to_string()));
  }
  let mut comps = Path::new(session_id).components();
  match (comps.next(), comps.next()) {
    (Some(Component::Normal(_)), None) => Ok(()),
    _ => Err(QaError::BadRequest("invalid session_id".to_string())),
  }
}

pub fn qa_root_dir(data_dir: &Path) -> PathBuf {
  data_dir.join("qa")
}

pub fn qa_session_dir(data_dir: &Path, session_id: &str) -> Result<PathBuf, QaError> {
  validate_session_id(session_id)?;
  Ok(qa_root_dir(data_dir).join(session_id))
}

pub fn qa_file_path(data_dir: &Path, session_id: &str) -> Result<PathBuf, QaError> {
  Ok(qa_session_dir(data_dir, session_id)?.join("qa.json"))
}

fn qa_lock_path(qa_file: &Path) -> PathBuf {
  qa_file
    .parent()
    .unwrap_or_else(|| Path::new("."))
    .join("qa.json.lock")
}

fn qa_backup_dir(qa_file: &Path) -> PathBuf {
  qa_file
    .parent()
    .unwrap_or_else(|| Path::new("."))
    .join("backups")
}

fn load_doc_unlocked(qa_file: &Path, session_id: &str) -> Result<QaDocument, QaError> {
  if !qa_file.exists() {
    return Ok(QaDocument::empty(session_id));
  }
  let raw = fs::read_to_string(qa_file)
    .map_err(|e| QaError::Internal(format!("读取 QA 文件失败：{e}")))?;
  serde_json::from_str::<QaDocument>(&raw)
    .map_err(|e| QaError::Internal(format!("解析 QA 文件失败：{e}")))
}

fn backup_file_unlocked(qa_file: &Path, rev: u64) -> Result<(), QaError> {
  if !qa_file.exists() {
    return Ok(());
  }
  let backup_dir = qa_backup_dir(qa_file);
  fs::create_dir_all(&backup_dir)
    .map_err(|e| QaError::Internal(format!("创建 QA 备份目录失败：{e}")))?;
  let stamp = Local::now().format("%Y%m%dT%H%M%S");
  let target = backup_dir.join(format!("qa.r{rev:06}.{stamp}.json"));
  fs::copy(qa_file, &target)
    .map_err(|e| QaError::Internal(format!("写入 QA 备份失败：{e}")))?;

  let mut backups: Vec<(SystemTime, PathBuf)> = fs::read_dir(&backup_dir)
    .map_err(|e| QaError::Internal(format!("读取 QA 备份目录失败：{e}")))?
    .filter_map(|entry| entry.ok())
    .map(|entry| entry.path())
    .filter(|p| p.is_file() && p.extension().and_then(|s| s.to_str()) == Some("json"))
    .map(|p| {
      let mtime = p
        .metadata()
        .and_then(|m| m.modified())
        .unwrap_or(UNIX_EPOCH);
      (mtime, p)
    })
    .collect();

  backups.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
  while backups.len() > MAX_BACKUPS {
    let (_, oldest) = backups.remove(0);
    let _ = fs::remove_file(oldest);
  }
  Ok(())
}

fn atomic_write_json_unlocked(qa_file: &Path, doc: &QaDocument) -> Result<(), QaError> {
  let parent = qa_file
    .parent()
    .ok_or_else(|| QaError::Internal("无效的 QA 文件路径".to_string()))?;
  fs::create_dir_all(parent)
    .map_err(|e| QaError::Internal(format!("创建 QA 目录失败：{e}")))?;

  let tmp_name = format!(".qa_tmp_{}.json", uuid::Uuid::new_v4());
  let tmp_path = parent.join(tmp_name);
  let mut bytes = serde_json::to_vec_pretty(doc)
    .map_err(|e| QaError::Internal(format!("序列化 QA 文档失败：{e}")))?;
  bytes.push(b'\n');

  let write_res = (|| -> std::io::Result<()> {
    let mut f = File::create(&tmp_path)?;
    f.write_all(&bytes)?;
    f.sync_all()?;
    fs::rename(&tmp_path, qa_file)?;
    Ok(())
  })();

  if let Err(err) = write_res {
    let _ = fs::remove_file(&tmp_path);
    return Err(QaError::Internal(format!("写入 QA 文件失败：{err}")));
  }
  Ok(())
}

/// 读取会话 QA 文档。
pub fn read_qa_doc(data_dir: &Path, session_id: &str) -> Result<(QaDocument, PathBuf), QaError> {
  let qa_file = qa_file_path(data_dir, session_id)?;
  if !qa_file.exists() {
    return Ok((QaDocument::empty(session_id), qa_file));
  }
  let lock_path = qa_lock_path(&qa_file);
  let _guard = FlockGuard::lock(&lock_path, false)
    .map_err(|e| QaError::Internal(format!("获取 QA 共享锁失败：{e}")))?;
  let doc = load_doc_unlocked(&qa_file, session_id)?;
  Ok((doc, qa_file))
}

/// 保存（或提交）会话 QA 文档，校验乐观锁版本号并保留最近 3 轮备份。
pub fn save_qa_doc(
  data_dir: &Path,
  session_id: &str,
  base_rev: u64,
  mut chains: Vec<QaChain>,
  mark_submitted: bool,
) -> Result<(QaDocument, PathBuf), QaError> {
  let qa_file = qa_file_path(data_dir, session_id)?;
  let lock_path = qa_lock_path(&qa_file);
  let _guard = FlockGuard::lock(&lock_path, true)
    .map_err(|e| QaError::Internal(format!("获取 QA 排他锁失败：{e}")))?;

  let current = load_doc_unlocked(&qa_file, session_id)?;
  if current.rev != base_rev {
    return Err(QaError::Conflict {
      message: format!("QA 文档已更新（当前版本 {}，请求基准版本 {}），请先同步最新内容", current.rev, base_rev),
      latest: current,
    });
  }

  if mark_submitted {
    let now_str = Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false);
    for chain in &mut chains {
      for node in &mut chain.nodes {
        if node.role == "U" && !node.done && !node.submitted {
          node.submitted = true;
          if node.created_at.is_empty() {
            node.created_at = now_str.clone();
          }
        }
      }
      // 校验同一条链中不允许出现连续未完结的已提交 U 节点
      let mut prev_active_u = false;
      for node in &chain.nodes {
        if node.done {
          continue;
        }
        if node.role == "U" && node.submitted {
          if prev_active_u {
            return Err(QaError::BadRequest(format!(
              "QA 链 {} 存在未回复的用户提问，禁止在同一轮连续追加多条问题",
              chain.id
            )));
          }
          prev_active_u = true;
        } else if node.role == "A" {
          prev_active_u = false;
        }
      }
    }
  }

  backup_file_unlocked(&qa_file, current.rev)?;
  let next_doc = QaDocument {
    version: 1,
    session_id: session_id.to_string(),
    rev: current.rev + 1,
    chains,
  };
  atomic_write_json_unlocked(&qa_file, &next_doc)?;
  Ok((next_doc, qa_file))
}

/// 会话删除时将 `qa/<session_id>` 归档为 `qa/<session_id>.bak`，保留 15 天后再清理。
pub fn archive_session_qa(data_dir: &Path, session_id: &str) {
  let Ok(src) = qa_session_dir(data_dir, session_id) else {
    return;
  };
  if !src.exists() {
    return;
  }
  let dst = qa_root_dir(data_dir).join(format!("{session_id}.bak"));
  if dst.exists() {
    let _ = fs::remove_dir_all(&dst);
  }
  if let Err(err) = fs::rename(&src, &dst) {
    warn!(session_id = %session_id, error = %err, "failed to archive qa directory");
    return;
  }
  let now_secs = SystemTime::now()
    .duration_since(UNIX_EPOCH)
    .unwrap_or_default()
    .as_secs();
  let _ = fs::write(dst.join(".deleted_at"), now_secs.to_string());
}

/// 清理超过 15 天的 `qa/*.bak` 归档目录。
pub fn purge_expired_qa_backups(data_dir: &Path) -> usize {
  let root = qa_root_dir(data_dir);
  let Ok(entries) = fs::read_dir(&root) else {
    return 0;
  };
  let now = SystemTime::now();
  let mut removed = 0usize;

  for entry in entries.flatten() {
    let path = entry.path();
    if !path.is_dir() {
      continue;
    }
    let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
      continue;
    };
    if !name.ends_with(".bak") {
      continue;
    }

    let deleted_at = fs::read_to_string(path.join(".deleted_at"))
      .ok()
      .and_then(|s| s.trim().parse::<u64>().ok())
      .map(|secs| UNIX_EPOCH + Duration::from_secs(secs))
      .or_else(|| path.metadata().and_then(|m| m.modified()).ok());

    let Some(ts) = deleted_at else {
      continue;
    };
    if now.duration_since(ts).unwrap_or_default().as_secs() >= RETENTION_SECS {
      if fs::remove_dir_all(&path).is_ok() {
        removed += 1;
      }
    }
  }
  removed
}

/// 生成发送给 Agent 的标准 QA 短指令（若有图片路径则在 `[QA]` 前添加 `图片N: 路径`）。
pub fn build_qa_prompt(qa_file: &Path, image_paths: &[String]) -> String {
  let p = qa_file.display();
  let mut prefix = String::new();
  for (idx, img_path) in image_paths.iter().enumerate() {
    let trimmed = img_path.trim();
    if !trimmed.is_empty() {
      prefix.push_str(&format!("图片{}: {}\n", idx + 1, trimmed));
    }
  }
  format!("{prefix}[QA] 使用QA指令，文件：{p}")
}
