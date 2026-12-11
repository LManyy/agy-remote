//! 受管子进程生命周期管理、异步退出监控与阶梯回收。

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, ChildStdout, Command};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tracing::{info, warn};

use crate::error::AcpError;
use crate::event::ProcessState;

/// 子进程启动规格配置。
#[derive(Debug, Clone)]
pub struct ProcessSpec {
  /// 可执行程序路径或名称。
  pub program: String,
  /// 启动参数列表。
  pub args: Vec<String>,
  /// 可选工作目录；若指定则必须存在且为目录。
  pub cwd: Option<PathBuf>,
  /// 附加环境变量。
  pub env: HashMap<String, String>,
  /// 每阶段等待优雅退出的宽限时长。
  pub stop_grace: Duration,
}

impl ProcessSpec {
  /// 创建最小启动配置（默认宽限 3 秒）。
  pub fn new(program: impl Into<String>, args: Vec<String>) -> Self {
    Self {
      program: program.into(),
      args,
      cwd: None,
      env: HashMap::new(),
      stop_grace: Duration::from_secs(3),
    }
  }
}

/// 子进程终止所经历的最终阶段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminationStage {
  /// 在关闭 stdin EOF 后自然退出。
  StdinEof,
  /// 在发送 SIGTERM 后退出。
  SigTerm,
  /// 经由 SIGKILL 强制终止并回收。
  SigKill,
  /// 调用终止前子进程已处于退出状态。
  AlreadyExited,
}

/// 子进程退出回收报告。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessExitReport {
  /// 子进程退出码；因信号终止则为 `None`。
  pub exit_code: Option<i32>,
  /// 最终生效的终止阶段。
  pub stage: TerminationStage,
}

/// 发送给子进程监控协程的内部终止信号指令。
#[derive(Debug, Clone, Copy)]
enum ProcessControl {
  /// 向尚未退出的子进程发送 SIGTERM。
  SigTerm,
  /// 向尚未退出的子进程发送 SIGKILL。
  SigKill,
}

/// 受管子进程封装：提供实时退出监控、状态推送、stderr 防阻塞与阶梯回收。
pub struct ManagedProcess {
  pid: Option<u32>,
  stdin: Option<ChildStdin>,
  stdout: Option<ChildStdout>,
  stderr_task: Option<JoinHandle<()>>,
  ctrl_tx: mpsc::UnboundedSender<ProcessControl>,
  exit_rx: Option<oneshot::Receiver<Option<i32>>>,
  state_tx: watch::Sender<ProcessState>,
  state_rx: watch::Receiver<ProcessState>,
  stop_grace: Duration,
  exited: bool,
}

impl ManagedProcess {
  /// 按规格拉起受管子进程，配置 `kill_on_drop(true)`、Linux `PR_SET_PDEATHSIG` 与后台退出监控。
  pub fn spawn(spec: ProcessSpec) -> Result<Self, AcpError> {
    if let Some(cwd) = &spec.cwd
      && !cwd.is_dir()
    {
      return Err(AcpError::InvalidWorkingDir { path: cwd.clone() });
    }

    let (state_tx, state_rx) = watch::channel(ProcessState::Spawning);
    let mut cmd = Command::new(&spec.program);
    cmd.args(&spec.args)
      .stdin(Stdio::piped())
      .stdout(Stdio::piped())
      .stderr(Stdio::piped())
      .kill_on_drop(true);

    if let Some(cwd) = &spec.cwd {
      cmd.current_dir(cwd);
    }
    if !spec.env.is_empty() {
      cmd.envs(&spec.env);
    }

    // Linux 平台绑定父进程死亡信号，防止主进程被 SIGKILL 时遗留孤儿进程。
    #[cfg(target_os = "linux")]
    unsafe {
      cmd.pre_exec(|| {
        let rc = libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
        if rc != 0 {
          return Err(std::io::Error::last_os_error());
        }
        Ok(())
      });
    }

    let mut child = cmd.spawn().map_err(|source| AcpError::SpawnFailed {
      program: spec.program.clone(),
      source,
    })?;

    let pid = child.id();
    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let stderr_task = child.stderr.take().map(|stderr| {
      let program = spec.program.clone();
      tokio::spawn(async move {
        let mut lines = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = lines.next_line().await {
          warn!(target: "acp_core::stderr", program = %program, line = %line, "child stderr");
        }
      })
    });

    let _ = state_tx.send_replace(ProcessState::Ready);
    info!(pid = ?pid, program = %spec.program, "managed process spawned");

    // 监控协程独占 child，统一处理退出等待与信号发送，消除外部裸 PID 复用窗口。
    let (ctrl_tx, mut ctrl_rx) = mpsc::unbounded_channel();
    let (exit_tx, exit_rx) = oneshot::channel();
    let monitor_state_tx = state_tx.clone();
    let monitor_program = spec.program.clone();
    tokio::spawn(async move {
      let code = loop {
        tokio::select! {
          // --- 子进程退出回收入口 ---
          wait_res = child.wait() => {
            break match wait_res {
              // --- 正常获取到退出状态 ---
              Ok(status) => status.code(),
              // --- 等待子进程失败 ---
              Err(err) => {
                warn!(program = %monitor_program, error = %err, "failed to wait on child process");
                None
              }
            };
          }

          // --- 终止信号控制入口 ---
          Some(signal) = ctrl_rx.recv() => {
            match signal {
              // --- 发送 SIGTERM 优雅终止 ---
              ProcessControl::SigTerm => {
                #[cfg(unix)]
                if let Some(live_pid) = child.id() {
                  info!(pid = live_pid, "escalating child termination to SIGTERM");
                  unsafe {
                    libc::kill(live_pid as libc::pid_t, libc::SIGTERM);
                  }
                }
              }
              // --- 发送 SIGKILL 强制终止 ---
              ProcessControl::SigKill => {
                warn!(pid = ?child.id(), "sending SIGKILL from process monitor");
                let _ = child.start_kill();
              }
            }
          }
        }
      };

      let _ = monitor_state_tx.send_replace(ProcessState::Exited { code });
      let _ = exit_tx.send(code);
    });

    Ok(Self {
      pid,
      stdin,
      stdout,
      stderr_task,
      ctrl_tx,
      exit_rx: Some(exit_rx),
      state_tx,
      state_rx,
      stop_grace: spec.stop_grace,
      exited: false,
    })
  }

