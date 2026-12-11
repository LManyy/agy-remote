# P3 可运行 Web 服务、只读扩展层与前端联调设计文档

> 本文档为 `agy-remote` 后端与 Web 前端重构第三阶段（P3）的唯一实现依据。实现方需严格遵守本阶段边界、编码规范、安全红线与三层全自动测试要求。
> 编码规范沿用 P1/P2 约定：Rust 代码统一 2 空格缩进（**禁止运行 `cargo fmt` 全量重排**）、边界注释、状态变体注释、入口单行分隔注释、3 节点链式跨行、正式技术用词、`session/handle_*.rs` 纯 `match` 分发到 `on_*` 私有方法；前端严格通过 TypeScript 校验。

---

## 1. 目标、范围与安全红线

### 1.1 P3 实现范围（In-Scope）
1. **可手动启动并完整跑通会话的 Web 服务**：执行 `npm --prefix frontend run build` 与 `cargo run --manifest-path backend/Cargo.toml --bin remote-server` 即可启动，浏览器访问即可完成完整多轮 ACP 会话。
2. **`agy-ext` 纯文件只读扩展层（无 TUI）**：
   - 项目与历史分组元数据（只读 `~/.gemini/config/projects/*.json` 与 `conversation_summaries.db`）；
   - Swarm 多代理原生状态监听与推送（只读 `.system_generated/swarm/*`）；
   - 产物 Markdown 文档只读预览（严格白名单目录校验）。
3. **后端 Web 核心能力与 SQLite Schema v3**：
   - `sessions` 补充前端 UI 偏好列（`custom_title`、`pinned`、`sort_order`、`auto_play`、`approval_sound`），新增 `error_logs` 表；
   - 补齐 `/api/v1/snapshot`、会话管理（重命名/置顶/排序/删除）、多图上传与轮次结束自动清理、后端直连只读 `!Shell` 执行器、设置与日志接口；
   - 为 P4/P5 能力（`/tts/*`、`/queue`、`/quota`）提供轻量兼容占位响应，确保前端 P3 零 404/500 报错。
4. **前端 Web 核心对接改造**：
   - 切换至 `turns` 分页（首屏加载 **5 轮** + 触顶下拉每次加载 **1 轮**）；
   - 移除 Kitty 专属概念（终端绑定态、草稿 409 拦截、`/undo` 卡片、静态硬编码斜杠菜单）；
   - 接入 ACP 原生能力：动态斜杠命令菜单、模型 + 思考深度（`thought_level`）联动、上下文窗口用量（`used / size`）、`--sandbox` / `--dangerously-skip-permissions` 启动开关与 `Idle` 态平滑重启、按 `request_id` 精确响应审批（支持同会话并发多条）。
5. **三层全自动测试**：Rust 后端单测/集成测试 + 前端构建 + **项目内隔离的无头浏览器（Playwright）全自动 E2E**。

### 1.2 非 P3 范围（Out-of-Scope）
- **P4 范围**：PC 端 `waydroid-tts` 语音代理与文本过滤分段、思考摘要 Google 翻译、安装/部署脚本与 `systemd` 服务单元、Android 客户端适配与真机联调；
- **P5 范围**：TUI 扩展层（账号 5h/7d 配额实时采集、外部手动终端只读监控）；
- **暂不实现能力**：详见 [deferred-features.md](./deferred-features.md)。

### 1.3 强制环境隔离与安全红线
1. **严禁写入 `~/.gemini/`**：只读打开 `conversation_summaries.db` 时，若存在 `-wal` 文件必须先拷贝快照至 `<data_dir>/tmp/` 再读，否则使用 `immutable=1` 打开，确保 `~/.gemini/` 零新建 `-shm`/`-wal`。
2. **严禁污染外部浏览器与系统临时目录**：
   - Playwright 浏览器二进制**强制指定在项目内** `PLAYWRIGHT_BROWSERS_PATH=../.cache/ms-playwright`（即项目根 `.cache/ms-playwright/`），禁止写入 `~/.cache/`；
   - 无头浏览器运行期临时用户目录、下载、trace 与测试数据**强制指定在项目内 `.tmp/pw-<uuid>/`** 并在测试结束自动清理，严禁写入 `/tmp/` 或读取用户日常浏览器数据。

---

## 2. 总体架构与数据边界图

```mermaid
flowchart TD
    Web["Web 前端 (Vue 3 + Pinia + Tailwind)<br/>静态托管于 frontend/dist"] <-->|HTTP REST + WS /ws| Sec["安全中间件 (IP/CIDR + trusted_proxies)"]
    Sec --> Router["Axum Router (Draining 准入层)"]

    Router --> SM["SessionManager + SessionActor (Per-Session)"]
    Router --> Shell["只读 !Shell 执行器 (白名单守卫)"]
    Router --> ExtAPI["只读扩展接口 (/projects /artifacts)"]
    Router --> Compat["P4/P5 兼容占位 (/tts/* /queue /quota)"]
    Router --> DB["Storage (SQLite v3 WAL)"]

    SM <-->|NDJSON stdio| Acp["acp-core (agy acp --stdio 子进程)"]
    SM -->|broadcast| Hub["WsHub (/ws 增量推送)"]
    SM --> DB
    SM --> Uploads["uploads/<session_id>/ (轮次结束后清理)"]

    ExtAPI --> Ext["agy-ext (AgyExtension)"]
    Ext -->|ExtensionEvent::MetadataUpdated| SM
    Ext -.->|严格只读| Gemini["~/.gemini/ (projects / summaries.db / swarm / brain)"]
```

