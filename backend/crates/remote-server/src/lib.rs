//! agy-remote 主服务库模块，供二进制入口与集成测试复用。

pub mod config;
pub mod logging;
pub mod permissions;
pub mod qa;
pub mod http_client;
pub mod routes;
pub mod security;
pub mod session;
pub mod shell;
pub mod state;
pub mod storage;
pub mod ws;
pub mod tts;
pub mod translate;
