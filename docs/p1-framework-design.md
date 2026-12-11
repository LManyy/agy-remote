# P1 后端基础框架设计文档（Rust + ACP）

> 本文档为 `agy-remote` 后端重构第一阶段（P1）的唯一实现依据。实现方需严格按本文档的目录结构、类型命名、状态机边界、流程时序、编码规范与验收测试完成交付，不擅自扩展 P2 业务细节。

---

## 1. 目标与边界

### 1.1 P1 实现范围（In-Scope）
1. **Rust Workspace 工程骨架**：基于 Rust Edition 2024 建立 3-crate Workspace（`acp-core`、`agy-ext`、`remote-server`），强制隔离标准 ACP 核心层与 `agy` 扩展层。
2. **程序启动流程**：CLI 参数解析、配置文件与环境变量加载、结构化日志与文件轮转、SQLite WAL 初始化与迁移框架、信号监听（`SIGTERM`/`SIGINT`）与全局 `CancellationToken`。
3. **HTTP / WebSocket 基础服务与状态机**：
   - IP/CIDR 白名单与受信任反代安全中间件；
   - 服务级状态机（`ServiceState`）与会话级状态机（`SessionRunState`）；
   - 基础 HTTP 路由（`/api/v1/health`、`/api/v1/sessions`）与 `/ws` 连接中心（心跳、广播、慢客户端隔离）。
4. **会话主循环（Per-Session Actor）与路由分发**：
   - `SessionManager` 路由表分发（`Arc` 依赖注入，禁止全局 `static` 单例）；
   - 每活跃会话独立 `SessionActor` 循环，统一消费「前端请求、ACP 事件、扩展层消息、停机信号」；
   - 读写分离：写路径走 Actor 串行 + 广播，读路径由 HTTP 层直读 SQLite 与 `watch` 只读快照。
5. **优雅退出与子进程管理**：
   - `Draining` 停机三阶段：拒绝新任务 → 等待活跃 Agent 任务自然完成 → 总超时兜底清理；
   - 子进程生命周期状态推送（`ProcessState`）与阶梯回收（`cancel` → `stdin` EOF → `SIGTERM` → `SIGKILL` + `wait`），叠加 `kill_on_drop(true)` 与 Linux `PR_SET_PDEATHSIG` 兜底。
6. **前端同步适配（P1 最小变更）**：
   - 同步对接 `GET /api/v1/health` 的 `service_state` 字段与 WS `service_state_changed` 事件；
   - `Draining` 期间保持 WS 连接并继续更新活跃会话进度与审批交互，同时禁用新建会话与新任务发送、展示停机收尾提示横幅并正确处理 `503 service_draining`。

### 1.2 非 P1 范围（Out-of-Scope）
- 具体 `agy acp --stdio` 业务协议字段编解码（需在真实采样后于 P2 填充，P1 仅提供标准 JSON-RPC 帧/通道抽象与通用子进程管理骨架）；
- 完整业务数据库表（消息卡片、审批详情、TTS 队列等留待 P2 领域模型确定，P1 仅建 `schema_migrations` 与 `settings` 最小骨架表）；
- `~/.gemini/` 具体解析逻辑（Swarm、历史记录、产物、配额仅在 `agy-ext` 定义 Trait 与 `NoopExtension` 占位，严禁写入 `~/.gemini/`）；
- TTS 代理、Google 翻译、`!Shell` 执行器及 P2 级前端页面重构（如动态斜杠命令菜单、移除 Kitty 专属旧字段、思考深度与上下文用量展示）。

---

## 2. 强制编码与工程规范

实现方必须严格遵守以下规范：

1. **边界注释**：为关键模块、结构体、状态边界与非显而易见的约束添加简洁中文注释；假设读者具备 Rust 基础，不写逐行冗余注释。
2. **链式调用风格**：链式调用达到 **3 个及以上节点** 时必须自动跨行书写，例如：
   ```rust
   let active_ids: Vec<String> = entries
       .iter()
       .filter(|entry| entry.is_active())
       .map(|entry| entry.id.clone())
       .collect();
   ```
