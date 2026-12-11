//! 标准 ACP 协议与子进程传输核心层（零 agy 专属依赖）。

pub mod client;
pub mod error;
pub mod event;
pub mod process;
pub mod protocol;
pub mod transport;
pub mod types;

pub use client::AcpClient;
pub use error::AcpError;
pub use event::{AcpEvent, ProcessEvent, ProcessState};
pub use process::{ManagedProcess, ProcessExitReport, ProcessSpec, TerminationStage};
pub use protocol::{JsonRpcError, JsonRpcFrame, JsonRpcId};
pub use transport::AcpTransport;
pub use types::{
  AgentInfo, AvailableCommand, ConfigOption, ConfigOptionChoice, InitializeResult,
  PermissionOption, PermissionRequestParams, PlanStep, PromptBlock, PromptResult,
  RemoteSessionSummary, SessionInitResult, SessionLaunchOptions, ToolCallUpdate, TurnUsage,
};
