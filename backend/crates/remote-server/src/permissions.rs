//! 会话级与全局级权限授权规则规范化、匹配及 `settings.json` 串行原子读写模块。

use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use tokio::sync::Mutex;
use uuid::Uuid;

/// 全局授权（`~/.gemini/antigravity-cli/settings.json`）串行原子读写器。
pub struct GlobalPermissionsStore {
  settings_path: PathBuf,
  write_lock: Mutex<()>,
}

impl GlobalPermissionsStore {
  /// 构造全局授权存储实例（默认指向 `<gemini_dir>/antigravity-cli/settings.json`）。
  pub fn new(settings_path: PathBuf) -> Self {
    Self {
      settings_path,
      write_lock: Mutex::new(()),
    }
  }

  /// 返回绑定的 `settings.json` 路径。
  pub fn settings_path(&self) -> &Path {
    &self.settings_path
  }

  /// 每次实时从磁盘读取 `settings.json` 中的 `permissions.allow` 规则列表。
  /// 文件不存在时返回空列表；存在但读取或 JSON 解析失败时返回错误（由调用方记错并退化为手动审批）。
  pub fn list_rules(&self) -> Result<Vec<String>> {
    if !self.settings_path.exists() {
      return Ok(Vec::new());
    }
    let raw = fs::read_to_string(&self.settings_path).with_context(|| {
      format!(
        "failed to read global permissions file {}",
        self.settings_path.display()
      )
    })?;
    let val: Value = serde_json::from_str(&raw).with_context(|| {
      format!(
        "failed to parse global permissions JSON {}",
        self.settings_path.display()
      )
    })?;
    let Some(arr) = val
      .get("permissions")
      .and_then(|p| p.get("allow"))
      .and_then(|a| a.as_array())
    else {
      return Ok(Vec::new());
    };
    Ok(
      arr
        .iter()
        .filter_map(|item| item.as_str().map(|s| s.trim().to_string()))
        .filter(|s| !s.is_empty())
        .collect(),
    )
  }

  /// 进程内串行 + 幂等去重追加一条全局规则，检测外部并发冲突后原子替换落盘。
  pub async fn add_rule(&self, rule: &str) -> Result<Vec<String>> {
    let trimmed = rule.trim();
    if trimmed.is_empty() {
      bail!("permission rule cannot be empty");
    }
    let _guard = self.write_lock.lock().await;
    self.mutate_allow_list(|rules| {
      if !rules.iter().any(|r| r == trimmed) {
        rules.push(trimmed.to_string());
      }
    })
  }

  /// 进程内串行 + 幂等移除一条全局规则，检测外部并发冲突后原子替换落盘。
  pub async fn remove_rule(&self, rule: &str) -> Result<Vec<String>> {
    let trimmed = rule.trim();
    if trimmed.is_empty() {
      bail!("permission rule cannot be empty");
    }
    let _guard = self.write_lock.lock().await;
    self.mutate_allow_list(|rules| {
      rules.retain(|r| r != trimmed);
    })
  }

  fn file_fingerprint(path: &Path) -> Option<(u64, u128)> {
    let meta = fs::metadata(path).ok()?;
    let mtime = meta
      .modified()
      .ok()
      .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
      .map(|d| d.as_nanos())
      .unwrap_or(0);
    Some((meta.len(), mtime))
  }

