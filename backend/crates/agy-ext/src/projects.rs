//! 只读项目注册表与历史会话摘要聚合（严格禁写 `~/.gemini/`）。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tracing::{debug, warn};
use uuid::Uuid;

use crate::error::ExtensionError;

/// 单个历史会话摘要引用。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectSessionRef {
  pub conversation_id: String,
  pub title: String,
  pub updated_at: String,
}

/// 按项目分组的历史会话清单项。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectItem {
  pub id: String,
  pub name: String,
  pub cwd: String,
  #[serde(default)]
  pub is_default: bool,
  pub sessions: Vec<ProjectSessionRef>,
}

/// 从 `conversation_summaries.db` 读取的单条摘要记录。
#[derive(Debug, Clone)]
pub struct SummaryRow {
  pub conversation_id: String,
  pub title: String,
  pub project_id: String,
  pub cwd: String,
  pub updated_at: String,
}

/// 严格只读扫描 `<gemini_dir>/config/projects/*.json` 与 `<gemini_dir>/antigravity/conversation_summaries.db`。
pub fn list_projects_readonly(
  gemini_dir: &Path,
  temp_root: &Path,
) -> Result<Vec<ProjectItem>, ExtensionError> {
  let mut projects = read_project_configs(gemini_dir);
  let mut summaries = read_conversation_summaries(gemini_dir, temp_root)?;
  let existing_ids: HashSet<String> = summaries
    .iter()
    .map(|r| r.conversation_id.clone())
    .collect();
  summaries.extend(read_cli_conversation_dbs(gemini_dir, &existing_ids));
  summaries.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));

  let mut by_id: HashMap<String, usize> = HashMap::new();
  let mut by_cwd: HashMap<String, usize> = HashMap::new();
  for (idx, proj) in projects.iter().enumerate() {
    if !proj.id.is_empty() {
      by_id.insert(proj.id.clone(), idx);
    }
    let norm = normalize_path_str(&proj.cwd);
    if !norm.is_empty() {
      by_cwd.insert(norm, idx);
    }
  }

  let entity_ids = list_conversation_entity_ids(gemini_dir);
  let annotation_titles = load_annotation_titles(gemini_dir);
  let summaries_count = summaries.len();
  let mut unmatched: Vec<ProjectSessionRef> = Vec::new();
  for row in summaries {
    if let Some(valid_entities) = &entity_ids
      && !valid_entities.contains(&row.conversation_id)
    {
      continue;
    }
    let norm_cwd = normalize_path_str(&row.cwd);
    let resolved_title = annotation_titles
      .get(&row.conversation_id)
      .cloned()
      .unwrap_or(row.title);
    let item = ProjectSessionRef {
      conversation_id: row.conversation_id,
      title: resolved_title,
      updated_at: row.updated_at,
    };
    if let Some(&idx) = by_id
      .get(&row.project_id)
      .or_else(|| by_cwd.get(&norm_cwd))
    {
      projects[idx].sessions.push(item);
    } else {
      unmatched.push(item);
    }
  }

  // 按最新会话活跃时间降序排列，无会话项目按名称升序，便于优先展示活跃工作区。
  projects.sort_by(|a, b| {
    let a_ts = a.sessions.first().map(|s| s.updated_at.as_str()).unwrap_or("");
    let b_ts = b.sessions.first().map(|s| s.updated_at.as_str()).unwrap_or("");
    b_ts.cmp(a_ts).then_with(|| a.name.cmp(&b.name))
  });

  if !unmatched.is_empty() {
    let fallback_cwd = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
    projects.push(ProjectItem {
      id: "other".to_string(),
      name: "其他会话".to_string(),
      cwd: fallback_cwd,
      is_default: projects.is_empty(),
      sessions: unmatched,
    });
  }

  debug!(
    projects = projects.len(),
    summaries = summaries_count,
    "readonly projects and summaries loaded"
  );
  Ok(projects)
}

/// 返回 `conversation_summaries.db` 中所有非子代理的有效会话 ID 集合（供 30s 清理协程使用）。
/// 只读获取当前有效会话 ID 集合：优先以 `antigravity-cli/conversations/`（及兜底 `antigravity/conversations/`）
/// 中真实存在的 `*.db` / `*.pb` 实体文件为准；仅当实体目录均不存在时（如隔离单测）回退读取 `conversation_summaries.db`。
pub fn list_valid_session_ids(
  gemini_dir: &Path,
  temp_root: &Path,
) -> Result<HashSet<String>, ExtensionError> {
  if let Some(entity_ids) = list_conversation_entity_ids_strict(gemini_dir)? {
    return Ok(entity_ids);
  }
  let rows = read_conversation_summaries(gemini_dir, temp_root)?;
  let ids: HashSet<String> = rows
    .into_iter()
    .map(|row| row.conversation_id)
    .collect();
  Ok(ids)
}

