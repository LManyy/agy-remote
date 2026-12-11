# P2 代码审查与补测修订清单

> 审查基准：[p2-acp-design.md](./p2-acp-design.md)  
> 审查状态：核心协议层、Schema v2、REST 端点、编译与现有 18 项测试（P1 11 + P2 单测 5 + 真机 2）均通过；但存在 **2 处代码边界缺陷** 及 **较严重的单元测试与真机 E2E 用例遗漏**（包括平滑重启、图片多模态、审批拒绝、取消、配置切换与斜杠命令等）。实现方按本文档逐项修订与补测后进入 P2 最终验收。

---

## 一、代码边界缺陷修复

### P2-R1. 【中】`open_or_resume_session` 中途失败或注册冲突时未显式优雅回收子进程与 Actor
- **位置**：`backend/crates/remote-server/src/session/manager.rs`（L132–L258）
- **问题**：
  1. `initialize` / `session_new` / `session_load` / `session_resume` 任一步出错提前 `?` 返回时，仅依赖 `Drop` 发 `SIGKILL`，未先 `drop(client)` 并 `graceful_terminate`；
  2. 若并发打开同一 `session_id` 导致第 256 行 `register_session` 返回冲突错误，第 244 行已 `tokio::spawn(actor.run())` 的 Actor 与子进程未被触发关闭回收。
- **修复要求**：
  - 将初始化阶段包裹清理逻辑：任意步骤失败时先 `drop(client)` 再 `proc.graceful_terminate(stop_grace).await` 后返回错误；
  - `register_session` 若返回冲突错误，立即触发 `session_token.cancel()` 并等待回收，避免泄漏孤儿 Actor 与子进程（或先占位/复用已有条目）。

### P2-R2. 【中低】`SessionLaunchOptions.agent` 与 CLI `--agent` 参数语义混淆
- **位置**：`backend/crates/acp-core/src/types.rs`（L14–L50）、`backend/crates/remote-server/src/session/manager.rs`（L94–L100）
- **问题**：当前将 `agent: Option<String>` 用于替换可执行程序路径（如注入 Mock 脚本），无法透传 `agy acp --agent <name>`。
- **修复要求**：
  - `SessionLaunchOptions` 拆分为：
    - `pub program: Option<String>`（外部可执行程序路径，默认 `"agy"`，便于 Mock 测试与接入其他 ACP Agent）；
    - `pub agent: Option<String>`（非空时向 `args` 追加 `"--agent"`, `name`）。
  - 同步更新 `list_history_sessions`、`on_restart_process` 与测试用例调用点。

### P2-R3. 【低】`acp_e2e.rs` 中 `SetConfigOption` 模型参数值错误且静默忽略错误
- **位置**：`backend/crates/remote-server/tests/acp_e2e.rs`（L127–L140）
- **问题**：传入 `config_id: "model", value: "gemini-4-neon-low"`，而 S6 实测 `configOptions` 中 `model` 的合法值为不带思考深度后缀的 `"gemini-4-neon"`（思考深度拆在 `config_id: "thought_level", value: "low"`），`let _ = cfg_rx.await;` 静默忽略了切换报错。
- **修复要求**：改为合法值并严格 `expect` 断言切换成功。

---

## 二、Mock 单元测试补齐清单（`backend/crates/remote-server/tests/p2_acp_unit.rs`）

对照 [p2-acp-design.md](./p2-acp-design.md) 全量核查，需在 Mock 单元测试中补齐以下遗漏用例：