  fn mutate_allow_list<F>(&self, mutator: F) -> Result<Vec<String>>
  where
    F: FnOnce(&mut Vec<String>),
  {
    let before_fp = Self::file_fingerprint(&self.settings_path);
    let mut root: Value = if self.settings_path.exists() {
      let raw = fs::read_to_string(&self.settings_path).with_context(|| {
        format!(
          "failed to read global permissions file {}",
          self.settings_path.display()
        )
      })?;
      serde_json::from_str(&raw).with_context(|| {
        format!(
          "failed to parse global permissions JSON {}",
          self.settings_path.display()
        )
      })?
    } else {
      json!({})
    };

    let Some(root_obj) = root.as_object_mut() else {
      bail!("settings.json root must be a JSON object");
    };
    let perms_entry = root_obj
      .entry("permissions".to_string())
      .or_insert_with(|| json!({}));
    let Some(perms_obj) = perms_entry.as_object_mut() else {
      bail!("settings.json permissions field must be a JSON object");
    };

    let mut rules: Vec<String> = perms_obj
      .get("allow")
      .and_then(|v| v.as_array())
      .map(|arr| {
        arr
          .iter()
          .filter_map(|item| item.as_str().map(|s| s.trim().to_string()))
          .filter(|s| !s.is_empty())
          .collect()
      })
      .unwrap_or_default();

    let prev_rules = rules.clone();
    mutator(&mut rules);
    if rules == prev_rules && self.settings_path.exists() {
      return Ok(rules);
    }

    perms_obj.insert(
      "allow".to_string(),
      Value::Array(rules.iter().cloned().map(Value::String).collect()),
    );

    let parent = self
      .settings_path
      .parent()
      .context("settings.json has no parent directory")?;
    fs::create_dir_all(parent)
      .with_context(|| format!("failed to create directory {}", parent.display()))?;

    let serialized = serde_json::to_string_pretty(&root)
      .context("failed to serialize updated settings.json")?
      + "\n";
    let tmp_path = parent.join(format!(".settings.json.tmp.{}", Uuid::new_v4()));
    fs::write(&tmp_path, serialized.as_bytes())
      .with_context(|| format!("failed to write temporary file {}", tmp_path.display()))?;

    // 冲突检测：若读取后至原子替换前磁盘文件发生外部并发修改，直接中止并报错（不自动重试）。
    let after_fp = Self::file_fingerprint(&self.settings_path);
    if before_fp != after_fp {
      let _ = fs::remove_file(&tmp_path);
      bail!("settings.json was modified concurrently by another process; aborted without retry");
    }

    if let Err(err) = fs::rename(&tmp_path, &self.settings_path) {
      let _ = fs::remove_file(&tmp_path);
      return Err(err).with_context(|| {
        format!(
          "failed to atomically replace {}",
          self.settings_path.display()
        )
      });
    }

    Ok(rules)
  }
}

/// 将路径按 `cwd` 展开并词法规范化（消除 `.`、`..` 与多余 `/`）。
pub fn normalize_path_with_cwd(raw: &str, cwd: &Path) -> String {
  let trimmed = raw.trim();
  if trimmed.is_empty() {
    return String::new();
  }
  let expanded = if let Some(rest) = trimmed.strip_prefix("~/") {
    if let Ok(home) = std::env::var("HOME") {
      PathBuf::from(home).join(rest)
    } else {
      PathBuf::from(trimmed)
    }
  } else {
    let p = Path::new(trimmed);
    if p.is_absolute() {
      p.to_path_buf()
    } else {
      cwd.join(p)
    }
  };

  let mut out = PathBuf::new();
  for comp in expanded.components() {
    match comp {
      Component::Prefix(prefix) => out.push(prefix.as_os_str()),
      Component::RootDir => out.push(comp.as_os_str()),
      Component::CurDir => {}
      Component::ParentDir => {
        out.pop();
      }
      Component::Normal(part) => out.push(part),
    }
  }
  let s = out.to_string_lossy().to_string();
  if s.len() > 1 {
    s.trim_end_matches('/').to_string()
  } else {
    s
  }
}

/// 规范化命令字符串：若首段可执行文件含 `/`（相对或绝对路径），基于 `cwd` 展开为绝对路径。
pub fn normalize_command_with_cwd(cmd: &str, cwd: &Path) -> String {
  let trimmed = cmd.trim();
  if trimmed.is_empty() {
    return String::new();
  }
  let mut parts = trimmed.splitn(2, char::is_whitespace);
  let head = parts.next().unwrap_or("");
  let rest = parts.next().map(str::trim).unwrap_or("");
  let normalized_head = if head.contains('/') {
    normalize_path_with_cwd(head, cwd)
  } else {
    head.to_string()
  };
  if rest.is_empty() {
    normalized_head
  } else {
    format!("{normalized_head} {rest}")
  }
}

fn extract_str_arg<'a>(args: &'a Value, keys: &[&str]) -> Option<&'a str> {
  let obj = args.as_object()?;
  for k in keys {
    if let Some(s) = obj.get(*k).and_then(|v| v.as_str()) {
      let t = s.trim();
      if !t.is_empty() {
        return Some(t);
      }
    }
  }
  None
}