/// 严格扫描实体目录：存在但读取失败时返回 `Err`，防止清理协程基于残缺集合误删本地会话。
fn list_conversation_entity_ids_strict(
  gemini_dir: &Path,
) -> Result<Option<HashSet<String>>, ExtensionError> {
  let mut ids = HashSet::new();
  let mut any_dir = false;
  for sub in ["antigravity-cli/conversations", "antigravity/conversations"] {
    let dir = gemini_dir.join(sub);
    if !dir.exists() {
      continue;
    }
    let entries = fs::read_dir(&dir).map_err(ExtensionError::Io)?;
    any_dir = true;
    for entry in entries {
      let entry = entry.map_err(ExtensionError::Io)?;
      let path = entry.path();
      let ext = path.extension().and_then(|e| e.to_str());
      if !matches!(ext, Some("db") | Some("pb")) {
        continue;
      }
      if let Some(stem) = path.file_stem().and_then(|s| s.to_str())
        && !stem.trim().is_empty()
      {
        ids.insert(stem.to_string());
      }
    }
  }
  Ok(if any_dir { Some(ids) } else { None })
}

/// 扫描 `antigravity-cli/conversations` 与 `antigravity/conversations` 中真实存在的 `.db` / `.pb` 会话实体 ID。
/// 两个目录均不存在时返回 `None`。
pub fn list_conversation_entity_ids(gemini_dir: &Path) -> Option<HashSet<String>> {
  let mut ids = HashSet::new();
  let mut any_dir = false;
  for sub in ["antigravity-cli/conversations", "antigravity/conversations"] {
    let dir = gemini_dir.join(sub);
    let Ok(entries) = fs::read_dir(&dir) else {
      continue;
    };
    any_dir = true;
    for entry in entries.flatten() {
      let path = entry.path();
      let ext = path.extension().and_then(|e| e.to_str());
      if !matches!(ext, Some("db") | Some("pb")) {
        continue;
      }
      if let Some(stem) = path.file_stem().and_then(|s| s.to_str())
        && !stem.trim().is_empty()
      {
        ids.insert(stem.to_string());
      }
    }
  }
  any_dir.then_some(ids)
}

/// 计算 `conversation_summaries.db`、`-wal` 及 `antigravity-cli/conversations/` 目录的联合签名。
pub fn summaries_db_signature(gemini_dir: &Path) -> Option<(u128, u64, u128, u64)> {
  let db_path = gemini_dir.join("antigravity/conversation_summaries.db");
  let db_meta = fs::metadata(&db_path).ok()?;
  let db_mtime = db_meta
    .modified()
    .ok()
    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
    .map_or(0, |d| d.as_nanos());

  let wal_path = PathBuf::from(format!("{}-wal", db_path.display()));
  let (wal_mtime, wal_size) = fs::metadata(&wal_path)
    .ok()
    .map(|m| {
      let mt = m
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
      (mt, m.len())
    })
    .unwrap_or((0, 0));

  let mut conv_dir_mtime = 0u128;
  for sub in ["antigravity-cli/conversations", "antigravity/conversations"] {
    if let Ok(meta) = fs::metadata(gemini_dir.join(sub))
      && let Ok(modified) = meta.modified()
      && let Ok(dur) = modified.duration_since(std::time::UNIX_EPOCH)
    {
      conv_dir_mtime ^= dur.as_nanos();
    }
  }

  Some((db_mtime ^ conv_dir_mtime, db_meta.len(), wal_mtime, wal_size))
}