3. **状态定义注释**：所有状态枚举（`enum`）及其**每一个变体**必须带有 `///` 文档注释，说明进入条件或语义边界。
4. **入口单行注释分隔**：所有消息处理、Event 分发、请求入口（包括 `tokio::select!` 分支与 `match` 路由入口）必须使用统一格式的单行注释分隔：
   ```rust
   // --- 前端请求入口 ---
   // --- ACP 协议事件入口 ---
   // --- 扩展层消息入口 ---
   // --- 优雅退出信号入口 ---
   ```
5. **命名与用词规范**：仅使用正式、准确的技术词汇（如 `filter`、`normalize`、`finalize`、`terminate`、`conflict`、`detached`、`stale`），禁止在代码标识符、注释、日志中使用非正式口语或临时调试词。
6. **路径与安全红线**：
   - 运行时数据统一存于数据根目录（默认 `~/.local/share/agy-remote/`，可通过 `AGY_REMOTE_DATA_DIR` 或 `--data-dir` 覆盖）；
   - 测试临时文件禁止默认写入 `/tmp/`，统一使用项目内 `.tmp/` 子目录；
   - 严禁向 `~/.gemini/` 执行任何写入操作。

---

## 3. 工程结构与依赖清单

### 3.1 目录布局

```text
backend/
├── Cargo.toml                          # Workspace 根配置 (edition = "2024")
└── crates/
    ├── acp-core/                       # 标准 ACP 协议与子进程传输层（零 agy 专属依赖）
    │   ├── Cargo.toml
    │   └── src/
    │       ├── lib.rs
    │       ├── error.rs                # AcpError 强类型错误定义
    │       ├── event.rs                # AcpEvent / ProcessState / ProcessEvent
    │       ├── protocol.rs             # JsonRpcId / JsonRpcFrame 基础帧定义
    │       └── process.rs              # ManagedProcess 子进程生命周期管理、状态推送与阶梯回收
    │
    ├── agy-ext/                        # agy 专属扩展抽象层（P1 仅提供 Trait 与 Noop 占位）
    │   ├── Cargo.toml
    │   └── src/
    │       ├── lib.rs                  # AgentExtension trait / ExtensionEvent / NoopExtension
    │       └── error.rs                # ExtensionError
    │
    └── remote-server/                  # 主服务二进制 crate
        ├── Cargo.toml
        └── src/
            ├── main.rs                 # 启动装配、信号处理与优雅退出编排
            ├── config.rs               # CliArgs / AppConfig / 环境变量覆盖
            ├── logging.rs              # tracing 控制台 + 文件轮转初始化
            ├── state.rs                # ServiceState / AppState (Arc 注入)
            ├── storage.rs              # Storage (SQLite WAL + schema_migrations)
            ├── security.rs             # IP/CIDR 白名单与 trusted_proxies 中间件
            ├── ws.rs                   # WsHub / WsClient / 心跳与慢客户端隔离
            ├── session/
            │   ├── mod.rs
            │   ├── state.rs            # SessionRunState / SessionRuntimeView / 状态转移校验
            │   ├── command.rs          # SessionCommand 与响应通道定义
            │   ├── actor.rs            # SessionActor 独立主循环 (select! 四源汇聚)
            │   └── manager.rs          # SessionManager 路由表与优雅停机协调
            └── routes/
                ├── mod.rs              # Router 组装与 Draining 准入拦截
                ├── health.rs           # GET /api/v1/health
                ├── sessions.rs         # GET /api/v1/sessions (直读快照)
                └── ws.rs               # GET /ws 升级入口
```

### 3.2 Workspace 依赖选型

在 `backend/Cargo.toml` 中通过 `[workspace.dependencies]` 统一管理版本：