  /// 返回当前子进程 PID（退出后为 `None`）。
  pub fn pid(&self) -> Option<u32> {
    if self.exited || matches!(self.state(), ProcessState::Exited { .. }) {
      None
    } else {
      self.pid
    }
  }

  /// 返回当前子进程状态快照。
  pub fn state(&self) -> ProcessState {
    self.state_rx.borrow().clone()
  }

  /// 订阅子进程状态变更流。
  pub fn subscribe_state(&self) -> watch::Receiver<ProcessState> {
    self.state_rx.clone()
  }

  /// 取出子进程 stdin 管道供传输写协程独占使用。
  pub fn take_stdin(&mut self) -> Option<ChildStdin> {
    self.stdin.take()
  }

  /// 取出子进程 stdout 管道供协议读取协程消费。
  pub fn take_stdout(&mut self) -> Option<ChildStdout> {
    self.stdout.take()
  }

  /// 向子进程 stdin 写入一行 NDJSON 帧。
  pub async fn write_line(&mut self, line: &str) -> Result<(), AcpError> {
    let stdin = self.stdin.as_mut().ok_or(AcpError::StdinClosed)?;
    stdin.write_all(line.as_bytes()).await?;
    stdin.write_all(b"\n").await?;
    stdin.flush().await?;
    Ok(())
  }

  /// 更新子进程运行状态（例如 Ready <-> Busy）；已退出时忽略覆盖。
  pub fn set_state(&self, next: ProcessState) {
    if matches!(self.state(), ProcessState::Exited { .. }) {
      return;
    }
    let _ = self.state_tx.send_replace(next);
  }

  /// 按阶梯顺序回收子进程：stdin EOF -> SIGTERM -> SIGKILL + wait()。
  pub async fn graceful_terminate(&mut self, grace: Duration) -> ProcessExitReport {
    if self.exited || matches!(self.state(), ProcessState::Exited { .. }) {
      let code = match self.state() {
        // --- 已退出态直接返回 ---
        ProcessState::Exited { code } => code,
        // --- 其余态兜底为空 ---
        _ => None,
      };
      self.exited = true;
      return ProcessExitReport {
        exit_code: code,
        stage: TerminationStage::AlreadyExited,
      };
    }

    let effective_grace = if grace.is_zero() {
      self.stop_grace
    } else {
      grace
    };

    self.set_state(ProcessState::Stopping);

    let Some(mut exit_rx) = self.exit_rx.take() else {
      return self.finalize_exit(None, TerminationStage::AlreadyExited).await;
    };

    // 阶段 1：关闭 stdin 发送 EOF，等待监控协程回报退出。
    drop(self.stdin.take());
    if let Ok(Ok(code)) = tokio::time::timeout(effective_grace, &mut exit_rx).await {
      return self.finalize_exit(code, TerminationStage::StdinEof).await;
    }

    // 阶段 2：通知监控协程发送 SIGTERM，再次等待宽限期。
    let _ = self.ctrl_tx.send(ProcessControl::SigTerm);
    if let Ok(Ok(code)) = tokio::time::timeout(effective_grace, &mut exit_rx).await {
      return self.finalize_exit(code, TerminationStage::SigTerm).await;
    }

    // 阶段 3：通知监控协程发送 SIGKILL 并等待 wait() 彻底回收。
    let _ = self.ctrl_tx.send(ProcessControl::SigKill);
    let code = exit_rx.await.ok().flatten();
    self.finalize_exit(code, TerminationStage::SigKill).await
  }

  async fn finalize_exit(
    &mut self,
    code: Option<i32>,
    stage: TerminationStage,
  ) -> ProcessExitReport {
    self.exited = true;
    let _ = self.state_tx.send_replace(ProcessState::Exited { code });
    if let Some(handle) = self.stderr_task.take() {
      let _ = tokio::time::timeout(Duration::from_millis(200), handle).await;
    }
    ProcessExitReport {
      exit_code: code,
      stage,
    }
  }
}

impl Drop for ManagedProcess {
  fn drop(&mut self) {
    // 若未正常执行 graceful_terminate 即被丢弃，通知监控协程兜底强制终止。
    if !self.exited && !matches!(self.state(), ProcessState::Exited { .. }) {
      let _ = self.ctrl_tx.send(ProcessControl::SigKill);
    }
  }
}