fn read_project_configs(gemini_dir: &Path) -> Vec<ProjectItem> {
  let dir = gemini_dir.join("config/projects");
  let Ok(entries) = fs::read_dir(&dir) else {
    return Vec::new();
  };

  let mut out = Vec::new();
  for entry in entries.flatten() {
    let path = entry.path();
    if path.extension().and_then(|e| e.to_str()) != Some("json") {
      continue;
    }
    let Ok(raw) = fs::read_to_string(&path) else {
      continue;
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
      continue;
    };

    let id = val
      .get("id")
      .and_then(Value::as_str)
      .or_else(|| path.file_stem().and_then(|s| s.to_str()))
      .unwrap_or_default()
      .to_string();
    let mut cwd = val
      .get("projectResources")
      .and_then(|pr| pr.get("resources"))
      .and_then(Value::as_array)
      .and_then(|arr| arr.first())
      .and_then(|res| res.get("folderUri").or_else(|| res.get("folderPath")))
      .or_else(|| val.get("cwd"))
      .or_else(|| val.get("folderPath"))
      .or_else(|| val.get("folderUri"))
      .and_then(Value::as_str)
      .map(decode_folder_uri)
      .unwrap_or_default();
    let is_default = id == "default-cli-project" || id == "~";
    if is_default && cwd.is_empty() {
      cwd = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
    }
    let name = val
      .get("name")
      .and_then(Value::as_str)
      .filter(|s| !s.trim().is_empty())
      .map(ToOwned::to_owned)
      .unwrap_or_else(|| {
        Path::new(&cwd)
          .file_name()
          .and_then(|n| n.to_str())
          .unwrap_or(&id)
          .to_string()
      });

    // 仅保留本地目录真实存在的有效项目。
    if !id.is_empty() && !cwd.is_empty() && Path::new(&cwd).is_dir() {
      out.push(ProjectItem {
        id,
        name,
        cwd,
        is_default,
        sessions: Vec::new(),
      });
    }
  }
  out.sort_by(|a, b| a.name.cmp(&b.name));
  out
}

/// 严格只读打开 `conversation_summaries.db`：
/// 若存在 `-wal` 文件，先拷贝快照到 `<temp_root>/summaries-<uuid>/` 再读并在读完清理；
/// 否则直接通过 `file:<path>?immutable=1` 打开，确保 `~/.gemini/` 零写入。
fn read_conversation_summaries(
  gemini_dir: &Path,
  temp_root: &Path,
) -> Result<Vec<SummaryRow>, ExtensionError> {
  let db_path = gemini_dir.join("antigravity/conversation_summaries.db");
  if !db_path.is_file() {
    return Ok(Vec::new());
  }

  let wal_path = PathBuf::from(format!("{}-wal", db_path.display()));
  let shm_path = PathBuf::from(format!("{}-shm", db_path.display()));

  let mut snapshot_dir: Option<PathBuf> = None;
  let conn = if wal_path.exists() {
    let snap_dir = temp_root.join(format!("summaries-{}", Uuid::new_v4()));
    fs::create_dir_all(&snap_dir)?;
    let dst_db = snap_dir.join("conversation_summaries.db");
    fs::copy(&db_path, &dst_db)?;
    let _ = fs::copy(&wal_path, snap_dir.join("conversation_summaries.db-wal"));
    if shm_path.exists() {
      let _ = fs::copy(&shm_path, snap_dir.join("conversation_summaries.db-shm"));
    }
    snapshot_dir = Some(snap_dir);
    Connection::open_with_flags(&dst_db, OpenFlags::SQLITE_OPEN_READ_ONLY)
      .map_err(|e| ExtensionError::Database(e.to_string()))?
  } else {
    let uri = format!("file:{}?immutable=1", db_path.display());
    Connection::open_with_flags(
      uri,
      OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
    )
    .map_err(|e| ExtensionError::Database(e.to_string()))?
  };

  let result = query_summaries_table(&conn);
  drop(conn);
  if let Some(dir) = snapshot_dir {
    let _ = fs::remove_dir_all(dir);
  }
  result
}