| Crate | 启用 Features | 使用方 | 用途 |
| :--- | :--- | :--- | :--- |
| `tokio` | `rt-multi-thread`, `macros`, `process`, `io-util`, `sync`, `time`, `signal`, `fs` | 全部 crate | 异步运行时、子进程管道、通道与定时超时 |
| `tokio-util` | `rt` | `acp-core`, `remote-server` | `CancellationToken` 优雅停机广播 |
| `axum` | `ws`, `macros` | `remote-server` | HTTP 服务与 WebSocket 端点 |
| `tower` | `util` | `remote-server` | 中间件组合与路由测试（`oneshot`） |
| `tower-http` | `fs`, `trace`, `limit` | `remote-server` | `frontend/dist` 静态资源托管与请求体限流 |
| `serde` | `derive` | 全部 crate | 序列化与反序列化 |
| `serde_json` | 默认 | 全部 crate | JSON-RPC、配置、API 与 WS 载荷 |
| `rusqlite` | `bundled` | `remote-server` | 自有 SQLite WAL 数据库（内置 libsqlite3） |
| `tracing` | 默认 | 全部 crate | 结构化日志与 span |
| `tracing-subscriber` | `env-filter`, `fmt` | `remote-server` | 日志过滤与格式化输出 |
| `tracing-appender` | 默认 | `remote-server` | 日志按日轮转写入 `<data_dir>/logs/` |
| `thiserror` | 默认 | 全部 crate | 库层强类型错误定义 |
| `anyhow` | 默认 | `remote-server` | 入口与装配层错误传播 |
| `ipnet` | 默认 | `remote-server` | CIDR 网段解析与匹配 |
| `clap` | `derive` | `remote-server` | CLI 启动参数解析 |
| `chrono` | `serde` | `remote-server` | RFC3339 时间戳 |
| `uuid` | `v4`, `serde` | `remote-server` | 会话与连接唯一标识 |
| `futures-util` | 默认 | `remote-server` | WebSocket 流拆分（`split`） |
| `libc` | 默认 | `acp-core` | Linux `prctl(PR_SET_PDEATHSIG, SIGTERM)` 与 `kill` 信号 |

---

## 4. 核心类图与模块关系

```mermaid
classDiagram
    class AppConfig {
        +String host
        +u16 port
        +PathBuf data_dir
        +PathBuf static_dir
        +Vec~IpNet~ allowed_ips
        +Vec~IpNet~ trusted_proxies
        +u64 shutdown_timeout_secs
        +u64 process_stop_grace_secs
        +load(cli: &CliArgs) Result~AppConfig~
    }

    class ServiceState {
        <<enumeration>>
        Starting
        Running
        Draining
        Stopped
        +can_transition_to(next: ServiceState) bool
    }

    class AppState {
        +Arc~AppConfig~ config
        +Arc~Storage~ storage
        +Arc~WsHub~ ws_hub
        +Arc~SessionManager~ sessions
        +Arc~dyn AgentExtension~ extension
        +watch::Sender~ServiceState~ service_state_tx
        +watch::Receiver~ServiceState~ service_state_rx
        +CancellationToken shutdown_token
        +String build_id
        +service_state() ServiceState
        +transition_service_state(next: ServiceState) Result~()~
    }

    class Storage {
        -PathBuf db_path
        +open(db_path: PathBuf) Result~Storage~
        +migrate() Result~()~
        +get_setting(key: &str) Result~Option~String~~
        +set_setting(key: &str, value: &str) Result~()~
        +health_check() Result~()~
    }

    class WsHub {
        -broadcast::Sender~WsEnvelope~ tx
        +new(capacity: usize) WsHub
        +subscribe() broadcast::Receiver~WsEnvelope~
        +broadcast(event: WsEvent) usize
        +subscriber_count() usize
    }

    class SessionManager {
        -RwLock~HashMap~String, SessionEntry~~ routes
        -Arc~Storage~ storage
        -Arc~WsHub~ ws_hub
        -Arc~dyn AgentExtension~ extension
        +register_session(id: String, entry: SessionEntry) Result~()~
        +remove_session(id: &str) Option~SessionEntry~
        +dispatch(id: &str, cmd: SessionCommand) Result~()~
        +list_runtime_views() Vec~SessionRuntimeView~
        +active_count() usize
        +drain_all(timeout: Duration) DrainReport
    }

    class SessionEntry {
        +mpsc::Sender~SessionCommand~ cmd_tx
        +watch::Receiver~SessionRuntimeView~ state_rx
        +CancellationToken session_token
        +JoinHandle~()~ join_handle
    }

    class SessionRunState {
        <<enumeration>>
        Initializing
        Idle
        Running
        WaitingApproval
        Closing
        Faulted
        +can_transition_to(next: SessionRunState) bool
    }

    class SessionRuntimeView {
        +String session_id
        +SessionRunState run_state
        +ProcessState process_state
        +usize active_tasks
        +String updated_at
    }

    class SessionActor {
        -String session_id
        -SessionRunState run_state
        -usize active_tasks
        -mpsc::Receiver~SessionCommand~ cmd_rx
        -mpsc::Receiver~AcpEvent~ acp_rx
        -mpsc::Receiver~ExtensionEvent~ ext_rx
        -watch::Sender~SessionRuntimeView~ state_tx
        -Arc~WsHub~ ws_hub
        -Option~ManagedProcess~ process
        -CancellationToken shutdown_token
        +run(self)
        -handle_command(cmd: SessionCommand)
        -handle_acp_event(event: AcpEvent)
        -handle_extension_event(event: ExtensionEvent)
        -begin_draining()
    }

    class ProcessState {
        <<enumeration>>
        Spawning
        Ready
        Busy
        Stopping
        Exited
    }

    class ManagedProcess {
        -Child child
        -Option~ChildStdin~ stdin
        -watch::Sender~ProcessState~ state_tx
        -watch::Receiver~ProcessState~ state_rx
        +spawn(spec: ProcessSpec) Result~ManagedProcess~
        +state() ProcessState
        +subscribe_state() watch::Receiver~ProcessState~
        +graceful_terminate(grace: Duration) ProcessExitReport
    }

    class AgentExtension {
        <<interface>>
        +name() &str
        +subscribe_session(session_id: &str) mpsc::Receiver~ExtensionEvent~
    }

    AppState --> AppConfig
    AppState --> Storage
    AppState --> WsHub
    AppState --> SessionManager
    AppState --> AgentExtension
    AppState --> ServiceState
    SessionManager "1" o-- "*" SessionEntry : routes
    SessionEntry --> SessionRuntimeView : watch
    SessionEntry ..> SessionActor : mpsc cmd_tx
    SessionActor --> SessionRunState
    SessionActor --> ManagedProcess
    SessionActor --> WsHub : broadcast
    ManagedProcess --> ProcessState
```

