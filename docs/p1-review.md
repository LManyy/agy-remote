# P1 代码审查与修订清单

> 审查基准：[p1-framework-design.md](./p1-framework-design.md)  
> 审查状态：构建、Clippy、8 项自动化测试与前端构建均已通过；存在 2 处 `Draining` 停机核心路径缺陷、若干边界加固项及 3 项新增工程规范要求。实现方按本文档逐项修订后进入 P1 最终验收。

---

## 一、必须修复的缺陷（阻塞 P1 验收）

### R1. 【高】`main.rs` 停机顺序反转导致 `/ws` 长连接阻塞停机、`Draining` 期间 HTTP 提前关闭
- **位置**：
  - `backend/crates/remote-server/src/main.rs`（L79–L100）
  - `backend/crates/remote-server/src/routes/ws.rs`（L34–L84）
- **问题**：
  1. `axum::serve(...).with_graceful_shutdown(...)` 一旦触发停机信号，立即停止接受新 HTTP 请求，并阻塞等待所有已建立的长连接（含 `/ws`）关闭后 `server.await` 才返回；
  2. 按设计契约，前端在 `Draining` 期间刻意保持 `/ws` 不断开，且 `handle_ws_connection` 未监听任何停机信号。只要存在任意活跃 `/ws` 连接，`server.await` 将永久阻塞，根本无法执行到 `sessions.drain_all()`；
  3. 同时 HTTP 监听在 `drain_all` 之前即已关闭，导致 `Draining` 期间前端无法请求 `GET /api/v1/health`、审批响应或取消接口。
- **修复要求**：
  1. 拆分两级停机令牌：全局 `shutdown_token`（收到 `SIGTERM`/`SIGINT` 时触发，驱动 `Draining` 与 `drain_all`）和 `http_shutdown_token`（`drain_all` 完成后再触发，关闭 HTTP 与所有 `/ws` 连接）；
  2. 收到 `SIGTERM`/`SIGINT` 后，在后台协调任务中顺序执行：
     - `transition_service_state(ServiceState::Draining)` + 广播 `WsEvent::ServiceStateChanged { service_state: Draining }`；
     - 保持 HTTP 与 `/ws` 在线（仅新任务/新会话由 `ensure_accepting_new_work` 返回 `503 service_draining`），执行 `sessions.drain_all(drain_timeout).await`；
     - `drain_all` 返回后，执行 `transition_service_state(ServiceState::Stopped)` 并触发 `http_shutdown_token.cancel()`；
  3. `handle_ws_connection` 在 `tokio::select!` 中监听 `http_shutdown_token.cancelled()`，触发时向客户端发送 `Message::Close(None)` 并立即退出循环，确保 `axum::serve` 快速返回不阻塞。

---

### R2. 【中】`SessionManager::drain_all()` 提前清空路由表 + 串行等待强制回收
- **位置**：`backend/crates/remote-server/src/session/manager.rs`（L128–L183）
- **问题**：
  1. `routes.drain()` 在排空开始瞬间即清空了路由表，导致 `Draining` 期间 `GET /api/v1/sessions` 与 `active_sessions` 立刻归零，且前端无法再通过 `dispatch()` 向仍在收尾的活跃会话发送审批或取消命令；
  2. `for` 循环逐个串行 `await entry.join_handle` 并串行触发 `force_token.cancel()`，若存在多个顽固子进程，强制回收宽限期会串行叠加，总耗时突破 `systemd` 的 `TimeoutStopSec=35s`。
- **修复要求**：
  1. 停机开始时**保留路由表条目**，仅遍历读锁向所有活跃会话触发 `session_token.cancel()`，保持 `list_runtime_views()`、`active_count()` 与 `dispatch()` 在 `Draining` 期间持续有效；
  2. 通过并发等待（例如 `JoinSet` 或按 `deadline` 统一等待）监听各会话退出，会话退出时再从 `routes` 移除；
  3. 到达总超时 `deadline` 时，**同时向所有仍未退出的会话触发 `force_token.cancel()`**，并并发等待全部回收完成，避免多会话串行累加超时。

---

## 二、边界加固项（建议本轮同步完成）

### R3. 【中低】`ManagedProcess` 发信号收敛至监控协程 + `session/cancel` 增加写超时
- **位置**：
  - `backend/crates/acp-core/src/process.rs`（L238–L290）
  - `backend/crates/remote-server/src/session/actor.rs`（L226–L236）
- **问题**：
  - `child` 已移交后台监控协程，但 `graceful_terminate` 与 `Drop` 在外部对缓存的裸 `pid` 调 `unsafe libc::kill`，在进程刚退出被回收瞬间存在极小概率的 PID 复用窗口；
  - `force_terminate_and_close` 向可能已阻塞的子进程 `stdin` 写 `session/cancel` 时未加超时保护。