| 编号 | 补测场景 | 必须验证的断言 |
| :--- | :--- | :--- |
| **U6-补** | `SessionActor` 层子进程被 `SIGKILL` 强制终止 | 通过 `SessionManager` 启动会话，在 `WaitingApproval` 期间 `kill -9` 杀掉 Mock 子进程；断言：`turns.status == "error"`、`pending_approvals` 自动清空、快照变为 `SessionRunState::Faulted`，且清理后重新 `open_or_resume_session` 可正常恢复 |
| **U7** | 平滑重启（`RestartProcess` / `POST /restart`） | 1) `Idle` 态切换 `sandbox=true, dangerously_skip_permissions=true`：旧进程退出、新进程携带 `--sandbox --dangerously-skip-permissions` 拉起并调用 `session/resume`（不重复写 `turns`）、SQLite `sandbox`/`skip_permissions` 更新；<br/>2) `Running` 或 `WaitingApproval` 态调用 `/restart` 返回 `409 Conflict` |
| **U8** | 运行中取消（`POST /cancel`）与恢复 | 发起挂起任务后调 `POST /cancel`，Mock 返回 `stopReason: "cancelled"`；断言 `turns.status == "cancelled"`、会话回归 `Idle`，随后可继续发起下一轮对话 |
| **U9** | 模式/配置切换、审批拒绝（`deny`）与数字 `JsonRpcId` | 1) `POST /mode` 合法返回 `200`，非法 `-32602` 返回 `400`；`POST /config` 返回更新后的 `config_options` 并广播 `SessionConfigUpdated`；<br/>2) 审批拒绝（`deny`）与数字型 `JsonRpcId::Number(99)` 均按原类型回传且经 `GET /api/v1/approvals` + `POST /api/v1/approvals/{id}/respond` 验证 |
| **U10** | 多模态图片、分页查询、关闭会话与 WS 广播 | 1) `POST /prompt` 传 `images` 正确序列化 `PromptBlock::Image` 并写入 `user_images_json`；<br/>2) `GET /turns?limit=1&before_turn_index=...` 正确向前逐条分页；<br/>3) `POST /close` 调 `session/close`、回收子进程并从路由表移除；<br/>4) 订阅 `WsHub` 断言收到 `TurnCreated` / `TurnUpdated` / `TurnFinished` / `ApprovalRequested` / `ApprovalResolved` |

---

## 三、隔离真机集成测试补齐清单（`backend/crates/remote-server/tests/acp_e2e.rs`，`#[ignore]`）

所有用例均在 `.tmp/e2e-<uuid>/` 空目录执行，严禁写入 `~/.gemini/` 与项目源码。需补齐此前缺失的 **E3–E7** 并完善 **E8**：

| 编号 | 真机验收用例 | 核心断言 |
| :--- | :--- | :--- |
| **E3** | 图片多模态输入 | 构造 8x8 纯红 PNG base64 图片 + 提问「主色调是什么」，断言模型回答包含「红」且 `stop_reason == "end_turn"` |
| **E4** | 工具权限审批（批准 + 拒绝双路径） | 在隔离目录触发无害 `echo` 命令审批：第 1 次选 `allow` 断言工具 `completed` 且回复含输出；第 2 次选 `deny` 断言工具 `failed` 且会话正常回归 `Idle` |
| **E5** | 运行中 `session/cancel` 与恢复 | 发起长输出提问，收到流式输出后立即触发 `CancelActive`，断言 `stop_reason == "cancelled"` 且回归 `Idle`，随后发送「仅回复 OK」成功返回 `end_turn` |
| **E6** | 模式、模型、思考深度与斜杠命令 | 1) 实测 `SetMode("accept-edits")` 与非法模式报错；<br/>2) 实测 `SetConfigOption("thought_level", "low")` 与 `SetConfigOption("model", "gemini-4-carbon")` 并验证返回 `config_options` 动态变化；<br/>3) 实测 `/compact` 正常结束、`/help`/`/usage`/`/undo` 在 HTTP 路由层被 `400` 拦截 |
| **E7** | 平滑重启切换 `--dangerously-skip-permissions` 与进程回收 | 已有会话完成第 1 轮记住暗号后，在 `Idle` 态调用 `RestartProcess(sandbox=false, dangerously_skip_permissions=true)` 通过 `session/resume` 接管上下文：断言重启后无需审批即可执行 `echo` 且仍记住第 1 轮暗号，关闭后子进程 `Exited(0)` 无残留 |
| **E8-补** | 真实子进程被外部 `SIGKILL` 强制终止并经 `SessionManager` 恢复 | 通过 `SessionManager` 发起真实运行中任务后 `kill -9` 杀掉子进程，断言 `SessionActor` 将当前轮次标为 `error`、会话转 `Faulted`；移除失效会话后重新 `open_or_resume_session` 走 `session/resume` 继续对话成功 |

---

## 四、进程边界与时序专项评审新增修订项（第二轮复核）