> **标准并发原语类型约定**（均直接使用官方 Crate 类型，不自定义封装）：
> - `CancellationToken`：`tokio_util::sync::CancellationToken`（内部自带 `Arc` 与父子树结构，直接 `.clone()` / `.child_token()` 共享，无需外包 `Arc`）；
> - `mpsc::*`、`watch::*`、`broadcast::*`、`oneshot::*`、`RwLock`：`tokio::sync::*`。

---

## 5. 核心状态机与数据结构定义

### 5.1 服务生命周期状态机（`ServiceState`）

```mermaid
stateDiagram-v2
    [*] --> Starting: main 启动
    Starting --> Running: 配置/日志/DB/端口绑定完成
    Starting --> Stopped: 初始化失败 (fail-fast)
    Running --> Draining: 收到 SIGTERM / SIGINT
    Draining --> Stopped: 所有活跃会话完成或总超时兜底清理完毕
    Stopped --> [*]
```

合法转移规则（必须在 `ServiceState::can_transition_to` 中显式校验）：
- `Starting` → `Running` | `Stopped`
- `Running` → `Draining`
- `Draining` → `Stopped`
- 其余转移一律视为非法，返回错误并记录 `warn!` 日志。

### 5.2 会话运行状态机（`SessionRunState`）

```mermaid
stateDiagram-v2
    [*] --> Initializing: 会话 Actor 启动
    Initializing --> Idle: 子进程就绪 (Ready)
    Initializing --> Faulted: 启动失败或异常退出
    Idle --> Running: 发起 Agent 任务 (active_tasks > 0)
    Idle --> Closing: 关闭会话或收到 Draining
    Running --> WaitingApproval: 收到 ACP 反向权限请求
    WaitingApproval --> Running: 权限请求已响应并继续执行
    Running --> Idle: 本轮 Agent 任务完成 (active_tasks == 0)
    Running --> Faulted: 子进程异常崩溃或协议错误
    Running --> Closing: 关闭会话或 Draining 总超时强制终止
    WaitingApproval --> Closing: 关闭会话或 Draining 总超时随会话中止
    Faulted --> Closing: 清理回收会话
    Closing --> [*]
```

> **审批生命周期边界**：Session 侧**不设独立审批超时定时器**。`WaitingApproval` 仅由外部事实驱动退出（前端提交审批响应、用户主动取消/关闭会话、ACP 侧返回取消/错误或进程退出，或在服务 `Draining` 到达总超时后随会话一并中止）。

### 5.3 关键枚举与通道类型约定