fn query_summaries_table(conn: &Connection) -> Result<Vec<SummaryRow>, ExtensionError> {
  // 兼容不同版本 `conversation_summaries.db` 的表名与列名。
  let table_exists: bool = conn
    .query_row(
      "SELECT COUNT(*) > 0 FROM sqlite_master WHERE type='table' AND name='conversation_summaries'",
      [],
      |row| row.get(0),
    )
    .unwrap_or(false);

  if !table_exists {
    return Ok(Vec::new());
  }

  let mut stmt = conn
    .prepare(
      "SELECT conversation_id,
              CASE
                WHEN TRIM(COALESCE(title, '')) != '' THEN TRIM(title)
                ELSE TRIM(substr(COALESCE(preview, ''), 1, 60))
              END,
              COALESCE(project_id, ''),
              COALESCE(workspace_uris, ''),
              COALESCE(last_modified_time, ''),
              COALESCE(parent_conversation_id, '')
       FROM conversation_summaries
       ORDER BY last_modified_time DESC",
    )
    .map_err(|e| {
      warn!(error = %e, "failed to prepare conversation_summaries query");
      ExtensionError::Database(e.to_string())
    })?;

  let iter = stmt
    .query_map([], |row| {
      let workspace_uris_raw: String = row.get(3)?;
      let parent: String = row.get(5)?;
      Ok((
        parent,
        SummaryRow {
          conversation_id: row.get(0)?,
          title: row.get(1)?,
          project_id: row.get(2)?,
          cwd: extract_first_workspace_uri(&workspace_uris_raw),
          updated_at: row.get(4)?,
        },
      ))
    })
    .map_err(|e| ExtensionError::Database(e.to_string()))?;

  let mut rows = Vec::new();
  for item in iter.flatten() {
    // 过滤子代理会话（parent_conversation_id 非空）。
    if item.0.trim().is_empty() {
      rows.push(item.1);
    }
  }
  Ok(rows)
}

fn extract_first_workspace_uri(raw: &str) -> String {
  let trimmed = raw.trim();
  if trimmed.is_empty() {
    return String::new();
  }
  if let Ok(arr) = serde_json::from_str::<Vec<String>>(trimmed)
    && let Some(first) = arr.first()
  {
    return decode_folder_uri(first);
  }
  decode_folder_uri(trimmed)
}

fn decode_folder_uri(raw: &str) -> String {
  raw
    .strip_prefix("file://")
    .unwrap_or(raw)
    .replace("%20", " ")
}

fn normalize_path_str(raw: &str) -> String {
  raw.trim_end_matches('/').to_string()
}

/// 严格只读扫描 `<gemini_dir>/antigravity-cli/conversations/*.db`，补齐未出现在旧摘要库中的新会话。
fn read_cli_conversation_dbs(
  gemini_dir: &Path,
  existing_ids: &HashSet<String>,
) -> Vec<SummaryRow> {
  let dir = gemini_dir.join("antigravity-cli/conversations");
  let Ok(entries) = fs::read_dir(&dir) else {
    return Vec::new();
  };
  let mut out = Vec::new();
  for entry in entries.flatten() {
    let path = entry.path();
    if path.extension().and_then(|e| e.to_str()) != Some("db") {
      continue;
    }
    let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
      continue;
    };
    let cid = stem.trim().to_string();
    if cid.is_empty() || existing_ids.contains(&cid) {
      continue;
    }
    let updated_at = fs::metadata(&path)
      .ok()
      .and_then(|m| m.modified().ok())
      .map(|t| {
        let dt: chrono::DateTime<chrono::Utc> = t.into();
        dt.to_rfc3339()
      })
      .unwrap_or_default();

    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let Ok(conn) = Connection::open_with_flags(&path, flags) else {
      continue;
    };
    let _ = conn.busy_timeout(std::time::Duration::from_millis(200));

    // 若存在 parent_references 记录，说明是子代理会话，跳过不展示。
    let is_subagent: bool = conn
      .query_row("SELECT COUNT(*) > 0 FROM parent_references", [], |r| r.get(0))
      .unwrap_or(false);
    if is_subagent {
      continue;
    }

    let cwd = conn
      .query_row(
        "SELECT data FROM trajectory_metadata_blob WHERE id = 'main' LIMIT 1",
        [],
        |r| r.get::<_, Vec<u8>>(0),
      )
      .ok()
      .map(|blob| extract_file_uri_from_blob(&blob))
      .unwrap_or_default();

    out.push(SummaryRow {
      conversation_id: cid,
      title: String::new(),
      project_id: String::new(),
      cwd,
      updated_at,
    });
  }
  out
}

/// 从 `trajectory_metadata_blob` 二进制载荷中提取首个 `file:///` 工作区路径。
fn extract_file_uri_from_blob(blob: &[u8]) -> String {
  const PREFIX: &[u8] = b"file:///";
  let Some(pos) = blob.windows(PREFIX.len()).position(|w| w == PREFIX) else {
    return String::new();
  };
  let start = pos;
  let mut end = start + PREFIX.len();
  while end < blob.len() {
    let b = blob[end];
    if b < 0x20 || b == 0x7f {
      break;
    }
    end += 1;
  }
  let raw = String::from_utf8_lossy(&blob[start..end]);
  decode_folder_uri(&raw)
}

