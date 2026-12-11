//! 只读 Swarm 多代理状态解析与签名防抖监听（严格禁写 `~/.gemini/`）。

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use serde_json::{Value, json};
use tokio::sync::mpsc;
use tracing::{debug, info};

use crate::ExtensionEvent;

/// Swarm 状态监听的 4 个核心只读文件。
const SWARM_FILES: [&str; 4] = ["members.json", "plan.json", "board.jsonl", "swarm.json"];

/// 定位指定会话的 `.system_generated/swarm/` 目录（兼容 `antigravity-cli` 与 `antigravity`）。
pub fn resolve_swarm_dir(gemini_dir: &Path, session_id: &str) -> Option<PathBuf> {
  let cli_path = gemini_dir
    .join("antigravity-cli/brain")
    .join(session_id)
    .join(".system_generated/swarm");
  if cli_path.is_dir() {
    return Some(cli_path);
  }
  let legacy_path = gemini_dir
    .join("antigravity/brain")
    .join(session_id)
    .join(".system_generated/swarm");
  if legacy_path.is_dir() {
    return Some(legacy_path);
  }
  None
}

/// 计算 4 个 Swarm 文件的 `(mtime_ns, size)` 组合签名。
pub fn swarm_dir_signature(swarm_dir: &Path) -> Vec<(u128, u64)> {
  SWARM_FILES
    .iter()
    .map(|name| {
      fs::metadata(swarm_dir.join(name))
        .ok()
        .map(|meta| {
          let mt = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos());
          (mt, meta.len())
        })
        .unwrap_or((0, 0))
    })
    .collect()
}

/// 成员状态映射：基于真实 `members.json` 的 `killed` / `phase` / `desired_state` / `wake_mode`。
fn map_member_state(entry: &Value) -> &'static str {
  let killed = entry.get("killed").and_then(Value::as_bool).unwrap_or(false);
  let phase = entry.get("phase").and_then(Value::as_str).unwrap_or("").to_ascii_uppercase();
  let desired = entry
    .get("desired_state")
    .and_then(Value::as_str)
    .unwrap_or("")
    .to_ascii_uppercase();
  let wake_mode = entry
    .get("wake_mode")
    .and_then(Value::as_str)
    .unwrap_or("")
    .to_ascii_lowercase();

  if killed || phase == "KILLED" || desired == "KILLED" {
    return "killed";
  }
  if phase == "DONE" || desired == "DONE" {
    return "done";
  }
  if phase == "RUNNING" && wake_mode == "working" {
    return "working";
  }
  "waiting"
}

/// 解析 `members.json` 为规范成员数组（兼容对象 Map 与数组两种格式）。
fn parse_members(raw: &Value) -> Vec<Value> {
  let mut result = Vec::new();
  if let Some(map) = raw.get("members").and_then(Value::as_object) {
    let mut names: Vec<&String> = map.keys().collect();
    names.sort();
    for name in names {
      let entry = &map[name];
      let role = entry.get("role").and_then(Value::as_str).unwrap_or("worker");
      let model = entry
        .get("applied_model")
        .or_else(|| entry.get("model"))
        .or_else(|| entry.get("desired_model"))
        .and_then(Value::as_str)
        .unwrap_or("");
      let workspace_mode = entry
        .get("workspace_mode")
        .and_then(Value::as_str)
        .unwrap_or("inherit");
      let conversation_id = entry
        .get("conversation_id")
        .and_then(Value::as_str)
        .unwrap_or("");
      result.push(json!({
        "name": name,
        "role": role,
        "state": map_member_state(entry),
        "model": model,
        "workspace_mode": workspace_mode,
        "conversation_id": conversation_id,
      }));
    }
  } else if let Some(arr) = raw.as_array() {
    for item in arr {
      if item.is_object() {
        result.push(item.clone());
      }
    }
  }
  result
}

/// 解析 `board.jsonl` 帖子列表（保留最近 80 条以控制载荷体积）。
fn parse_board_posts(board_path: &Path) -> (usize, Vec<Value>) {
  let Ok(content) = fs::read_to_string(board_path) else {
    return (0, Vec::new());
  };
  let mut posts = Vec::new();
  let mut total = 0usize;
  for line in content.lines() {
    let trimmed = line.trim();
    if trimmed.is_empty() {
      continue;
    }
    total += 1;
    if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
      posts.push(json!({
        "seq": val.get("seq").and_then(Value::as_u64).unwrap_or(total as u64),
        "agent": val.get("agent").and_then(Value::as_str).unwrap_or("unknown"),
        "text": val.get("text").and_then(Value::as_str).unwrap_or(""),
        "time": val.get("time").and_then(Value::as_str).unwrap_or(""),
        "kind": val.get("kind").and_then(Value::as_str).unwrap_or("post"),
      }));
    }
  }
  if posts.len() > 80 {
    posts = posts.split_off(posts.len() - 80);
  }
  (total, posts)
}