- **修复要求**：
  - 在 `ManagedProcess` 监控协程中通过控制通道接收终止信号（`SigTerm` / `SigKill`），在确认 `child` 尚未退出时直接对 `child` 执行信号发送（`child.id()` / `child.start_kill()`），避免外部裸 PID 操作；
  - `force_terminate_and_close` 与 `CancelActive` 写 `session/cancel` 时包裹短超时（如 `200ms`），超时记录告警后继续后续回收流程。

---

### R4. 【低】补充端到端 HTTP/WS 与 `503 service_draining` 测试
- **位置**：`backend/crates/remote-server/tests/p1_acceptance.rs`
- **修复要求**：
  1. 补充真实 `/ws` 连接测试：验证文本 `"ping"` → `"pong"` 心跳、广播事件送达，以及触发 `http_shutdown_token` 后服务端主动关闭 WS 连接且 `axum::serve` 立即退出（防回归 R1）；
  2. 补充 `Draining` 态准入测试：验证 `ensure_accepting_new_work` 返回 `503` + `{"error":"service_draining"}`，同时 `Draining` 期间 `GET /api/v1/sessions` 仍返回活跃会话列表且允许 `dispatch`（防回归 R2）；
  3. 补充多顽固子进程并发强制回收耗时断言，验证总耗时不呈线性翻倍（防回归 R2）。

---

## 三、新增工程规范与设计补充（本轮同步实施）

### R5. `.rs` 统一使用 2 个空格缩进（仅转换缩进，不运行 `cargo fmt`）
- **要求**：
  1. 仅将 `backend/` 下现有 `.rs` 文件的行首缩进从 4 空格批量转换为 2 空格（并修正 `main.rs` L80 缩进偏移）；
  2. **禁止运行 `cargo fmt` 全量重排代码**，保持现有手写换行、单行分隔注释位置与“3 节点链式调用跨行”排版不被折叠或改动；
  3. 后续所有新增与修改的 `.rs` 文件统一按 2 空格缩进编写。

### R6. ACP 子进程工作目录强制绑定会话项目路径
- **现状问题**：`acp-core::ProcessSpec` 已预留 `cwd: Option<PathBuf>`，但 `SessionActorConfig`、`SessionRuntimeView` 尚未定义会话项目路径字段，导致启动子进程时缺少明确工作目录约束。
- **修复要求**：
  1. `SessionActorConfig` 与 `SessionRuntimeView` 新增 `pub cwd: PathBuf`（表示该会话所属项目的根目录）；
  2. 启动受管子进程构造 `ProcessSpec` 时，强制将 `spec.cwd = Some(cwd.clone())`；
  3. 在 `ManagedProcess::spawn`（或会话创建入口）增加前置校验：若指定了 `cwd` 但路径不存在或非目录，直接返回明确错误，**禁止静默回退到服务端当前工作目录**；
  4. `SessionRuntimeView` 序列化透出 `cwd` 字段，供 `GET /api/v1/sessions` 与 WS `SessionUpdated` 展示。

### R7. `session/handle_*.rs` 收敛业务逻辑到独立处理函数，保持 `match` 简洁统一
- **位置**：
  - `backend/crates/remote-server/src/session/handle_command.rs`
  - `backend/crates/remote-server/src/session/handle_acp.rs`
  - `backend/crates/remote-server/src/session/handle_extension.rs`
- **修复要求**：
  - `handle_command`、`handle_acp_event`、`handle_extension_event` 仅作为轻量分发路由入口；
  - 每个 `match` 分支仅保留单行分隔注释（`// --- ... ---`）与 1 行具体私有处理方法调用，将具体业务逻辑收敛到各自命名清晰的方法中，例如：
    - `handle_command.rs`：`on_ping`、`on_submit_task`、`on_cancel_active`、`on_close`
    - `handle_acp.rs`：`on_process_state_changed`、`on_task_started`、`on_task_completed`、`on_approval_requested`、`on_approval_resolved`、`on_raw_notification`、`on_protocol_error`
    - `handle_extension.rs`：`on_metadata_updated`

---

## 四、修订后验收标准

1. 全量 `.rs` 文件统一使用 2 空格缩进，且未运行 `cargo fmt` 破坏原有链式跨行与手写换行结构；
2. `cargo check --manifest-path backend/Cargo.toml --workspace --all-targets` 零错误；
3. `cargo clippy --manifest-path backend/Cargo.toml --workspace --all-targets -- -D warnings` 零警告；
4. `cargo test --manifest-path backend/Cargo.toml --workspace` 全部通过（含 R1–R4、R6 新增断言）；
5. `npm --prefix frontend run build` 零报错。
