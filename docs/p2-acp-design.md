# P2 完整 ACP 协议层与会话编排设计文档（Rust + ACP）

> 本文档为 `agy-remote` 后端重构第二阶段（P2）的唯一实现依据。所有协议字段均严格基于 [p2-acp-samples.md](./p2-acp-samples.md) 与 `.tmp/acp_samples/` 真实采样结果固化，严禁臆造协议字段。
> 编码风格沿用 P1 约定：2 空格缩进（禁止运行 `cargo fmt` 全量重排）、边界注释、状态变体注释、入口单行分隔注释、3 节点链式跨行、正式技术用词、`session/handle_*.rs` 纯 `match` 分发到 `on_*` 私有方法。

---

## 1. 目标与边界

### 1.1 P2 实现范围（In-Scope）
1. **`acp-core` 完整协议客户端**：
   - 基于 P1 `ManagedProcess` 构建全双工 NDJSON 传输层（`transport.rs`）与标准客户端（`client.rs`）；
   - 完整实现 `initialize`、`session/list`、`session/new`、`session/load`、`session/resume`、`session/fork`、`session/close`、`session/prompt`（文本 + base64 图片）、`session/cancel`、`session/set_mode`、`session/set_model`、`session/set_config_option` 与反向 `session/request_permission` 应答；
   - 完整解析全部采样确认的 `session/update` 通知，未知字段通过 `#[serde(flatten)]` 透传，兼容其他标准 ACP Agent。
2. **`remote-server` 会话编排与 SQLite Schema v2**：
   - 将 `SessionActor` 接入真实 `AcpClient`，支持多轮对话聚合、实时思考/正文/工具流式推送、执行计划（`update_steps`）提取、上下文用量（`usage_update`）、动态斜杠命令（`available_commands_update`）与同会话并发多条审批；
   - 支持启动级参数 `--sandbox` 与 `--dangerously-skip-permissions`，以及 `Idle` 态平滑重启子进程接管（`graceful_terminate` → 新进程 → `session/resume`）；
   - 升级 SQLite 至 Schema v2（`sessions`、`turns`、`pending_approvals`），提供核心 REST API 与增量 WebSocket 事件。
3. **两级自动化验收**：
   - 单元测试（可控 Mock ACP 脚本）；
   - 隔离真机集成测试（`backend/crates/remote-server/tests/acp_e2e.rs`，`#[ignore]`），在 `.tmp/e2e-<uuid>/` 内驱动真实 `agy acp --stdio` 验证无害多轮会话与各类命令全链路。

### 1.2 非 P2 范围（Out-of-Scope）
- [deferred-features.md](./deferred-features.md) 中列出的暂不实现 ACP 能力（`mcpServers`、`additionalDirectories`、`clientCapabilities.fs/terminal`、`authenticate`/`auth/logout`、`audio`、`embeddedContext`、`autoReview`、`--process-per-session`）；
- `agy-ext` 只读读取 `~/.gemini/`（Swarm、产物文档、账号配额）、TTS 代理、Google 翻译、`!Shell` 执行器与前端完整 UI 改版（均留待 P3）。

---

## 2. 模块演进与文件布局

