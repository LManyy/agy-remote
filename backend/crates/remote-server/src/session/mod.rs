//! 会话运行态状态机、Per-Session Actor 主循环与路由分发管理器。

pub mod actor;
pub mod command;
mod handle_acp;
mod handle_command;
mod handle_extension;
pub mod manager;
pub mod state;

pub use actor::{SessionActor, SessionActorConfig};
pub use command::{CommandError, SessionCommand};
pub use manager::{DrainReport, SessionEntry, SessionManager};
pub use state::{SessionRunState, SessionRuntimeView, TurnAccumulator};