---

## 3. SQLite Schema v3 领域模型（ER 图）

在 P2 Schema v2 基础上执行幂等迁移至 `version = 3`（迁移前查询 `PRAGMA table_info(sessions)` 按需追加新列，并建 `error_logs` 表）：

```mermaid
erDiagram
    schema_migrations {
        INTEGER version PK
        TEXT applied_at
    }

    settings {
        TEXT key PK
        TEXT value_json
        TEXT updated_at
    }

    sessions {
        TEXT session_id PK
        TEXT cwd
        TEXT title
        INTEGER custom_title
        INTEGER pinned
        INTEGER sort_order
        INTEGER auto_play
        INTEGER approval_sound
        TEXT mode_id
        TEXT model_id
        TEXT config_options_json
        TEXT available_commands_json
        INTEGER sandbox
        INTEGER skip_permissions
        INTEGER usage_used
        INTEGER usage_size
        TEXT run_state
        TEXT created_at
        TEXT updated_at
    }

    turns {
        INTEGER id PK
        TEXT session_id FK
        INTEGER turn_index
        TEXT user_text
        TEXT user_images_json
        TEXT thinking_text
        TEXT response_text
        TEXT tool_calls_json
        TEXT plan_steps_json
        TEXT stop_reason
        TEXT usage_json
        TEXT status
        TEXT created_at
        TEXT updated_at
    }

    pending_approvals {
        TEXT session_id PK
        TEXT request_id PK
        TEXT request_id_kind
        TEXT tool_call_id
        TEXT tool_name
        TEXT title
        TEXT args_json
        TEXT options_json
        TEXT created_at
    }

    service_logs {
        INTEGER id PK
        TEXT level
        TEXT target
        TEXT session_id
        TEXT message
        INTEGER unread
        TEXT created_at
    }

    sessions ||--o{ turns : "1:N (UNIQUE session_id + turn_index, ON DELETE CASCADE)"
    sessions ||--o{ pending_approvals : "1:N (ON DELETE CASCADE)"
```

> `service_logs` 统一承载 `info` / `warn` / `error` 三级后端日志（兼容 `/api/v1/errors` 查询 `warn`/`error` 记录，`unread` 仅对 `warn`/`error` 置 1），并在数据库打开时启用 `PRAGMA auto_vacuum = INCREMENTAL;` 配合定容清理回收空间。

---

## 4. `agy-ext` 只读扩展与后端只读 `!Shell` 设计

### 4.1 `agy-ext` 模块布局（`backend/crates/agy-ext/src/`）
- `projects.rs`：
  - 只读扫描 `~/.gemini/config/projects/*.json`，解析项目 `id`、`name`、`cwd`（`folderUri` 解码）；
  - 只读读取 `~/.gemini/antigravity/conversation_summaries.db`（检测同目录是否存在 `-wal`：存在则拷贝 `.db`/`.db-wal`/`.db-shm` 至 `<data_dir>/tmp/summaries-<uuid>/` 后打开并在读完清理；不存在则用 `OpenFlags::SQLITE_OPEN_READ_ONLY` + URI `file:<path>?immutable=1` 打开），提取 `conversation_id`、`title`、`cwd`、`updated_at`、`parent_conversation_id`（过滤非空子代理）；
  - 与 ACP `session/list` 结果按 `session_id` 合并，输出按项目分组的历史会话清单。
- `swarm.rs`：
  - 定位 `~/.gemini/antigravity-cli/brain/<session_id>/.system_generated/swarm/`（兼容 `antigravity/brain/`）；
  - 按 `members.json`、`plan.json`、`board.jsonl`、`swarm.json` 4 文件 `(mtime_ns, size)` 计算签名缓存，仅在签名变化时重新解析并推送 `ExtensionEvent::MetadataUpdated { session_id, kind: "swarm", payload }`。
- `artifacts.rs`：
  - 接收请求路径 `path` 与会话 `cwd`，对路径执行 `fs::canonicalize`；
  - 严格校验规范化路径位于 `~/.gemini/antigravity-cli/brain/`、`~/.gemini/antigravity/brain/` 或该会话 `cwd` 之下，越界直接返回 `ExtensionError::Forbidden`（映射 HTTP `403`）；
  - 限制单文件最大读取体积（如 `5 MiB`），只读返回 UTF-8 文本内容。
- `lib.rs`：
  - 提供 `AgyExtension` 实现 `AgentExtension` trait，在 `remote-server/src/main.rs` 中替换 P1/P2 的 `NoopExtension`（同时保留 `NoopExtension` 供非 `agy` 标准 ACP Agent 与单测使用）。