/// 解析 `plan.json` 中的任务线程列表（若存在）。
fn parse_threads(plan: &Value) -> Vec<Value> {
  plan
    .get("threads")
    .and_then(Value::as_array)
    .cloned()
    .unwrap_or_default()
}

/// 只读解析 Swarm 状态为统一 JSON 载荷。
pub fn read_swarm_status(gemini_dir: &Path, session_id: &str) -> Option<Value> {
  let dir = resolve_swarm_dir(gemini_dir, session_id)?;
  let members_raw: Value = read_json_or_default(&dir.join("members.json"), json!({}));
  let plan: Value = read_json_or_default(&dir.join("plan.json"), json!({}));
  let swarm_meta: Value = read_json_or_default(&dir.join("swarm.json"), json!({}));
  let (posts_count, posts) = parse_board_posts(&dir.join("board.jsonl"));

  let title = members_raw
    .get("title")
    .and_then(Value::as_str)
    .filter(|s| !s.trim().is_empty())
    .or_else(|| swarm_meta.get("title").and_then(Value::as_str).filter(|s| !s.trim().is_empty()))
    .unwrap_or("Swarm")
    .to_string();

  let members = parse_members(&members_raw);
  let workers: Vec<&Value> = members
    .iter()
    .filter(|m| m.get("role").and_then(Value::as_str) != Some("coordinator"))
    .collect();
  let stat_pool: Vec<&Value> = if workers.is_empty() {
    members.iter().collect()
  } else {
    workers
  };

  let mut working = 0usize;
  let mut waiting = 0usize;
  let mut done = 0usize;
  let mut killed = 0usize;
  for m in &stat_pool {
    match m.get("state").and_then(Value::as_str).unwrap_or("waiting") {
      // --- 工作中 ---
      "working" => working += 1,
      // --- 已完成 ---
      "done" => done += 1,
      // --- 已结束 ---
      "killed" => killed += 1,
      // --- 待命中 ---
      _ => waiting += 1,
    }
  }
  let total = stat_pool.len();
  let active = working > 0 || waiting > 0;
  let completed = total > 0 && !active;
  let threads = parse_threads(&plan);

  Some(json!({
    "conversation_id": session_id,
    "title": title,
    "active": active,
    "completed": completed,
    "summary": {
      "total": total,
      "working": working,
      "waiting": waiting,
      "done": done + killed,
      "killed": killed,
    },
    "threads": threads,
    "members": members,
    "posts_count": posts_count,
    "posts": posts,
  }))
}

/// 启动单个会话的 Swarm 签名防抖轮询任务（接收端关闭时自动退出）。
pub fn spawn_swarm_watcher(
  gemini_dir: PathBuf,
  session_id: String,
  interval: Duration,
) -> mpsc::Receiver<ExtensionEvent> {
  let (tx, rx) = mpsc::channel(16);
  tokio::spawn(async move {
    let mut last_sig: Option<Vec<(u128, u64)>> = None;
    loop {
      if tx.is_closed() {
        break;
      }
      if let Some(dir) = resolve_swarm_dir(&gemini_dir, &session_id) {
        let sig = swarm_dir_signature(&dir);
        if last_sig.as_ref() != Some(&sig) {
          last_sig = Some(sig);
          if let Some(payload) = read_swarm_status(&gemini_dir, &session_id) {
            info!(
              session_id = %session_id,
              posts_count = payload.get("posts_count").and_then(serde_json::Value::as_u64).unwrap_or(0),
              "swarm metadata updated"
            );
            let preview = {
              let raw = payload.to_string();
              let count = raw.chars().count();
              if count <= 200 {
                raw
              } else {
                let head: String = raw.chars().take(200).collect();
                format!("{head}...(len={count})")
              }
            };
            debug!(session_id = %session_id, payload = %preview, "swarm metadata payload");
            if tx
              .send(ExtensionEvent::MetadataUpdated {
                session_id: session_id.clone(),
                kind: "swarm".to_string(),
                payload,
              })
              .await
              .is_err()
            {
              break;
            }
          }
        }
      }
      tokio::time::sleep(interval).await;
    }
  });
  rx
}

fn read_json_or_default(path: &Path, default_val: Value) -> Value {
  fs::read_to_string(path)
    .ok()
    .and_then(|s| serde_json::from_str(&s).ok())
    .unwrap_or(default_val)
}