```text
backend/crates/
├── acp-core/src/
│   ├── lib.rs                  # 统一导出 AcpClient / AcpEvent / types / ManagedProcess
│   ├── error.rs                # 新增 JsonRpcError / Protocol / Timeout 等错误变体
│   ├── protocol.rs             # JsonRpcId (Number | String) / JsonRpcFrame (保持兼容)
│   ├── types.rs                # [新增] 基于 S1-S14 采样的完整 ACP 请求/响应/通知结构体
│   ├── process.rs              # 沿用 P1 ManagedProcess（支持 --sandbox / --dangerously-skip-permissions）
│   ├── transport.rs            # [新增] 全双工 NDJSON 读写协程、pending_requests 关联与反向请求分发
│   ├── client.rs               # [新增] AcpClient 高层强类型 API
│   └── event.rs                # 扩展 AcpEvent 完整变体
│
└── remote-server/
    ├── src/
    │   ├── storage.rs          # 升级 Schema v2：sessions / turns / pending_approvals
    │   ├── ws.rs               # 扩展 WsEvent（turn_* / approval_* / session_config/commands/usage）
    │   ├── session/
    │   │   ├── state.rs        # 扩展 SessionRuntimeView（title/mode/model/usage/sandbox/skip_permissions）
    │   │   ├── command.rs      # 扩展 SessionCommand（SendPrompt/RespondApproval/SetMode/SetConfig/RestartProcess）
    │   │   ├── actor.rs        # 接入 AcpClient 与流式轮次聚合器（TurnAccumulator）
    │   │   ├── handle_command.rs
    │   │   ├── handle_acp.rs
    │   │   ├── handle_extension.rs
    │   │   └── manager.rs      # 新增 open_or_resume_session / list_history_sessions / respond_approval
    │   └── routes/
    │       ├── mod.rs          # 挂载 P2 REST 端点（含 Draining 态准入保护）
    │       ├── sessions.rs     # open / history / prompt / cancel / mode / config / restart / close / turns
    │       └── approvals.rs    # [新增] GET /api/v1/approvals & POST /api/v1/approvals/{session_id}/respond
    └── tests/
        ├── p1_acceptance.rs    # 保持 P1 全量通过
        ├── p2_acp_unit.rs      # [新增] Mock ACP 子进程单元测试
        └── acp_e2e.rs          # [新增] 隔离真实 agy acp --stdio 集成测试 (#[ignore])
```

---

## 3. 核心类图与类型约定

```mermaid
classDiagram
    class SessionLaunchOptions {
        +PathBuf cwd
        +bool sandbox
        +bool dangerously_skip_permissions
        +Option~String~ agent
        +to_process_spec(program: &str, grace: Duration) ProcessSpec
    }

    class AcpTransport {
        -mpsc::Sender~String~ write_tx
        -Arc~Mutex~HashMap~JsonRpcId, oneshot::Sender~JsonRpcFrame~~~~ pending
        -AtomicI64 next_id
        +attach(process: &mut ManagedProcess, event_tx: mpsc::Sender~AcpEvent~) AcpTransport
        +request(method: &str, params: Value, timeout: Duration) Result~Value~
        +notify(method: &str, params: Value) Result~()~
        +respond(id: JsonRpcId, result: Value) Result~()~
    }

    class AcpClient {
        -AcpTransport transport
        +initialize() Result~InitializeResult~
        +session_list(cwd: &Path) Result~Vec~RemoteSessionSummary~~
        +session_new(cwd: &Path) Result~SessionInitResult~
        +session_load(session_id: &str, cwd: &Path) Result~SessionInitResult~
        +session_resume(session_id: &str, cwd: &Path) Result~SessionInitResult~
        +session_fork(session_id: &str, cwd: &Path) Result~SessionInitResult~
        +session_close(session_id: &str) Result~()~
        +start_prompt(session_id: &str, prompt: Vec~PromptBlock~) oneshot::Receiver~Result~PromptResult~~
        +cancel(session_id: &str) Result~()~
        +set_mode(session_id: &str, mode_id: &str) Result~()~
        +set_model(session_id: &str, model_id: &str) Result~()~
        +set_config_option(session_id: &str, config_id: &str, value: &str) Result~Vec~ConfigOption~~
        +respond_permission(id: JsonRpcId, option_id: &str) Result~()~
    }

    class TurnAccumulator {
        +i64 turn_id
        +i64 turn_index
        +String user_text
        +String thinking_text
        +String response_text
        +Vec~ToolCallRecord~ tool_calls
        +Vec~PlanStep~ plan_steps
        +apply_thought_chunk(text: &str)
        +apply_message_chunk(text: &str)
        +upsert_tool_call(update: ToolCallUpdate)
        +extract_plan_steps_if_update_steps(update: &ToolCallUpdate)
    }

    class PendingApprovalRecord {
        +String session_id
        +JsonRpcId request_id
        +String tool_call_id
        +String tool_name
        +String title
        +Value args
        +Vec~PermissionOption~ options
        +String created_at
    }

    SessionLaunchOptions ..> AcpClient : spawn process
    AcpClient --> AcpTransport : owns
    TurnAccumulator ..> PendingApprovalRecord : correlated by tool_call_id
```