/// 计算 `annotations/` 目录中 `.pbtxt` 文件数量与最新修改时间签名（未变更时零开销跳过）。
pub fn annotations_dir_signature(gemini_dir: &Path) -> Option<(usize, u128)> {
  let mut count = 0usize;
  let mut max_mtime = 0u128;
  let mut any_dir = false;
  for sub in ["antigravity/annotations", "antigravity-cli/annotations"] {
    let dir = gemini_dir.join(sub);
    let Ok(entries) = fs::read_dir(&dir) else {
      continue;
    };
    any_dir = true;
    for entry in entries.flatten() {
      let path = entry.path();
      if path.extension().and_then(|e| e.to_str()) != Some("pbtxt") {
        continue;
      }
      count += 1;
      if let Ok(meta) = fs::metadata(&path)
        && let Ok(modified) = meta.modified()
        && let Ok(dur) = modified.duration_since(std::time::UNIX_EPOCH)
      {
        max_mtime = max_mtime.max(dur.as_nanos());
      }
    }
  }
  any_dir.then_some((count, max_mtime))
}

/// 全量只读加载 `annotations/*.pbtxt` 中的会话自定义标题映射（`conversation_id -> title`）。
pub fn load_annotation_titles(gemini_dir: &Path) -> HashMap<String, String> {
  let mut titles = HashMap::new();
  // 先读兜底目录，再读主目录 `antigravity-cli/annotations`（主目录优先覆盖）。
  for sub in ["antigravity/annotations", "antigravity-cli/annotations"] {
    let dir = gemini_dir.join(sub);
    let Ok(entries) = fs::read_dir(&dir) else {
      continue;
    };
    for entry in entries.flatten() {
      let path = entry.path();
      if path.extension().and_then(|e| e.to_str()) != Some("pbtxt") {
        continue;
      }
      let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
        continue;
      };
      let Ok(content) = fs::read_to_string(&path) else {
        continue;
      };
      if let Some(title) = parse_pbtxt_title(&content) {
        titles.insert(stem.to_string(), title);
      }
    }
  }
  titles
}

/// 解析 protobuf text 格式中的 `title:"..."` 字段，支持 `\"` / `\\` 转义与同行多字段。
pub fn parse_pbtxt_title(content: &str) -> Option<String> {
  let bytes = content.as_bytes();
  let mut idx = 0usize;
  while idx < bytes.len() {
    if content[idx..].starts_with("title") {
      let prev_ok = idx == 0
        || !(bytes[idx - 1].is_ascii_alphanumeric() || bytes[idx - 1] == b'_');
      if prev_ok {
        let mut cur = idx + "title".len();
        while cur < bytes.len() && bytes[cur].is_ascii_whitespace() {
          cur += 1;
        }
        if cur < bytes.len() && bytes[cur] == b':' {
          cur += 1;
          while cur < bytes.len() && bytes[cur].is_ascii_whitespace() {
            cur += 1;
          }
          if cur < bytes.len() && bytes[cur] == b'"' {
            cur += 1;
            let mut out = String::new();
            let rest = &content[cur..];
            let mut chars = rest.chars();
            while let Some(ch) = chars.next() {
              if ch == '"' {
                let trimmed = out.trim().to_string();
                return (!trimmed.is_empty()).then_some(trimmed);
              }
              if ch == '\\' {
                match chars.next() {
                  // --- 常见转义字符 ---
                  Some('"') => out.push('"'),
                  Some('\\') => out.push('\\'),
                  Some('n') => out.push(' '),
                  Some('t') => out.push(' '),
                  Some(other) => out.push(other),
                  // --- 截断转义直接结束 ---
                  None => break,
                }
              } else {
                out.push(ch);
              }
            }
          }
        }
      }
    }
    if let Some(ch) = content[idx..].chars().next() {
      idx += ch.len_utf8();
    } else {
      break;
    }
  }
  None
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn parse_pbtxt_title_handles_single_multi_and_escaped() {
    assert_eq!(parse_pbtxt_title(r#"title:"设计""#).as_deref(), Some("设计"));
    assert_eq!(
      parse_pbtxt_title(
        r#"title:"Single Digit Test Input" last_user_view_time:{seconds:1796294784}"#
      )
      .as_deref(),
      Some("Single Digit Test Input")
    );
    assert_eq!(
      parse_pbtxt_title(r#"other_title:"ignore" title: "测试 \"引号\" 标题""#).as_deref(),
      Some("测试 \"引号\" 标题")
    );
    assert_eq!(parse_pbtxt_title(r#"title:"""#), None);
  }
}