### 4.2 后端直连只读 `!Shell`（`remote-server/src/shell.rs`）
- **安全守卫**：
  - 去掉前导 `!` 并解析命令；
  - 严禁出现未引号包裹的危险元字符（`;`、`&&`、`||`、`>`、`<`、`>>`、`$(`、`` ` ``、`\n`）；
  - 主命令必须命中只读白名单：`ls`、`ll`、`pwd`、`cat`、`head`、`tail`、`wc`、`stat`、`file`、`find`（禁 `-exec`/`-delete`）、`rg`、`grep`、`tree`、`du`、`df`、`uname`、`date`、`which`、`env`、`ps`、`git`（仅放行只读子命令 `status`、`log`、`diff`、`branch`、`show`、`rev-parse`、`tag`）；
  - 未通过校验直接返回 `400 Bad Request`（`{ "error": "disallowed_shell_command" }`）。
- **执行与输出**：在会话 `cwd` 下通过 `tokio::process::Command` 执行（超时 `15s`，输出截断上限 `64 KiB`），返回 `200 OK` 与 `{ "command", "exit_code", "stdout", "stderr", "duration_ms" }`；
  - 若命令执行返回非 0 退出码（如 `!ls /nonexistent`），后端仍返回 `200 OK` 携带真实 `exit_code`、`stdout` 与 `stderr`，前端在对话流中**新增一张失败命令卡片**（显式标记失败与退出码并完整展示 `stdout` + `stderr`）；
  - 与白名单拦截（`400 disallowed_shell_command`）严格区分：白名单拦截不产生命令卡片，走前端统一错误提示并写入错误列表。

### 4.3 后端日志入库、定容自动清理与被删会话清理任务
1. **业务关键日志补齐**：
   - 消除 `actor.rs` / `handle_acp.rs` / `manager.rs` 中静默丢弃存储错误的 `let _ = storage.upsert_*`，改为 `error!` 记录；
   - 补齐 `info!` 业务审计日志：会话打开/恢复耗时与回放轮数、`SendPrompt` 开始与 `PromptFinished`（`stop_reason`、`total_tokens`、耗时）、审批下发与响应、平滑重启结果、只读 `!Shell` 执行结果与拦截。
2. **`SqliteLogLayer` 异步批量入库与双阈值自动清理**：
   - 在 `logging.rs` 新增自定义 `tracing_subscriber::Layer`，通过有界异步通道（`mpsc::channel(512)`）由独立后台协程每 50 条或 500ms 批量事务写入 `service_logs`（队列满优先丢弃 `INFO`，保留 `WARN`/`ERROR`）；
   - 配置双阈值（默认 `max_log_rows = 20_000` 或 `max_log_bytes = 20 MiB`，均支持测试/配置覆盖）：达到阈值时按 `id ASC` 删除最旧 20% 记录并执行 `PRAGMA incremental_vacuum(200)`；
   - `<data_dir>/logs/agy-remote.log.*` 磁盘文件按保留 7 天与总大小 50 MiB 上限自动清理旧文件。
3. **外部删除会话清理机制（`-32002` + 专用 30 秒轮询协程）**：
   - **实时事实拦截**：`open_or_resume_session` / `on_restart_process` 捕获到 `AcpError::JsonRpc { code: -32002, .. }`（`Session not found`）时，自动从自有库清理该会话（级联清理 `turns`/`pending_approvals`，绝不触碰 `~/.gemini/`），广播 WS `session_deleted` 并返回 HTTP `404`（`{ "error": "session_not_found_in_agent" }`）；
   - **专用 30 秒后台轮询协程**：启动时派生独立协程（绑定全局 `shutdown_token` 优雅退出），每 **30 秒**检查 `conversation_summaries.db`（及 `-wal`）的 `mtime`；未变化则直接跳过（零成本），有变化时只读拉取有效会话 ID 集合，对自有库中**非活跃运行中**且已不存在的会话执行清理并广播 `session_deleted`。

### 4.4 全链路超时校准规范

| 层级 | 超时项 | 校准值 | 关键边界说明 |
| :--- | :--- | :---: | :--- |
| **ACP 控制面** | `initialize` | **20s** | 超时返回 `AcpError::Timeout` 并清理 `pending` 表与子进程 |
| **ACP 控制面** | `session/new` / `resume` / `fork` / `list` | **30s** | 同上 |
| **ACP 控制面** | `session/load`（长会话回放） | **90s**（可配置） | 兼容 100+ 轮超长历史回放 |
| **ACP 控制面** | `set_mode` / `set_model` / `set_config_option` | **15s** | 轻量状态切换 |
| **ACP 控制面** | `session/close` | **统一 10s** | 去掉 `actor.rs`/`handle_command.rs` 外层 2s 硬截断；超时后走 `drop(client)` EOF(5s) → `SIGTERM`(5s) → `SIGKILL` 阶梯回收；`Draining` 强制终止阶段跳过 |
| **ACP 写保护** | `session/cancel` 写 `stdin` | **500ms** | 防止短时管道写入拥塞误判超时 |
| **ACP 执行面** | `session/prompt` | **无固定超时** | 仅由 `session/cancel`、子进程退出或 `Draining` 终止 |
| **子进程回收** | `process_stop_grace_secs` | **5s** | EOF 与 SIGTERM 各 5s，兼容长会话写入磁盘后退出 |
| **服务停机** | `shutdown_timeout_secs` | **30s** | 配合后续 `systemd` `TimeoutStopSec=45s` |
| **只读 `!Shell`** | 单次命令执行 | **15s** | 兼容大仓库只读查询 |
| **前端 HTTP** | 常规快速接口 | **20s** | `/snapshot`、`/turns`、`/prompt`、`/cancel`、`/mode`、`/config`、`/approvals/respond` 等 |
| **前端 HTTP** | 长耗时接口 | **`/open` 95s**；**`/restart`、`/history`、`/close` 45s**；**`/shell`、`/upload-images` 25s** | 严格大于对应后端超时；超时后保留草稿并触发 `syncSnapshot()` 对账 |

> `AcpTransport::request` 超时返回 `Err(AcpError::Timeout)` 时必须同步 `pending.lock().await.remove(&id)`，避免残留无效等待条目。

---

## 5. 前端核心状态与历史分页流转

```mermaid
stateDiagram-v2
    [*] --> Unopened: 历史会话仅在项目列表中
    Unopened --> Opening: 点击打开或新建 (POST /sessions/open)
    Opening --> Idle: 返回 SessionRuntimeView + 加载最新 5 轮 turns
    Idle --> Running: 发送文本/图片/动态命令 (POST /prompt)
    Running --> WaitingApproval: 收到 WS approval_requested(request_id)
    WaitingApproval --> Running: 全部挂起审批已响应 (POST /approvals/{id}/respond)
    Running --> Idle: 收到 WS turn_finished (end_turn / cancelled)
    Running --> Faulted: 子进程异常退出 (WS session_updated Faulted)
    WaitingApproval --> Faulted: 子进程异常退出
    Faulted --> Opening: 用户点击重连/再次打开 (后端自动移除失效条目并 session/resume)
    Idle --> Unopened: 用户主动关闭会话 (POST /sessions/{id}/close)