---

## 4. `acp-core` 协议层设计细节

### 4.1 全双工传输与非阻塞 `session/prompt`
1. **`AcpTransport::attach`**：
   - 从 `ManagedProcess` 取出 `stdout`（`take_stdout()`），启动独立 `stdout` 读协程；
   - 启动独立 `stdin` 写协程，通过 `mpsc::channel<String>` 顺序写行，避免并发写乱序；
   - `stdout` 读协程对每行 `JsonRpcFrame` 按严格优先级分流：
     - **Response**（`id.is_some() && method.is_none()`）：从 `pending` 取出对应 `oneshot::Sender` 唤醒调用方；
     - **Agent → Client 反向 Request**（`id.is_some() && method.is_some()`）：
       - `method == "session/request_permission"` → 解析 `PermissionRequestParams`，**原样保留 `JsonRpcId`（`Number` 或 `String`，采样中为 `"1"`）**，封装为 `AcpEvent::ApprovalRequested` 推入 `event_tx`；
       - 其余未知反向请求 → 记录 `warn!` 并回传标准 JSON-RPC `-32601 Method not found` 避免 Agent 永久挂起；
     - **Notification**（`id.is_none() && method.is_some()`）：
       - `method == "session/update"` → 按 `params.update.sessionUpdate` 映射为强类型 `AcpEvent`；
       - 其余通知 → 透传为 `AcpEvent::RawNotification`。
   - **子进程意外中断（EOF）处理**：当 `stdout` 读协程遇到 EOF（如子进程被外部 `SIGKILL` 终止）时，必须立即清空 `pending` 表并对所有挂起的 `oneshot::Sender` 返回 `AcpError::TransportClosed`（绝不永久悬空）；`SessionActor` 感知后将当前 `running` 轮次收尾标记为 `status = "error"`、清理该会话残留的 `pending_approvals`、转入 `Faulted` 并广播前端。
2. **`start_prompt` 绝不阻塞 `SessionActor` 主循环**：
   - `AcpClient::start_prompt` 发起 `session/prompt` 请求后立即返回一个 `oneshot::Receiver<Result<PromptResult, AcpError>>`（或在内部 `tokio::spawn` 等待完成后向 `acp_tx` 推送 `AcpEvent::PromptFinished { result }`），确保 `SessionActor` 在模型执行期间能随时处理流式通知、审批响应与 `session/cancel`。

### 4.2 强类型 `AcpEvent`（对照 S1–S14 实测样本）

| `sessionUpdate` / 来源 | `AcpEvent` 变体 | 核心字段 |
| :--- | :--- | :--- |
| `user_message_chunk` | `UserMessageChunk` | `text: String`（用于 `session/load` 历史回放切分轮次） |
| `agent_thought_chunk` | `AgentThoughtChunk` | `text: String`, `message_id: Option<String>` |
| `agent_message_chunk` | `AgentMessageChunk` | `text: String` |
| `tool_call` / `tool_call_update` | `ToolCallUpdated` | `tool_call_id`, `name`, `title`, `kind`, `status` (`in_progress`/`pending`/`completed`/`failed`), `args`, `raw_output`, `content` |
| `available_commands_update` | `AvailableCommandsUpdated` | `commands: Vec<AvailableCommand>`（`name`, `description`） |
| `usage_update` | `UsageUpdated` | `used: u64`, `size: u64` |
| `session_info_update` | `SessionInfoUpdated` | `title: Option<String>` |
| `current_mode_update` | `CurrentModeUpdated` | `mode_id: String` |
| `config_option_update` | `ConfigOptionsUpdated` | `config_options: Vec<ConfigOption>`（动态更新 `model` / `thought_level` / `mode` 可选项） |
| `session/request_permission` | `ApprovalRequested` | `request_id: JsonRpcId`, `tool_call`, `options: Vec<PermissionOption>` |
| `session/prompt` 返回 | `PromptFinished` | `stop_reason: StopReason` (`end_turn`/`cancelled`/other), `usage: Option<TurnUsage>` |
| 其他通知 / 异常 | `RawNotification` / `ProtocolError` / `ProcessStateChanged` | 透传、告警与故障转移 |