> 前述 P2-R1 – P2-R3 及 U1–U10、E1–E8 均已通过验证。以下为第二轮进程边界与时序专项深查发现的新增修订项，修完并回归通过后即可正式封板 P2。

### P2-R4. 【中高】`on_restart_process` 失败路径需先 `drop(new_client)` 再 `graceful_terminate`
- **位置**：`backend/crates/remote-server/src/session/handle_command.rs`（L361–L378）
- **问题**：`AcpClient::attach` 已通过 `take_stdin()` 将 `ChildStdin` 移入写协程；L362 与 L373 在 `new_client` 仍存活时调用 `new_proc.graceful_terminate()`，导致 `StdinEof` 阶段无法发送 EOF，必然等满 `process_stop_grace` 才回退到 `SIGTERM`。
- **修复要求**：在 `initialize` 失败与 `session_resume` 失败分支调用 `new_proc.graceful_terminate(...)` 前先显式 `drop(new_client)`。

### P2-R5. 【中】`on_restart_process` 必须替换全新 `(acp_tx, acp_rx)` 通道，杜绝旧进程尾包污染新进程
- **位置**：`backend/crates/remote-server/src/session/handle_command.rs`（L309–L385）
- **问题**：平滑重启复用旧 `self.acp_tx` / `self.acp_rx`，旧子进程关闭瞬间读协程投递的延迟事件（如 `ProtocolError`）可能在重启完成后被新会话消费，导致新会话被误标为 `Faulted`。
- **修复要求**：在旧进程关闭完毕、挂载新进程前，新建全新 `(new_acp_tx, new_acp_rx)` 并替换 `self.acp_tx` 与 `self.acp_rx`，实现新旧进程事件流物理隔离。

### P2-R6. 【中】`open_or_resume_session` 命中路由表内 `Faulted` / `Closing` 会话时应自动移除并重建恢复
- **位置**：`backend/crates/remote-server/src/session/manager.rs`（L145–L150）
- **问题**：子进程异常退出后 `SessionActor` 转入 `Faulted` 且仍留在 `routes` 中；前端再次调用 `POST /api/v1/sessions/open` 传同一 `session_id` 时，直接返回 `Faulted` 快照而不会自动清理并 `session/resume` 恢复。
- **修复要求**：命中已有条目时检查 `run_state`，若为 `SessionRunState::Faulted` 或 `SessionRunState::Closing`，先移除该失效条目并触发旧 Actor 退出，再继续走 `session/resume` 流程重建恢复；在 `U6` 与 `E8` 中去掉手动 `remove_session`，直接验证 `open_or_resume_session` 自动恢复。

### P2-R7. 【低】`on_restart_process` 停机感知 + `handle_unexpected_fault` 立即释放旧 `acp_client`
- **位置**：
  - `backend/crates/remote-server/src/session/handle_command.rs`（L314–L378）
  - `backend/crates/remote-server/src/session/actor.rs`（L290–L315）
- **修复要求**：
  1. `on_restart_process` 在拉起新进程前及 `session_resume` 前检查 `self.shutdown_token.is_cancelled() || self.force_token.is_cancelled()`，若已进入停机则立即中止重启、释放 `new_client` 并回收 `new_proc`，返回 `CommandError::ServiceDraining`；
  2. `handle_unexpected_fault` 中增加 `self.acp_client = None;` 立即释放旧传输写端。

---

## 五、P2 最终验收标准

1. 全量 `.rs` 保持 2 空格缩进（禁止 `cargo fmt` 重排），符合编码与注释规范；
2. `cargo check --manifest-path backend/Cargo.toml --workspace --all-targets` 零错误；
3. `cargo clippy --manifest-path backend/Cargo.toml --workspace --all-targets -- -D warnings` 零警告；
4. `cargo test --manifest-path backend/Cargo.toml --workspace` 全量通过（P1 T1–T11 + P2 U1–U10，含 P2-R4–P2-R7 回归验证）；
5. `cargo test --manifest-path backend/Cargo.toml --test acp_e2e -- --ignored --nocapture` 全量通过（E1–E8 全部通过，且 E8 验证不手动 `remove_session` 即可自动从 `Faulted` 恢复）。