/// 根据审批请求的工具名、标题、参数与会话 `cwd` 推导标准授权规则字符串（与 `settings.json` 格式一致）。
pub fn derive_permission_rule(
  tool_name: &str,
  title: &str,
  args: &Value,
  cwd: &Path,
) -> Option<String> {
  let name = tool_name.trim();
  if name == "run_command" || name == "bash" || name == "execute_command" {
    let raw_cmd = extract_str_arg(args, &["CommandLine", "command", "cmd"])
      .or_else(|| {
        let t = title.trim();
        if t.is_empty() { None } else { Some(t) }
      })?;
    let norm = normalize_command_with_cwd(raw_cmd, cwd);
    if norm.is_empty() {
      return None;
    }
    return Some(format!("command({norm})"));
  }

  if matches!(
    name,
    "read_file" | "write_file" | "edit_file" | "delete_file" | "list_dir"
  ) {
    let raw_path = extract_str_arg(args, &["Path", "path", "TargetFile", "file_path"])
      .or_else(|| {
        let t = title.trim();
        if t.is_empty() { None } else { Some(t) }
      })?;
    let norm = normalize_path_with_cwd(raw_path, cwd);
    if norm.is_empty() {
      return None;
    }
    return Some(format!("{name}({norm})"));
  }

  if name == "call_mcp_tool" {
    let server = extract_str_arg(args, &["ServerName", "server_name"]);
    let tool = extract_str_arg(args, &["ToolName", "tool_name"]);
    if let (Some(s), Some(t)) = (server, tool) {
      return Some(format!("mcp({s}/{t})"));
    }
  }

  let fallback = title.trim();
  if !name.is_empty() && !fallback.is_empty() {
    Some(format!("{name}({fallback})"))
  } else if !name.is_empty() {
    Some(name.to_string())
  } else {
    None
  }
}

/// 判断单条规则是否匹配当前审批请求（同时兼顾相对路径与绝对路径）。
pub fn rule_matches_request(
  rule: &str,
  tool_name: &str,
  title: &str,
  args: &Value,
  cwd: &Path,
) -> bool {
  let rule = rule.trim();
  if rule.is_empty() {
    return false;
  }

  let Some(derived) = derive_permission_rule(tool_name, title, args, cwd) else {
    return false;
  };
  if rule == derived {
    return true;
  }

  if let (Some(rule_cmd), Some(req_cmd)) = (
    strip_wrapper(rule, "command"),
    strip_wrapper(&derived, "command"),
  ) {
    // 禁止对包含 Shell 复合/重定向元字符的命令进行前缀自动放行
    if contains_shell_compound_ops(req_cmd) && req_cmd != normalize_command_with_cwd(rule_cmd, cwd) {
      return false;
    }
    let norm_rule_cmd = normalize_command_with_cwd(rule_cmd, cwd);
    if req_cmd == norm_rule_cmd || req_cmd.starts_with(&format!("{norm_rule_cmd} ")) {
      return true;
    }
    return false;
  }

  for tool in ["read_file", "write_file", "edit_file", "delete_file", "list_dir"] {
    if let (Some(rule_path), Some(req_path)) =
      (strip_wrapper(rule, tool), strip_wrapper(&derived, tool))
    {
      let norm_rule_path = normalize_path_with_cwd(rule_path, cwd);
      if req_path == norm_rule_path || req_path.starts_with(&format!("{norm_rule_path}/")) {
        return true;
      }
      return false;
    }
  }

  false
}

fn contains_shell_compound_ops(cmd: &str) -> bool {
  cmd.contains("&&")
    || cmd.contains("||")
    || cmd.contains(';')
    || cmd.contains('|')
    || cmd.contains('>')
    || cmd.contains('<')
    || cmd.contains("$(")
    || cmd.contains('`')
    || cmd.contains('\n')
}

fn strip_wrapper<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
  let rest = s.strip_prefix(prefix)?;
  let inner = rest.strip_prefix('(')?.strip_suffix(')')?;
  Some(inner.trim())
}