### 4.3 真实采样纠偏规则（必须严格实现）
1. **执行计划提取（S13）**：`agy 1.5.28` 通过 `tool_call` / `tool_call_update`（`name == "update_steps"`, `args.steps: [{ title, status }]`）推送计划步骤而非独立 `plan` 通知；`TurnAccumulator` 监听 `name == "update_steps"` 自动同步最新 `plan_steps`。
2. **`ask_question` 表现（S11）**：ACP 下 `ask_question` 仅产生普通 `tool_call` 后由模型正文提问，不发 `session/request_permission`，后端将其作为普通工具记录，**不伪造审批弹窗**。
3. **动态 `thought_level` 联动（S6/S13）**：切换 `model` 时 `thought_level` 可选项会变化（如 `gemini-4-carbon` 无 `xhigh`），后端必须整组替换并广播最新 `configOptions`，不得硬编码静态枚举。
4. **TUI 本地斜杠命令拦截（S7/S13）**：`/help`、`/usage`、`/undo` 属于 TUI 本地命令，在 ACP 下发送会消耗 Token 且无效；后端在 `POST /prompt` 检测到整条消息为这 3 个命令（无参数或仅空白）时直接返回 `400 Bad Request`（`{ "error": "unsupported_acp_slash_command", "command": "..." }`），其余动态声明命令（如 `/compact`、`/plan`、`/goal` 等）正常作为 `session/prompt` 透传。
5. **图片多模态块（S10）**：`PromptBlock::Image { data: String, mime_type: String }` 序列化为 `{"type": "image", "data": "...", "mimeType": "image/png"}`（使用 `#[serde(rename_all = "camelCase")]`）。
6. **`session/load` vs `session/resume` 分工（S9/S12）**：
   - 首次打开未缓存的历史会话：调用 `session/load`，消费回放流（以 `user_message_chunk` 作为新轮次起点，依次归集后续 `agent_thought_chunk`、`tool_call`、`agent_message_chunk`）重建 `turns` 并批量写入 SQLite；
   - 重启子进程接管已有会话（例如切换 `--sandbox` / `--dangerously-skip-permissions`）：调用 `session/resume`（不回放历史，仅刷新命令与标题），避免重复写入历史。

---

## 5. SQLite Schema v2 领域模型（`storage.rs`）

在 P1 `schema_migrations`（version = 1）基础上执行幂等迁移至 `version = 2`：

```sql
CREATE TABLE IF NOT EXISTS sessions (
  session_id TEXT PRIMARY KEY,
  cwd TEXT NOT NULL,
  title TEXT NOT NULL DEFAULT '',
  mode_id TEXT NOT NULL DEFAULT 'default',
  model_id TEXT NOT NULL DEFAULT '',
  config_options_json TEXT NOT NULL DEFAULT '[]',
  available_commands_json TEXT NOT NULL DEFAULT '[]',
  sandbox INTEGER NOT NULL DEFAULT 0,
  skip_permissions INTEGER NOT NULL DEFAULT 0,
  usage_used INTEGER NOT NULL DEFAULT 0,
  usage_size INTEGER NOT NULL DEFAULT 0,
  run_state TEXT NOT NULL DEFAULT 'idle',
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS turns (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  session_id TEXT NOT NULL,
  turn_index INTEGER NOT NULL,
  user_text TEXT NOT NULL DEFAULT '',
  user_images_json TEXT NOT NULL DEFAULT '[]',
  thinking_text TEXT NOT NULL DEFAULT '',
  response_text TEXT NOT NULL DEFAULT '',
  tool_calls_json TEXT NOT NULL DEFAULT '[]',
  plan_steps_json TEXT NOT NULL DEFAULT '[]',
  stop_reason TEXT,
  usage_json TEXT,
  status TEXT NOT NULL DEFAULT 'running',
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  UNIQUE(session_id, turn_index),
  FOREIGN KEY(session_id) REFERENCES sessions(session_id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_turns_session_index ON turns(session_id, turn_index DESC);

CREATE TABLE IF NOT EXISTS pending_approvals (
  session_id TEXT NOT NULL,
  request_id TEXT NOT NULL,
  request_id_kind TEXT NOT NULL, -- 'string' | 'number'
  tool_call_id TEXT NOT NULL DEFAULT '',
  tool_name TEXT NOT NULL DEFAULT '',
  title TEXT NOT NULL DEFAULT '',
  args_json TEXT NOT NULL DEFAULT '{}',
  options_json TEXT NOT NULL DEFAULT '[]',
  created_at TEXT NOT NULL,
  PRIMARY KEY(session_id, request_id),
  FOREIGN KEY(session_id) REFERENCES sessions(session_id) ON DELETE CASCADE
);
```