1. **进程状态（`acp_core::event::ProcessState`）**：
   - `Spawning`：子进程已创建，正在等待管道初始化；
   - `Ready`：子进程已就绪，可接收标准协议请求；
   - `Busy`：子进程存在未完成的 Agent 执行任务；
   - `Stopping`：已触发关闭流程（等待自然收尾或正在执行阶梯终止）；
   - `Exited { code: Option<i32> }`：子进程已退出并被 `wait()` 回收。

2. **ACP 事件（`acp_core::event::AcpEvent`，P1 最小集合）**：
   - `ProcessStateChanged(ProcessState)`：子进程状态推送事件；
   - `TaskStarted { task_id: String }`：Agent 内部任务开始；
   - `TaskCompleted { task_id: String }`：Agent 内部任务完成（驱动 `active_tasks` 递减并在 `Draining` 下触发收尾）；
   - `ApprovalRequested { request_id: String }`：收到反向审批请求；
   - `ApprovalResolved { request_id: String }`：审批请求已完成；
   - `RawNotification { method: String, params: serde_json::Value }`：标准 JSON-RPC 通知透传（留供 P2 精细解析）；
   - `ProtocolError { message: String }`：传输或帧解析异常。

3. **扩展层事件（`agy_ext::ExtensionEvent`，P1 最小集合）**：
   - `MetadataUpdated { session_id: String, kind: String, payload: serde_json::Value }`：扩展层只读元数据更新通知（如后续的 Swarm、配额、产物）。

4. **前端命令（`remote_server::session::command::SessionCommand`，P1 最小集合）**：
   - `Ping { reply: oneshot::Sender<SessionRuntimeView> }`：强一致探活与状态确认；
   - `SubmitTask { task_id: String, payload: serde_json::Value, reply: oneshot::Sender<Result<(), String>> }`：提交任务（`Draining`/`Closing` 态直接拒绝）；
   - `CancelActive { reply: oneshot::Sender<Result<(), String>> }`：取消当前活跃任务；
   - `Close { reply: oneshot::Sender<()> }`：主动关闭会话并回收子进程。

---

## 6. 程序启动与初始化流程

```mermaid
flowchart TD
    A["1. 解析 CLI 参数 (clap)<br/>--host / --port / --config / --data-dir"] --> B["2. 加载配置 (AppConfig::load)<br/>默认值 -> config.json -> 环境变量覆盖 -> CLI 覆盖"]
    B -->|JSON 语法错误或非法 CIDR| Fail["输出 stderr 错误并立即退出 (非 0)"]
    B -->|成功| C["3. 初始化 tracing 日志<br/>控制台 + <data_dir>/logs/agy-remote.log 按日轮转"]
    C --> D["4. 初始化数据目录与 SQLite (Storage::open + migrate)<br/>开启 WAL / foreign_keys=ON / busy_timeout=5000"]
    D -->|目录不可写或迁移失败| Fail
    D -->|成功| E["5. 初始化全局 CancellationToken 与信号监听<br/>绑定 SIGTERM + SIGINT"]
    E --> F["6. 装配 AppState (Arc 注入)<br/>WsHub + NoopExtension + SessionManager + ServiceState::Starting"]
    F --> G["7. 构建 Axum Router<br/>安全白名单中间件 -> Draining 准入层 -> API/WS -> 静态资源"]
    G --> H["8. 绑定 TcpListener (host:port)"]
    H -->|端口占用| Fail
    H -->|成功| I["9. ServiceState: Starting -> Running<br/>启动 axum::serve + graceful_shutdown"]
```

### 6.1 配置项与优先级

优先级（高 → 低）：**CLI 参数 > 环境变量 > `<data_dir>/config.json` > 默认值**。

| 配置字段 | 环境变量 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- |
| `host` | `AGY_REMOTE_HOST` | `"0.0.0.0"` | HTTP 监听地址 |
| `port` | `AGY_REMOTE_PORT` | `18765` | HTTP 监听端口 |
| `data_dir` | `AGY_REMOTE_DATA_DIR` | `~/.local/share/agy-remote` | 运行时数据根目录（DB/日志/配置） |
| `static_dir` | `AGY_REMOTE_STATIC_DIR` | `frontend/dist` | 前端静态资源目录（不存在时跳过挂载并记录 `info!`） |
| `allowed_ips` | `AGY_REMOTE_ALLOWED_IPS` | `["192.168.2.2/32", "192.168.2.3/32"]` | 允许访问控制面的 IP/CIDR 列表（不默认信任 `127.0.0.1`） |
| `trusted_proxies` | `AGY_REMOTE_TRUSTED_PROXIES` | `[]` | 受信任反代 IP/CIDR 列表，命中时才采信 `X-Forwarded-For` |
| `shutdown_timeout_secs` | `AGY_REMOTE_SHUTDOWN_TIMEOUT` | `25` | 优雅退出总超时秒数（必须小于 `systemd` `TimeoutStopSec=35`） |
| `process_stop_grace_secs` | `AGY_REMOTE_PROCESS_GRACE` | `3` | 子进程每阶段（EOF / SIGTERM）等待优雅退出的宽限秒数 |

