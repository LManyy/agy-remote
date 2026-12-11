//! 后端直连只读 `!Shell` 执行器与白名单安全守卫。

use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde::Serialize;
use tokio::process::Command;
use tracing::{debug, info};

/// 单次只读命令执行超时上限（15s）。
const SHELL_TIMEOUT: Duration = Duration::from_secs(15);
/// 单流输出最大截断字节数（64 KiB）。
const MAX_OUTPUT_BYTES: usize = 64 * 1024;

/// 只读白名单主命令集合。
const ALLOWED_COMMANDS: [&str; 21] = [
  "ls", "ll", "pwd", "cat", "head", "tail", "wc", "stat", "file", "find", "rg", "grep", "tree",
  "du", "df", "uname", "date", "which", "env", "ps", "git",
];

/// `git` 允许的只读子命令集合。
const ALLOWED_GIT_SUBCOMMANDS: [&str; 7] = [
  "status", "log", "diff", "branch", "show", "rev-parse", "tag",
];

/// 只读 `!Shell` 执行结果（含非 0 退出码与完整 `stdout`/`stderr`）。
#[derive(Debug, Clone, Serialize)]
pub struct ShellResult {
  pub command: String,
  pub exit_code: i32,
  pub stdout: String,
  pub stderr: String,
  pub duration_ms: u64,
}

/// 校验并拆解只读 `!Shell` 命令；未通过白名单或含危险元字符时返回错误原因。
pub fn validate_and_parse_shell_command(raw: &str) -> Result<Vec<String>, String> {
  let trimmed = raw.trim();
  let stripped = trimmed.strip_prefix('!').unwrap_or(trimmed).trim();
  if stripped.is_empty() {
    return Err("empty shell command".to_string());
  }

  let tokens = tokenize_shell_safely(stripped)?;
  let Some(program) = tokens.first() else {
    return Err("empty shell command".to_string());
  };

  if !ALLOWED_COMMANDS.contains(&program.as_str()) {
    return Err(format!("command `{program}` is not in readonly allowlist"));
  }

  if program == "find" {
    for arg in &tokens[1..] {
      if matches!(
        arg.as_str(),
        "-exec" | "-execdir" | "-ok" | "-okdir" | "-delete" | "-fprint" | "-fprintf" | "-fls"
      ) {
        return Err(format!("disallowed find flag `{arg}`"));
      }
    }
  }

  if program == "sed" {
    for arg in &tokens[1..] {
      if arg == "-i" || arg.starts_with("-i") || arg == "--in-place" || arg.starts_with("--in-place=") {
        return Err(format!("disallowed sed flag `{arg}`"));
      }
    }
  }

  if program == "git" {
    let sub = tokens.get(1).map(String::as_str).unwrap_or("");
    if !ALLOWED_GIT_SUBCOMMANDS.contains(&sub) {
      return Err(format!("git subcommand `{sub}` is not in readonly allowlist"));
    }
  }

  Ok(tokens)
}

/// 在指定 `cwd` 下安全执行通过白名单校验的只读命令。
pub async fn execute_readonly_shell(raw: &str, cwd: &Path) -> Result<ShellResult, String> {
  let tokens = validate_and_parse_shell_command(raw)?;
  let program = &tokens[0];
  let (actual_prog, actual_args): (&str, Vec<&str>) = if program == "ll" {
    let mut args = vec!["-la"];
    args.extend(tokens[1..].iter().map(String::as_str));
    ("ls", args)
  } else {
    (
      program.as_str(),
      tokens[1..].iter().map(String::as_str).collect(),
    )
  };

  let started = Instant::now();
  let mut cmd = Command::new(actual_prog);
  cmd
    .args(&actual_args)
    .current_dir(cwd)
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .kill_on_drop(true);

  let output = tokio::time::timeout(SHELL_TIMEOUT, cmd.output())
    .await
    .map_err(|_| "shell command timed out after 15s".to_string())?
    .map_err(|err| format!("failed to execute `{actual_prog}`: {err}"))?;

  let exit_code = output.status.code().unwrap_or(-1);
  let stdout = truncate_utf8(&output.stdout, MAX_OUTPUT_BYTES);
  let stderr = truncate_utf8(&output.stderr, MAX_OUTPUT_BYTES);

  let duration_ms = started.elapsed().as_millis() as u64;
  info!(
    command = %raw.trim(),
    cwd = %cwd.display(),
    exit_code = exit_code,
    duration_ms = duration_ms,
    "readonly shell executed"
  );
  debug!(
    stdout_bytes = stdout.len(),
    stderr_bytes = stderr.len(),
    "readonly shell output size"
  );

  Ok(ShellResult {
    command: raw.trim().to_string(),
    exit_code,
    stdout,
    stderr,
    duration_ms,
  })
}

/// 词法切分并拦截所有未引号包裹的危险元字符（`;`、`&&`、`||`、`>`、`<`、`$(`、`` ` ``、`\n`）。
fn tokenize_shell_safely(input: &str) -> Result<Vec<String>, String> {
  let mut tokens = Vec::new();
  let mut current = String::new();
  let mut in_single = false;
  let mut in_double = false;
  let chars: Vec<char> = input.chars().collect();
  let mut idx = 0;

  while idx < chars.len() {
    let ch = chars[idx];
    if ch == '\n' || ch == '\r' {
      return Err("newline is disallowed in shell command".to_string());
    }

    if in_single {
      if ch == '\'' {
        in_single = false;
      } else {
        current.push(ch);
      }
      idx += 1;
      continue;
    }

    if in_double {
      if ch == '"' {
        in_double = false;
      } else if ch == '`' || (ch == '$' && chars.get(idx + 1) == Some(&'(')) {
        return Err("command substitution is disallowed".to_string());
      } else {
        current.push(ch);
      }
      idx += 1;
      continue;
    }

    match ch {
      // --- 单引号起始 ---
      '\'' => in_single = true,
      // --- 双引号起始 ---
      '"' => in_double = true,
      // --- 危险元字符拦截 ---
      ';' | '|' | '&' | '>' | '<' | '`' => {
        return Err(format!("disallowed shell metacharacter `{ch}`"));
      }
      // --- 命令替换拦截 ---
      '$' if chars.get(idx + 1) == Some(&'(') => {
        return Err("command substitution is disallowed".to_string());
      }
      // --- 空白分隔 ---
      c if c.is_whitespace() => {
        if !current.is_empty() {
          tokens.push(std::mem::take(&mut current));
        }
      }
      // --- 普通字符 ---
      _ => current.push(ch),
    }
    idx += 1;
  }

  if in_single || in_double {
    return Err("unclosed quote in shell command".to_string());
  }
  if !current.is_empty() {
    tokens.push(current);
  }
  Ok(tokens)
}

fn truncate_utf8(bytes: &[u8], max_bytes: usize) -> String {
  if bytes.len() <= max_bytes {
    return String::from_utf8_lossy(bytes).to_string();
  }
  let mut text = String::from_utf8_lossy(&bytes[..max_bytes]).to_string();
  text.push_str("\n...[output truncated]");
  text
}