> 所有 SQLite 读写在高频流式场景下应注意防抖或合并写入数据库（流式增量实时广播 WS，轮次创建、工具状态切换、审批挂起/完成与轮次结束立即写入数据库），必要时通过 `tokio::task::spawn_blocking` 避免阻塞异步工作线程。
> **重复打开与服务重启幂等性**：`sessions` 按 `session_id` 主键 upsert，`turns` 按 `UNIQUE(session_id, turn_index)` 幂等 upsert；服务运行期间重复打开已活跃会话直接复用路由表中的 `SessionActor`；服务重启后再次打开本地已有 `turns` 缓存的会话优先走 `session/resume`（不重复回放），首次未缓存或显式全量同步时走 `session/load` 幂等覆盖，确保不会产生重复记录。

---

## 6. 核心交互时序图

### 6.1 多轮对话、权限审批（批准/拒绝）与流式推送时序

```mermaid
sequenceDiagram
    participant Client as Web / Android 客户端
    participant Http as Axum Handler
    participant SM as SessionManager
    participant SessActor as SessionActor
    participant Acp as AcpClient (Transport)
    participant Proc as agy acp --stdio
    participant Hub as WsHub
    participant DB as SQLite v2

    Client->>Http: POST /api/v1/sessions/{id}/prompt (text + images)
    Http->>SM: dispatch(id, SendPrompt)
    SM->>SessActor: cmd_tx.send(SendPrompt)
    SessActor->>DB: insert_turn(status="running")
    SessActor->>Hub: broadcast(TurnCreated)
    SessActor->>Acp: start_prompt(session_id, blocks)
    Acp->>Proc: stdin: session/prompt (id=N)

    loop 流式执行期间
        Proc-->>Acp: stdout: session/update (thought / tool_call / message / usage)
        Acp-->>SessActor: AcpEvent::*
        SessActor->>Hub: broadcast(TurnUpdated / SessionUsageUpdated)
    end

    opt 触发敏感工具审批
        Proc-->>Acp: stdout: session/request_permission (id="1", options=[allow, deny])
        Acp-->>SessActor: AcpEvent::ApprovalRequested (request_id="1")
        SessActor->>DB: insert_pending_approval(session_id, "1")
        SessActor->>SessActor: transition_to(WaitingApproval)
        SessActor->>Hub: broadcast(ApprovalRequested)

        Client->>Http: POST /api/v1/approvals/{id}/respond (request_id="1", option_id="allow"|"deny")
        Http->>SM: dispatch(id, RespondApproval)
        SM->>SessActor: 校验 request_id 存在（否则返回 409 Conflict）
        SessActor->>Acp: respond_permission("1", option_id)
        Acp->>Proc: stdin: response(id="1", outcome={selected, optionId})
        SessActor->>DB: delete_pending_approval(session_id, "1")
        SessActor->>SessActor: transition_to(Running)
        SessActor->>Hub: broadcast(ApprovalResolved)
    end

    Proc-->>Acp: stdout: response(id=N, stopReason="end_turn", usage={...})
    Acp-->>SessActor: AcpEvent::PromptFinished
    SessActor->>DB: finalize_turn(status="done", stop_reason, usage)
    SessActor->>SessActor: transition_to(Idle)
    SessActor->>Hub: broadcast(TurnFinished + SessionUpdated)
```

### 6.2 切换启动级开关（`--sandbox` / `--dangerously-skip-permissions`）平滑重启时序