> 配置缺失（`config.json` 不存在）时使用默认值并继续启动；`config.json` 存在但 JSON 损坏或 CIDR 非法时必须**快速失败（fail-fast）**。

### 6.2 SQLite P1 基础 Schema

数据库路径：`<data_dir>/agy_remote.db`。启动时执行：
- `PRAGMA journal_mode = WAL;`
- `PRAGMA foreign_keys = ON;`
- `PRAGMA busy_timeout = 5000;`

P1 建表（幂等迁移）：
```sql
CREATE TABLE IF NOT EXISTS schema_migrations (
    version INTEGER PRIMARY KEY,
    applied_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS settings (
    key TEXT PRIMARY KEY,
    value_json TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
```

---

## 7. 核心业务时序图

### 7.1 请求路由分发、读写分离与状态广播时序

```mermaid
sequenceDiagram
    participant Client as Web / Android 客户端
    participant Sec as SecurityMiddleware
    participant Http as Axum Handler
    participant SM as SessionManager (路由表)
    participant SessActor as SessionActor (单会话主循环)
    participant Hub as WsHub
    participant DB as SQLite (WAL)

    rect rgb(240, 248, 255)
        note over Client,DB: 读路径（HTTP 直读，零等待不进 Actor 队列）
        Client->>Sec: GET /api/v1/sessions
        Sec->>Http: 放行（IP 命中白名单）
        Http->>SM: list_runtime_views()
        SM->>SM: 遍历 routes 调用 state_rx.borrow().clone()
        SM-->>Http: 返回全部活跃会话实时快照
        Http-->>Client: 200 OK (JSON)
    end

    rect rgb(245, 255, 245)
        note over Client,DB: 写路径（路由分发 -> Actor 串行执行 -> 刷新快照与广播）
        Client->>Sec: 发起写操作 (如 SubmitTask / Cancel)
        Sec->>Http: 放行且 ServiceState == Running
        Http->>SM: dispatch(session_id, cmd + oneshot)
        SM->>SessActor: cmd_tx.send(cmd)（查表后立即释放路由表锁）
        SessActor->>SessActor: select! 消费 cmd，校验 SessionRunState 流转
        SessActor->>DB: 写入持久化状态（如需）
        SessActor->>SessActor: state_tx.send_replace(new_view) 刷新只读快照
        SessActor->>Hub: ws_hub.broadcast(WsEvent::SessionUpdated)
        Hub-->>Client: WS 推送增量状态事件
        SessActor-->>Http: oneshot 返回执行结果
        Http-->>Client: 200 OK
    end
```

### 7.2 优雅退出与子进程超时兜底清理时序