```

```mermaid
flowchart LR
    Open["打开或切换会话"] --> Load5["GET /api/v1/sessions/{id}/turns?limit=5"]
    Load5 --> Render["渲染最新 5 轮 + 记录 has_more / earliest_turn_index"]
    Render --> Top{"用户滚动触顶且 has_more == true ?"}
    Top -->|是| Load1["GET /turns?limit=1&before_turn_index=earliest_turn_index"]
    Load1 --> Prepend["头部插入该 1 轮并保持滚动锚点不跳动"]
    Prepend --> Render
    Top -->|否| Wait["等待 WS 增量更新 (turn_created / turn_updated / turn_finished)"]
```

---

## 6. 核心业务端到端时序图（7 组请求簇）

### T1. 首屏初始化、断线重连与项目/历史聚合

```mermaid
sequenceDiagram
    participant FE as Web 前端 (remoteStore)
    participant Http as Axum Handler
    participant DB as SQLite v3
    participant SM as SessionManager
    participant Ext as AgyExtension
    participant Hub as WsHub

    FE->>Http: GET /api/v1/snapshot?session_id=...&limit=5
    Http->>DB: 读取 sessions(含排序/置顶) + 最新 5 轮 turns + pending_approvals + settings + unread errors
    Http->>SM: list_runtime_views() 合并实时运行态与上下文用量
    Http-->>FE: 200 OK (SnapshotResponse: service_state, build_id, agy_version, sessions, turns, approvals, settings)

    FE->>Hub: GET /ws 建立长连接 (25s ping/pong 心跳)
    Hub-->>FE: 订阅广播流

    opt 打开「新建/历史会话」弹窗
        FE->>Http: GET /api/v1/projects
        Http->>Ext: 只读聚合 projects/*.json + conversation_summaries.db
        Http->>SM: 可选补充 ACP session/list
        Http-->>FE: 200 OK (按项目分组的历史会话列表)
    end
```

### T2. 打开/新建会话与 5+1 历史分页

```mermaid
sequenceDiagram
    participant FE as Web 前端
    participant Http as Axum Handler
    participant SM as SessionManager
    participant DB as SQLite v3
    participant Acp as agy acp --stdio

    FE->>Http: POST /api/v1/sessions/open (cwd, session_id?, sandbox, skip_permissions)
    Http->>SM: open_or_resume_session()
    alt 路由表已存在活跃会话且非 Faulted
        SM-->>Http: 直接复用返回 SessionRuntimeView
    else 命中 Faulted/Closing 会话
        SM->>SM: 自动移除失效条目并取消旧 Actor
        SM->>Acp: 拉起新进程 -> initialize -> session/resume
    else 首次打开未缓存历史会话
        SM->>Acp: 拉起新进程 -> initialize -> session/load
        Acp-->>SM: 回放全部历史事件 -> 幂等写入 turns 表
    else 新建会话
        SM->>Acp: 拉起新进程 -> initialize -> session/new
    end
    SM-->>Http: 返回 SessionRuntimeView
    Http-->>FE: 200 OK

    FE->>Http: GET /api/v1/sessions/{id}/turns?limit=5
    Http->>DB: 按 turn_index DESC 取 5 条 + 计算 has_more
    Http-->>FE: 200 OK (turns[5], has_more, total)

    opt 用户滚动触顶加载更早历史
        FE->>Http: GET /api/v1/sessions/{id}/turns?limit=1&before_turn_index=earliest
        Http->>DB: 取 turn_index < earliest 最新 1 条
        Http-->>FE: 200 OK (turns[1], has_more, total)
    end
```

### T3. 多图上传、多轮流式对话与取消

```mermaid
sequenceDiagram
    participant FE as Web 前端 (MessageComposer)
    participant Http as Axum Handler
    participant SM as SessionManager
    participant SessActor as SessionActor
    participant Acp as AcpClient
    participant Hub as WsHub
    participant DB as SQLite v3

    opt 附带图片
        FE->>Http: POST /api/v1/sessions/{id}/upload-images (multipart)
        Http->>Http: 存入 ~/.local/share/agy-remote/uploads/{id}/ 并返回路径与 base64/引用
        Http-->>FE: 200 OK (uploaded images)
    end

    FE->>Http: POST /api/v1/sessions/{id}/prompt (text, images)
    Http->>Http: 拦截 TUI 本地命令 (/help /usage /undo -> 400)
    Http->>SM: dispatch(SendPrompt)
    SM->>SessActor: 写 turns(running) + 广播 TurnCreated + start_prompt
    SessActor->>Acp: session/prompt (Text + Image blocks)
    Http-->>FE: 200 OK (initial turn)

    loop 流式执行
        Acp-->>SessActor: AgentThoughtChunk / AgentMessageChunk / ToolCallUpdated / UsageUpdated
        SessActor->>Hub: broadcast(TurnUpdated / SessionUsageUpdated)
        Hub-->>FE: 实时渲染思考、正文、工具胶囊、计划步骤与上下文用量
    end

    opt 用户点击停止或按 Esc
        FE->>Http: POST /api/v1/sessions/{id}/cancel
        Http->>SM: dispatch(CancelActive)
        SM->>SessActor: send_cancel_notification_with_timeout()
    end

    Acp-->>SessActor: PromptFinished (end_turn / cancelled, usage)
    SessActor->>DB: finalize_turn + 清理本轮 uploads/{id}/ 临时文件
    SessActor->>Hub: broadcast(TurnFinished + SessionUpdated(Idle))
    Hub-->>FE: 卡片定稿并恢复输入框可发送
```

### T4. 同会话并发多条权限审批

```mermaid
sequenceDiagram
    participant Acp as AcpClient
    participant SessActor as SessionActor
    participant DB as SQLite v3
    participant Hub as WsHub
    participant FE as Web 前端 (ApprovalModal)
    participant Http as Axum Handler

    Acp-->>SessActor: ApprovalRequested (request_id="1", tool_call, options)
    SessActor->>DB: insert_pending_approval(session_id, "1")
    SessActor->>SessActor: transition_to(WaitingApproval)
    SessActor->>Hub: broadcast(ApprovalRequested)
    Hub-->>FE: 打开/排队展示审批弹窗（显示 tool_name / title / options）

    FE->>Http: POST /api/v1/approvals/{session_id}/respond (request_id="1", option_id="allow"|"deny")
    Http->>SessActor: dispatch(RespondApproval)
    alt request_id 存在于 pending_approvals
        SessActor->>Acp: respond_permission("1", option_id)
        SessActor->>DB: delete_pending_approval(session_id, "1")
        SessActor->>Hub: broadcast(ApprovalResolved)
        alt pending_approvals 为空
            SessActor->>SessActor: transition_to(Running)
        end
        Http-->>FE: 200 OK
    else 重复提交或已过期
        Http-->>FE: 409 Conflict
    end
```

### T5. 配置热切换与启动级开关平滑重启

```mermaid
sequenceDiagram
    participant FE as Web 前端
    participant Http as Axum Handler
    participant SessActor as SessionActor
    participant Acp as AcpClient
    participant Hub as WsHub

    alt 热切换模式或模型/思考深度
        FE->>Http: POST /api/v1/sessions/{id}/config (config_id="model"|"thought_level"|"mode", value)
        Http->>SessActor: dispatch(SetConfigOption)
        SessActor->>Acp: session/set_config_option
        Acp-->>SessActor: 返回最新 configOptions（含联动更新后的 thought_level 可选项）
        SessActor->>Hub: broadcast(SessionConfigUpdated)
        Http-->>FE: 200 OK (config_options)
    else 变更启动级开关 (--sandbox / --dangerously-skip-permissions)
        FE->>Http: POST /api/v1/sessions/{id}/restart (sandbox, dangerously_skip_permissions)
        Http->>SessActor: dispatch(RestartProcess)
        alt run_state != Idle
            Http-->>FE: 409 Conflict
        else run_state == Idle
            SessActor->>SessActor: 关旧进程 -> 替换全新 (acp_tx, acp_rx) -> 新参数拉起 -> session/resume
            SessActor->>Hub: broadcast(SessionUpdated)
            Http-->>FE: 200 OK (SessionRuntimeView)
        end
    end
```

### T6. 只读 `!Shell` 执行、Swarm 实时推送与产物只读预览

```mermaid
sequenceDiagram
    participant FE as Web 前端
    participant Http as Axum Handler
    participant Guard as ShellGuard (白名单)
    participant Ext as AgyExtension (只读 ~/.gemini/)
    participant SessActor as SessionActor
    participant Hub as WsHub

    rect rgb(245, 250, 255)
        note over FE,Guard: 后端直连只读 !Shell
        FE->>Http: POST /api/v1/sessions/{id}/shell (command="!git status")
        Http->>Guard: 校验无危险元字符且命中只读白名单
        alt 校验拒绝
            Http-->>FE: 400 Bad Request (disallowed_shell_command)
        else 校验通过
            Http->>Http: 在会话 cwd 下带 15s 超时执行并截取输出
            Http-->>FE: 200 OK (exit_code, stdout, stderr, duration_ms，非0前端展示失败卡片)
        end
    end

    rect rgb(245, 255, 245)
        note over Ext,FE: Swarm 状态推送与产物文档只读预览
        Ext->>Ext: 2s 签名防抖检测到 .system_generated/swarm/* 变更
        Ext-->>SessActor: ExtensionEvent::MetadataUpdated (kind="swarm")
        SessActor->>Hub: broadcast(ExtensionMetadataUpdated)
        Hub-->>FE: 更新会话底部 Swarm 协作卡片

        FE->>Http: GET /api/v1/artifacts?path=...&session_id=...
        Http->>Ext: canonicalize + 白名单目录校验 (brain/ 或 session cwd)
        Http-->>FE: 200 OK (Markdown 原文) 或 403 Forbidden
    end
```

### T7. 会话管理、运维日志与 P4/P5 兼容占位

```mermaid
sequenceDiagram
    participant FE as Web 前端
    participant Http as Axum Handler
    participant DB as SQLite v3
    participant Hub as WsHub

    FE->>Http: PATCH /api/v1/sessions/{id} (title / pinned / auto_play / approval_sound)
    Http->>DB: 更新 sessions 偏好字段
    Http->>Hub: broadcast(SessionUpdated)
    Http-->>FE: 200 OK

    FE->>Http: PUT /api/v1/sessions/reorder (ordered_ids)
    Http->>DB: 批量更新 sort_order
    Http->>Hub: broadcast(SessionsReordered)
    Http-->>FE: 200 OK

    FE->>Http: GET /api/v1/settings & PATCH /api/v1/settings
    Http->>DB: 读写 settings 表并广播 SettingsUpdated
    Http-->>FE: 200 OK

    FE->>Http: GET /api/v1/tts/status & /api/v1/tts/voices & /api/v1/queue & /api/v1/quota
    Http-->>FE: 200 OK (P4/P5 兼容占位：{online:false} / [] / 兜底空态，绝不报 404/500)
```

---

## 7. P3 接口增量与前端同步改造清单

### 7.1 后端 P3 新增/升级端点

| 方法与路径 | 说明 |
| :--- | :--- |
| `GET /api/v1/snapshot` | 返回 `service_state`、`build_id`、`agy_version`、`sessions`、`turns`（默认 `limit=5` + `has_more`/`total`）、`approvals`、`settings`、`unread_errors` |
| `GET /api/v1/projects` | `agy-ext` 只读聚合项目分组与历史会话（含 `session/list` 补充） |
| `PATCH /api/v1/sessions/{id}` | 更新 `title`（置 `custom_title=1`）、`pinned`、`auto_play`、`approval_sound` |
| `PUT /api/v1/sessions/reorder` | 拖拽排序持久化 `sort_order` 并广播 `sessions_reordered` |
| `DELETE /api/v1/sessions/{id}` | 若活跃则先优雅关闭子进程，删除自有库记录（**绝不触碰 `~/.gemini/`**）并广播 `session_deleted` |
| `GET /api/v1/sessions/{id}/turns` | 升级返回 `{ "turns": [...], "has_more": bool, "total": i64 }`，默认 `limit=5` |
| `POST /api/v1/sessions/{id}/upload-images` | 保存上传图片至 `<data_dir>/uploads/<id>/`，返回预览 URL 与 base64/元信息；轮次完成后自动清理 |
| `POST /api/v1/sessions/{id}/shell` | 后端直连只读 `!Shell` 执行（白名单守卫，15s 超时；非 0 退出码返回 `200` 供前端渲染失败卡片） |
| `GET /api/v1/artifacts` / `GET /api/v1/media/image` | 白名单路径校验后只读返回 Markdown 文档与图片 |
| `GET/PATCH /api/v1/settings`、`GET/DELETE /api/v1/errors`、`POST /api/v1/errors/ack`、`GET /api/v1/logs/tail` | 全局设置、`service_logs`（支持按 `level` 筛选与错误未读计数）与实时日志尾读 |
| `GET /api/v1/tts/status`、`GET /api/v1/tts/voices`、`GET /api/v1/queue`、`GET /api/v1/quota` | P4/P5 轻量兼容占位，返回 `200 OK` 离线/空态，确保前端零报错 |

### 7.2 前端核心同步改造清单（`frontend/src/`）

| 文件 | 改造要点 |
| :--- | :--- |
| `types.ts` | 对齐 `SessionRuntimeView`、`StoredTurn`、`PendingApprovalRecord`（含 `request_id: string \| number`）、`ConfigOption`、`AvailableCommand`、`ShellResult`；移除 Kitty 专属字段（`kitty_window_id` 等）。 |
| `api/client.ts` | 1. 对接 P2/P3 REST 端点；<br/>2. 按 4.4 节实现分级超时（常规 `20s`、`/open` `95s`、`/restart`/`/history`/`/close` `45s`、`/shell`/`/upload-images` `25s`），超时抛出带 `code: 'TIMEOUT'` 的标准错误。 |
| `stores/remoteStore.ts` | 1. **统一错误处理 `reportError(source, error)`**：弹出标准顶部错误提示并写入前端错误列表递增未读角标；超时或写操作异常时保留输入框草稿并触发轻量 `syncSnapshot()` 对账；<br/>2. 消费新 WS 事件（含 `session_deleted` 自动移除标签并提示）；<br/>3. 首屏加载 5 轮 + 触顶每次拉 1 轮（`before_turn_index`）；<br/>4. 审批按 `(session_id, request_id)` 队列逐条管理（贴合 S15 串行下发并兼容并发多条）；<br/>5. 维护会话重启过渡态（`restartingSessionIds`）；移除 Kitty 未提交草稿 409、`/undo` 恢复锁与终端聚焦逻辑。 |
| `components/NewSessionModal.vue` | 接入 `/api/v1/projects`，新增 `--sandbox` 与 `--dangerously-skip-permissions`（红色风险提示）开关；**拉起失败时保持弹窗不关闭、保留用户输入参数、解除 loading 并走统一错误提示**，不产生无效会话标签。 |
| `components/MessageComposer.vue` | 1. 斜杠命令弹出菜单改由 `available_commands` 动态渲染（移除硬编码 `/help`/`/usage`/`/undo`）；<br/>2. 底部集成「模式 + 模型 + 思考深度（`thought_level` 随模型动态联动）」选择器与上下文窗口用量（`used / size`）；<br/>3. 识别 `!` 前缀调用 `/api/v1/sessions/{id}/shell`；<br/>4. 提供 `Idle` 态平滑重启入口（重启中显示「重启中…」禁用发送）；会话进入 `Faulted` 时禁用发送框并展示「重新连接会话」按钮触发 `POST /sessions/open` 自动恢复。 |
| `components/MessageFeed.vue` | 适配 `StoredTurn`（思考、正文、工具调用状态、执行计划 `plan_steps`、触顶加载 1 轮锚点保持）；**只读 `!Shell` 返回非 0 退出码时新增失败命令卡片并完整展示 `stdout` + `stderr`**；移除 `/undo` 交互卡片。 |
| `components/ApprovalModal.vue` | 对接审批队列逐条处理（多条时显示进度如 `1 / 2`，答完第 1 条原地切换第 2 条），提交时携带原始 `request_id` 与 `option_id`，遇到 `409` 自动刷新。 |
| `components/SessionSidebar.vue` & `TopBar.vue` | 移除 Kitty 终端在线/聚焦按钮，保留置顶/拖拽排序/重命名/关闭会话、2/3 列分屏、`Draining` 横幅、`Faulted` 红色故障灯与 `agy_version` 展示；TTS 开关检测 `online: false` 自然保持关闭不报错。 |

---

## 8. 三层全自动测试与项目内浏览器隔离规范

### 8.1 L1：Rust 后端自动化测试（`cargo test --workspace`）
新增 `backend/crates/remote-server/tests/p3_ext_and_api.rs`，全部测试目录隔离在项目内 `.tmp/p3-test-<uuid>/`：
- **P3-U1（`agy-ext` 只读红线）**：在 `.tmp/` 构造模拟 `~/.gemini/`（含 WAL 模式 `conversation_summaries.db`、将源目录权限设为 `0o555` 只读），断言查询成功且源目录无任何新文件；校验 `artifacts` 路径穿越（`../`）返回 `403`；
- **P3-U2（Swarm 推送）**：修改模拟 `.system_generated/swarm/members.json`，验证 `AgyExtension` 触发 `ExtensionEvent` 并经 `WsHub` 广播；
- **P3-U3（只读 `!Shell` 守卫与非 0 退出码）**：`!ls`、`!git status` 返回 `200` 与 `exit_code == 0`；执行返回非 0 且同时输出 `stdout` + `stderr` 的只读命令返回 `200` 且完整保留 `exit_code` / `stdout` / `stderr`；`!ls; rm -rf x`、`!echo a > b`、`!rm foo` 一律返回 `400`；
- **P3-U4（全量 Web 核心接口）**：覆盖 `/snapshot`、`PATCH/PUT/DELETE /sessions`、`GET /turns` 5 轮 + `limit=1` 逐条向前分页、`upload-images` + 轮次完成自动删除文件、`/settings`/`/errors`/`/logs/tail`，以及 `/tts/status` `/tts/voices` `/queue` `/quota` 全部返回 `200` 零报错；
- **P3-U5（日志异步入库与定容自动清理）**：配置小阈值（如 `max_log_rows = 100` / `max_log_bytes = 8 KiB`），持续写入 `info`/`warn`/`error` 日志，断言正确入库 `service_logs`、触发清理后行数/体积回落至上限以下且保留最新记录、未读数仅统计 `warn`/`error`、旧磁盘日志文件按策略清理；
- **P3-U6（被删会话 `-32002` 与 30 秒 `mtime` 轮询协程清理）**：1) Mock 返回 `-32002` 时自动删除自有库会话并返回 `404` + 广播 `session_deleted`；2) 修改模拟 `conversation_summaries.db` 删除某历史 ID 后，专用轮询协程（测试注入短周期如 `100ms`）自动检测到 `mtime` 变化并清理自有库失效会话、广播 `session_deleted`；
- **P3-U7（拉起失败、拉起超时与 ACP 控制面超时）**：1) 不存在的 `program` / 非法 `cwd` 返回明确错误；2) Mock ACP 在 `initialize` / `set_config_option` 故意休眠触发短超时（如 `300ms`），断言返回 `AcpError::Timeout`、`pending` 表无残留、无响应子进程被回收。

### 8.2 L2：前端类型检查与生产构建
- `npm --prefix frontend run build`：`vue-tsc --noEmit` 与 `vite build` 零错误。

### 8.3 L3：项目内隔离的无头浏览器（Playwright）全自动 E2E
- **严格隔离规范（禁止污染外部环境）**：
  1. 依赖仅安装至 `frontend/package.json` 的 `devDependencies`（`@playwright/test`），不全局安装；
  2. 浏览器二进制安装与运行**强制指定项目内路径**：
     ```bash
     PLAYWRIGHT_BROWSERS_PATH=../.cache/ms-playwright npx --prefix frontend playwright install chromium
     ```
  3. 测试脚本 `frontend/e2e/p3.spec.ts` 启动无头 Chromium 时不挂载任何宿主机用户 Profile，临时工作目录/测试 DB/Mock 脚本/trace 全部位于项目根 `.tmp/pw-<uuid>/` 并在 `afterAll` 自动删除；
  4. 后端由测试脚本自动以随机空闲端口拉起编译产物 `remote-server`（托管 `frontend/dist`），结束后发送 `SIGINT` 验证优雅退出码为 `0`。
- **L3 必过全自动浏览器场景**：
  1. **常规主链路全自动回归（Mock ACP 驱动，秒级）**：
     - 首页加载断言 `console.error == 0`、无非预期 HTTP 4xx/5xx；
     - 打开新建弹窗 → 创建会话 → 发送消息验证流式思考/正文/计划卡片渲染；
     - 触发连续 2 条权限审批 → 弹窗逐条处理验证关闭与工具完成；
     - 切换模式、模型与联动思考深度（`thought_level`）；
     - 发送只读 `!pwd`（成功卡片）与返回非 0 且含 `stdout` + `stderr` 的只读命令（**验证新增失败命令卡片并完整展示退出码、`stdout` 与 `stderr`**）；
     - 加载含 7 轮历史的会话 → 断言首屏仅渲染最新 5 轮 → 滚动触顶断言每次增量拉取 1 轮；
     - 关闭会话并触发服务优雅停机。
  2. **异常、弱网与超时全自动回归（Mock ACP + Playwright 路由拦截 / 网络模拟）**：
     - **拉起进程失败**：新建弹窗填非法 `cwd` 提交 → 断言弹窗未关闭、弹出标准错误提示、错误列表未读数 +1、无无效会话标签；
     - **平滑重启失败与自动恢复**：触发 `/restart` 失败 → 断言会话变红 `Faulted`、错误列表记录失败、点击「重新连接会话」自动恢复 `Idle`；
     - **弱网请求超时**：通过 `page.route` 模拟接口超时 → 断言弹出标准超时提示、写入错误列表、**输入框草稿完整保留不清空**；
     - **WS 断网重连**：模拟网络离线再恢复 → 断言自动重连并触发 `/snapshot` 对账恢复正常。
  3. **真机全自动回归（真实 `agy acp --stdio` 驱动，可选标记运行）**：
     - 在 `.tmp/pw-real-<uuid>/` 隔离目录拉起真实 `agy` 后端，浏览器自动跑完 1 轮无害多轮对话 + 审批 + 断言零前端错误。

---

## 9. P3 最终验收标准

1. Rust 全量 `.rs` 保持 2 空格缩进（禁止 `cargo fmt` 重排），`cargo check`、`cargo clippy -- -D warnings` 零错误零警告；
2. `cargo test --manifest-path backend/Cargo.toml --workspace` 全量通过（P1 T1–T11 + P2 U1–U10 + P3 U1–U7）；
3. `npm --prefix frontend run build` 零错误；
4. 项目内隔离的 Playwright 全自动浏览器 E2E 全部通过（含主链路 + 异常/弱网/超时/命令失败卡片场景；浏览器二进制仅存在于 `.cache/ms-playwright/`，`.tmp/` 测试结束无残留，`~/.cache/` 与 `~/.gemini/` 零写入）；
5. 手动执行 `cargo run --manifest-path backend/Cargo.toml --bin remote-server` 后浏览器访问全链路无报错。