```mermaid
sequenceDiagram
    participant Client as 客户端
    participant Http as Axum Handler
    participant SM as SessionManager
    participant SessActor as SessionActor
    participant OldProc as 旧 agy acp 进程
    participant NewProc as 新 agy acp 进程
    participant DB as SQLite v2

    Client->>Http: POST /api/v1/sessions/{id}/restart (sandbox, dangerously_skip_permissions)
    Http->>SM: dispatch(id, RestartProcess)
    SM->>SessActor: 检查 run_state == Idle（非 Idle 返回 409 Conflict）
    SessActor->>OldProc: session/close -> graceful_terminate (stdin EOF ~0.6s)
    OldProc-->>SessActor: ProcessState::Exited(0)
    SessActor->>NewProc: ManagedProcess::spawn(cwd, --sandbox / --dangerously-skip-permissions)
    SessActor->>NewProc: initialize -> session/resume(session_id, cwd)
    note over SessActor,NewProc: 使用 session/resume 仅恢复上下文，不重复回放历史消息
    NewProc-->>SessActor: result(models, modes, configOptions)
    SessActor->>DB: update_session_launch_flags(sandbox, skip_permissions)
    SessActor->>SessActor: publish_snapshot() + broadcast(SessionUpdated)
    SessActor-->>Http: 200 OK
    Http-->>Client: 返回最新 SessionRuntimeView
```

---

## 7. HTTP REST API 与 WebSocket 事件契约（P2）

### 7.1 REST API 端点（全部受 IP 白名单中间件保护；新建/发任务受 `Draining` 503 拦截）

| 方法与路径 | 用途 | 关键请求 / 响应说明 |
| :--- | :--- | :--- |
| `GET /api/v1/sessions/history` | 获取可加载历史会话列表 | 查询参数 `?cwd=<path>`（可选）；通过 ACP `session/list` 返回历史会话数组 |
| `POST /api/v1/sessions/open` | 新建或打开历史会话 | 请求 `{ cwd, session_id?, sandbox?, dangerously_skip_permissions? }`；无 `session_id` 调 `session/new`，有 `session_id` 视本地缓存调 `session/load`（首次）或 `session/resume`（已有缓存） |
| `POST /api/v1/sessions/{id}/prompt` | 发送文本/图片消息或合法斜杠命令 | 请求 `{ text, images?: [{ data, mime_type }] }`；`Running`/`WaitingApproval` 返回 `409`；`/help`/`/usage`/`/undo` 返回 `400 unsupported_acp_slash_command` |
| `POST /api/v1/sessions/{id}/cancel` | 中断当前运行任务 | `Draining` 态允许放行；发送 `session/cancel` |
| `POST /api/v1/sessions/{id}/mode` | 切换权限模式 | 请求 `{ mode_id }`；调 `session/set_mode`，非法值透传 `400` |
| `POST /api/v1/sessions/{id}/config` | 切换模型 / 思考深度 / 模式 | 请求 `{ config_id, value }`；调 `session/set_config_option`，返回最新 `config_options` |
| `POST /api/v1/sessions/{id}/restart` | 变更启动级开关并平滑重启子进程 | 请求 `{ sandbox, dangerously_skip_permissions }`；仅 `Idle` 允许（否则 `409`），重启后 `session/resume` |
| `POST /api/v1/sessions/{id}/close` | 关闭会话并回收子进程 | 调 `session/close` + `graceful_terminate`，从路由表移除 |
| `GET /api/v1/sessions/{id}/turns` | 分页获取会话轮次历史 | 查询参数 `?limit=20&before_turn_index=...`；直读 SQLite `turns` |
| `GET /api/v1/approvals` | 查询全部待审批记录 | 直读 SQLite `pending_approvals` |
| `POST /api/v1/approvals/{session_id}/respond` | 响应指定权限审批 | 请求 `{ request_id, option_id }`；`Draining` 态放行；`request_id` 不存在或已处理返回 `409 Conflict` |