```mermaid
sequenceDiagram
    participant OS as OS / systemd
    participant Main as main.rs (退出协调器)
    participant State as AppState (ServiceState)
    participant Hub as WsHub
    participant SM as SessionManager
    participant SessActor as SessionActor (活跃/空闲)
    participant Proc as ManagedProcess (子进程)

    OS->>Main: SIGTERM / SIGINT
    Main->>State: transition_service_state(Draining)
    Main->>Hub: broadcast(ServiceStateChanged(Draining))
    note over State: 新建会话/新任务请求开始返回 503，已有审批与读接口保持可用

    Main->>SM: drain_all(shutdown_timeout = 25s)
    SM->>SessActor: 触发各会话 shutdown_token

    par 空闲会话 (active_tasks == 0)
        SessActor->>Proc: graceful_terminate(grace = 3s)
        Proc->>Proc: 关闭 stdin (EOF) -> 等待退出 -> 超时发 SIGTERM -> 超时发 SIGKILL + wait()
        Proc-->>SessActor: ProcessState::Exited
        SessActor->>SM: 任务结束，退出循环
    and 活跃会话 (active_tasks > 0)
        SessActor->>SessActor: 保持主循环，继续消费 ACP 事件与前端审批
        alt 总超时前 Agent 任务自然完成 (active_tasks == 0)
            SessActor->>Proc: graceful_terminate(grace = 3s)
            Proc-->>SessActor: ProcessState::Exited
            SessActor->>SM: 优雅收尾完成，退出循环
        else 到达总超时兜底 (shutdown_timeout)
            SessActor->>Proc: 发送 cancel 通知 -> 关闭 stdin (EOF) -> SIGTERM -> SIGKILL + wait()
            Proc-->>SessActor: ProcessState::Exited
            SessActor->>SM: 超时强制回收完成，退出循环
        end
    end

    SM-->>Main: 返回 DrainReport (graceful_count, forced_count)
    Main->>State: transition_service_state(Stopped)
    Main->>Main: 刷新日志缓冲并退出进程 (exit 0)
```

---

## 8. HTTP、WebSocket 与子进程管理细节

### 8.1 安全中间件与路由契约
1. **IP 白名单中间件（`security.rs`）**：
   - 路径为 `/api/v1/health` 且直连来源为回环地址（`127.0.0.1` / `::1` / IPv4-mapped `::ffff:127.0.0.1`）时直接放行；
   - 其他请求：若直连来源 IP 命中 `trusted_proxies`，则取 `X-Forwarded-For` 中最左侧有效客户端 IP，否则取直连来源 IP；
   - 校验客户端 IP 是否命中 `allowed_ips`，未命中返回 `403 Forbidden`（JSON 错误体 `{ "error": "forbidden" }`）。
2. **`Draining` 态准入策略**：
   - `ServiceState::Draining` 期间，`GET /api/v1/health` 返回 `200 OK` 但 `service_state: "draining"`；
   - 发起新任务或新建会话的写接口检查 `service_state() != Running`，直接返回 `503 Service Unavailable`（`{ "error": "service_draining" }`）；
   - 已建立的 `/ws` 连接与活跃会话的审批/取消通道继续放行，直到停机完成。
3. **P1 基础端点**：
   - `GET /api/v1/health` → `{ "ok": true, "service_state": "running", "build_id": "...", "active_sessions": 0 }`
   - `GET /api/v1/sessions` → `{ "sessions": [SessionRuntimeView, ...] }`
   - `GET /ws` → 支持文本心跳 `"ping"` → 回复 `"pong"`；订阅 `WsHub` 广播；对 `broadcast::error::RecvError::Lagged(n)` 记录警告并跳过滞后帧，绝不阻塞发送端与其他客户端。

### 8.2 子进程管理关键边界（`acp-core::process`）
- 启动配置 `ProcessSpec` 包含：`program`、`args`、`cwd`、`env`、`stop_grace: Duration`。
- 创建子进程时必须同时配置：
  1. `.stdin(Stdio::piped())`、`.stdout(Stdio::piped())`、`.stderr(Stdio::piped())`；
  2. `.kill_on_drop(true)`；
  3. Linux 平台通过 `unsafe { cmd.pre_exec(...) }` 调用 `libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM)`，确保主进程异常被 `SIGKILL` 终止时内核自动清理子进程。
- `stderr` 由独立协程按行读取并写入 `tracing::warn!` 日志，防止管道缓冲区写满导致子进程死锁。
- 阶梯终止 `graceful_terminate(grace)` 严格按顺序执行，且每步之间基于子进程真实 `child.wait()` 唤醒（禁止无条件 `sleep`）：
  1. 置状态 `ProcessState::Stopping` 并通过 `state_tx.send_replace(...)` 推送；
  2. `drop(stdin)` 发送 EOF，在 `tokio::time::timeout(grace, child.wait())` 内等待退出；
  3. 超时仍未退出 → 发送 `SIGTERM`（`libc::kill(pid, SIGTERM)`），再次等待 `grace`；
  4. 仍未退出 → 调用 `child.kill().await`（`SIGKILL`）并 `child.wait().await` 彻底回收；
  5. 最终推送 `ProcessState::Exited { code }` 并返回 `ProcessExitReport`。

### 8.3 前端同步修改契约（P1）

P1 后端新增 `ServiceState` 与 `Draining` 停机准入机制，前端需同步完成以下最小适配（不改动 P2 业务流与 Kitty 遗留清理）：

| 文件 | 同步修改内容 |
| :--- | :--- |
| `frontend/src/types.ts` | 1. 新增 `ServiceState = 'starting' \| 'running' \| 'draining' \| 'stopped'`；<br/>2. `HealthResponse`（或健康检查类型）补充 `service_state?: ServiceState` 与 `active_sessions?: number`；<br/>3. 新增 WS 事件类型 `service_state_changed`（载荷 `{ service_state: ServiceState }`）。 |
| `frontend/src/stores/remoteStore.ts` | 1. 新增响应式状态 `serviceState`（默认 `'running'`）及只读派生 `isServiceDraining`；<br/>2. 在健康检查与 WS 重连对账中同步更新 `serviceState`；<br/>3. 监听 WS `service_state_changed` 事件实时切换 `serviceState`；`Draining` 期间**保持 WS 连接不断开**，继续正常处理 `session_updated`、流式进度与审批事件；<br/>4. 捕获后端 `503` 且错误码为 `service_draining` 时，置 `serviceState = 'draining'` 并提示用户「服务正在优雅退出，暂不可发起新任务」，**保留输入框草稿不清空**。 |
| `frontend/src/components/TopBar.vue` | 当 `isServiceDraining` 为 `true` 时，展示醒目的服务收尾状态横幅/提示（如「服务正在优雅退出，等待活跃任务完成…」），且禁用「新建会话」入口。 |
| `frontend/src/components/MessageComposer.vue` | 当 `isServiceDraining` 为 `true` 时，禁用发送按钮与回车提交（保持文本框可编辑草稿，同时保留「停止/取消当前任务」按钮可用）。 |
| `frontend/src/components/ApprovalModal.vue` | 确认 `Draining` 期间审批弹窗不受新任务禁发影响，用户仍可正常提交审批响应以促使活跃任务完成。 |

---

## 9. P1 验收标准与测试清单

交付 P1 时必须同时满足以下全部检查项：

### 9.1 静态与构建验收
1. `cargo check --workspace --all-targets` 零错误；
2. `cargo clippy --workspace --all-targets -- -D warnings` 零警告；
3. `npm --prefix frontend run build` TypeScript 类型检查与生产构建零报错；
4. 人工核对代码符合第 2 节全部编码规范（边界注释、3 节点链式跨行、状态变体注释、入口单行分隔注释、正式用词）。

### 9.2 自动化单元测试与集成测试（`cargo test --workspace`）
所有测试临时文件必须建在项目内 `.tmp/test-<uuid>/` 并在测试结束后清理，禁止写入 `/tmp/` 与 `~/.gemini/`：

| 编号 | 测试用例 | 验证要点 |
| :--- | :--- | :--- |
| **T1** | 配置加载与优先级测试 | 默认值生效、`config.json` 覆盖、环境变量覆盖、损坏 JSON / 非法 CIDR 触发 fail-fast |
| **T2** | 状态机流转测试 | `ServiceState` 与 `SessionRunState` 全部合法流转通过、非法流转被拒绝 |
| **T3** | SQLite 初始化与迁移测试 | 自动建库、开启 `WAL` 与 `foreign_keys`、`migrate()` 重复执行幂等、`settings` 读写正常 |
| **T4** | 安全中间件测试 | `/api/v1/health` 放行回环、非白名单 IP 返回 `403`、非受信任代理伪造 `XFF` 被忽略、受信任代理 `XFF` 正确放行 |
| **T5** | SessionActor 与路由分发测试 | 并发投递多条命令到同一会话严格按序执行；HTTP 读路径通过 `watch` 零阻塞获取最新快照；跨会话互不阻塞 |
| **T6** | WsHub 广播与慢客户端隔离测试 | 正常客户端收到广播与 `ping`/`pong` 心跳；慢客户端滞后触发 `Lagged` 不阻塞其他客户端 |
| **T7** | 优雅退出与子进程清理测试 | 1) 空闲子进程在 `Draining` 时立即关闭并回收；2) 活跃任务在总超时前自然完成后立即优雅收尾；3) 忽略 `SIGTERM` 的顽固测试子进程到达兜底超时后被 `SIGKILL` 彻底回收，无残留僵尸进程 |