### 7.2 WebSocket 增量事件（`WsEvent`）
统一信封 `{ "type": "<snake_case>", "data": { ... } }`：
- `service_state_changed` / `session_updated`（沿用 P1）
- `turn_created` / `turn_updated`（流式 delta 或聚合快照）/ `turn_finished`
- `approval_requested` / `approval_resolved`
- `session_config_updated`（含最新 `config_options`、`mode_id`、`model_id`）
- `session_commands_updated`（最新 `available_commands`）
- `session_usage_updated`（`{ session_id, used, size }`）

---

## 8. P2 验收标准与两级测试清单

### 8.1 静态与构建验收
1. 全量 `.rs` 保持 2 空格缩进（禁止 `cargo fmt` 重排），符合编码与命名规范；
2. `cargo check --manifest-path backend/Cargo.toml --workspace --all-targets` 零错误；
3. `cargo clippy --manifest-path backend/Cargo.toml --workspace --all-targets -- -D warnings` 零警告；
4. `cargo test --manifest-path backend/Cargo.toml --workspace` 全部通过（含 P1 T1–T11 + P2 Mock 单元测试）。

### 8.2 P2 单元测试（`tests/p2_acp_unit.rs`，Mock ACP 子进程）
- **U1**：JSON-RPC 2.0 请求-响应并发关联、字符串/数字 `JsonRpcId` 原样保留、未知反向请求回 `-32601`；
- **U2**：完整 `session/update` 事件解析（含 `update_steps` 提取计划、未知字段容错）；
- **U3**：审批并发与幂等校验（同会话多条审批按 `request_id` 精确匹配、重复提交返回 `409`）；
- **U4**：`session/load` 历史回放重建多轮 `turns` 与 `session/resume` 不重复写库（含重复打开与重启后幂等校验）；
- **U5**：TUI 本地命令（`/help`、`/usage`、`/undo`）拦截返回 `400`；
- **U6**：ACP 子进程在 `session/prompt` 运行中与 `WaitingApproval` 期间被外部 `SIGKILL` 杀死：`AcpTransport` 立即唤醒全部挂起 `pending_requests` 返回 `TransportClosed`，`SessionActor` 将当前 `running` 轮次标为 `error`、清理残留 `pending_approvals` 并转入 `Faulted`。

### 8.3 隔离真机集成测试（`tests/acp_e2e.rs`，`#[ignore]`）
运行命令：`cargo test --manifest-path backend/Cargo.toml --test acp_e2e -- --ignored --nocapture`。
所有测试在 `.tmp/e2e-<uuid>/` 空目录执行，严禁写入 `~/.gemini/` 与项目源码：

| 编号 | 真机验收用例 | 核心断言 |
| :--- | :--- | :--- |
| **E1** | 初始化与会话管理 | `initialize`、`session/list`、`session/new` 成功获取真实 `models`/`modes`/`configOptions`/`availableCommands` |
| **E2** | 无害多轮对话 | 连续 2 轮含上下文追问，校验流式事件、`stopReason == "end_turn"`、Token 用量与 SQLite 单轮单卡一致 |
| **E3** | 图片多模态输入 | 发送 8x8 纯红 PNG base64 图片 + 提问，模型正确识别红色并正常结束 |
| **E4** | 工具权限审批（批准 + 拒绝） | 触发隔离目录内无害 `echo` 命令，分别验证 `allow` 执行成功（`completed`）与 `deny` 拒绝中止（`failed`） |
| **E5** | 运行中取消与恢复 | 发起长输出中途 `session/cancel`，校验 `stopReason == "cancelled"`，随后新提问恢复 `end_turn` |
| **E6** | 模式、模型、思考深度与斜杠命令 | 实测 `set_mode`、`set_config_option(model / thought_level)`、`/compact`、拦截 `/help`/`/usage`/`/undo` |
| **E7** | 启动开关重启接管与进程回收 | 开启 `--dangerously-skip-permissions` 重启子进程并 `session/resume` 接管上下文，验证免审批执行且关闭后子进程 `Exited(0)` 无残留 |
| **E8** | 真实 ACP 子进程被外部强制终止回归 | 在真实 `agy acp --stdio` 运行中外部 `SIGKILL` 终止子进程，校验 `pending_requests` 立即失败不悬空、当前轮次收尾为 `error`、会话转 `Faulted`，随后重新打开该会话仍可通过 `session/resume` 恢复正常对话 |
