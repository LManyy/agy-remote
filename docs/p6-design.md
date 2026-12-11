# agy-remote P6 阶段详细设计文档：Codex ACP 接入与双 Agent 会话隔离

> **文档状态**　历史方案迁移稿。仅阶段安排及同项目内分目录独立实现两种 Agent 的方向已确认。以下全部实现细节、限制、默认值、验收与批次均为待重新确认的候选方案，不构成执行授权。请先阅读 [P6 评估报告](p6-evaluation.md)。
>
> **前置文档**　[P1 框架](p1-framework-design.md)、[P2 ACP](p2-acp-design.md)、[P3 Web 与扩展](p3-design.md)、[P3 前端保留范围](p3-frontend-rework.md)、[P4 语音与翻译](p4-design.md)。
>
> **协议依据**　[兼容性结论](codex-acp-compatibility.md)、[agy 样本](p2-acp-samples.md)、[Codex 基础样本](codex-acp-samples.md)、[提问与追加样本](codex-acp-input-samples.md)。实测版本为 agy 1.5.28、Codex ACP 2.14.1、Codex CLI 0.177.4，均使用 ACP v1。

---

## 1. 阶段目标与架构边界

### 1.1 阶段关系与候选范围

P5 先处理 [agy 功能补全清单](p5-agy-assessment.md)。P6 在同一项目中分别实现 AGY 和 Codex。P5 完成后重新核对 Schema 版本、当前接口与已解决问题。下文 v4 仅为基于当前 v3 的暂定编号。

**原方案，逐项待评审**

1. **沿用现有框架**。保留 agy 功能和现有交互，以现有 Web、Android、REST、WebSocket 和存储结构为兼容基准。允许同一工作目录同时打开两类会话。
2. **会话隔离**。建议引入 `SessionKey`，由 `session_type` 和 Agent 原始 `session_id` 组成。复用现有表，会话相关表使用复合键。会话日志带会话类型，进程日志带进程类型。
3. **发送方式**。空闲时发送普通 prompt，运行中仅支持立即追加。首期不引入消息 FIFO，不启用 Codex 原生排队，不新增发送偏好、模式开关或待发计数。现有 Actor 通道、TTS 播放队列和旧版 /queue 占位响应保持原状。
4. **Codex 子代理**。使用原生子会话协议，独立展示父子关系。保留 agy 原有 Swarm 功能，不为 Codex 模拟 `/swarm`。
5. **差异化处理**。低频且不等价的能力允许暂缓。采用 AgentConfig、AgentCapabilities 及统一历史解析。其他新增抽象、命令及额外 UI 在批准后实施。
6. **追加记录与额度**。turns.additional_inputs_json 保存同轮多次追加。启用 Codex 账号额度展示，复用现有双环和弹窗。暂不提供 Fast 控件。
7. **统一升级**。后端、Web 和 Android 统一使用 P6 协议，不维护旧客户端兼容分支。旧数据库及本地草稿仍需迁移。

### 1.2 非目标与约束

- 沿用三个 Rust crate、`ProcessSpec`、`ManagedProcess` 和 `AgentExtension`。本阶段不新增 codex-ext、Process trait、AgentProvider 插件体系或第二套会话 ID。
- 不迁移 Agent 原生历史，不直接操作 Codex 内部 SQLite，不写入 `~/.gemini/`，不在远程端登录、注销或自动授予持久权限。数据隔离不隔离同一 cwd 下的文件与 Git 工作区。
- P3 曾将 TUI 配额采集和外部终端监控列为 P5 预留项。本稿通过 ACP 获取 Codex 额度，TUI 采集和终端监控继续待定。暂缓跨 Agent Skill 移植、Codex 专属产物目录、外部删除自动清理及子代理独立分屏。
- 延续 P1–P4 工程规范。Rust 两空格缩进，不全量重排；真实协议样本与自动化测试并用。安装与启停分离，不自动重启生产服务。

### 1.3 部分方案示例（完整确认表见 P6 评估报告）

| 项目 | 本稿建议 | 影响 |
|---|---|---|
| 初始偏好 | 旧会话归 AGY，新建默认 AGY | 新用户无需改变原操作习惯 |
| 提问界面 | 同步表单用弹窗，异步表单用消息卡片。未决表单保留在后端内存 | 浏览器重连可恢复，ACP 连接失效后不能继续提交 |
| 额外控件 | 权限复用模式菜单，计划模式是否另设开关待确认。日志高级筛选暂缓 | 不增加同名斜杠命令 |

---

## 2. 总体架构与核心时序

### 2.1 模块关系

```mermaid
flowchart TD
  Web["Vue / PWA"] --> API["REST / WebSocket"]
  Android["Android WebView / RemoteMonitorService"] --> API
  API --> Manager["SessionManager · SessionKey"]
  Manager --> Store["SQLite Schema v4"]
  Manager --> Actor["SessionActor · 每个活跃根会话一个"]
  Manager --> Config["AgentConfig · 静态配置"]
  Actor --> Caps["AgentCapabilities · 当前连接能力"]
  Actor --> Select["Agent 实现选择入口"]
  Select --> A["agents/agy"]
  Select --> C["agents/codex"]
  A --> ACP["共享 acp-core"]
  C --> ACP
  ACP --> AGY["agy acp --stdio"]
  ACP --> Codex["codex-acp"]
  Codex --> Server["Codex App Server"]
  Server --> Child["子代理会话"]
  Actor --> Ext["AgentExtension"]
  Ext --> AgyExt["AgyExtension · 只读"]
  Ext --> Noop["NoopExtension · Codex"]
```

根会话持有连接。Codex 子代理复用根连接，按外层 `params.sessionId` 分发。进程类型由启动规格决定，禁止根据模型名、标题或 ID 前缀推断。会话清单查询可以有进程而无具体会话。

### 2.2 公共实现与 Agent 边界

拟在 `remote-server/src/agents/{agy,codex}/` 分别组织启动、发送、历史发现、专属事件和错误解释。公共代码仅接收归一后的结果。前端专属组件可放入 `frontend/src/agents/{agy,codex}/`。路径、枚举分发、AgentAdapter、以下抽象及共享服务方式均待评审，分目录不要求复制两套服务器或 UI。

| 归属 | 职责 | 实现边界 |
|---|---|---|
| 公共逻辑 | 进程托管、传输、轮次、审批与提问、历史解析、存储和多端同步 | 按事件、字段和状态处理，不重复判断 Agent 名称 |
| AgentConfig | 启动规格、字段映射、默认值策略、允许的参数、扩展选择 | 在 remote-server 按 session_type 集中选择。创建、历史查询、恢复及重启共用 |
| AgentCapabilities | 握手能力与可选方法 | acp-core 保留原始握手并解析能力。Actor 结合本地实现和会话选项计算可用操作，通过快照与更新事件同步 |
| 显式分支 | 启动规格生成、立即追加及轮次语义、错误解释、历史发现与外部清理、Swarm 与子代理 | 仅在各自入口处理，转换后返回公共逻辑。禁止跨端套用错误码、清理规则和终态语义 |

**AgentConfig** 与服务配置 AppConfig 分开。推理深度在 AGY 映射到 `thought_level`，在 Codex 映射到 `reasoning_effort`。模型和权限分别映射到 model、mode。计划模式在 AGY 是 mode 选项，在 Codex 是独立的 collaboration_mode，不能当作同一字段写回。偏好恢复与 UI 共用字段映射，客户端不接收启动参数或环境变量。

**AgentCapabilities** 按进程实例重建。区分 Agent 宣告的 image、load、resume、fork、close、options、steering 等能力，客户端主动声明的表单和子代理能力，以及会话动态下发的配置与命令。重启先清空旧能力，握手后重新计算；模型切换后重新校验选项。能力缺失时禁用相应可选操作，服务端执行前复核。AGY 并发 prompt 是有样本依据的专用路径，禁止将缺少 steering 的任意 Agent 当作 AGY。

### 2.3 运行中发送

```mermaid
sequenceDiagram
  participant W as Web
  participant A as SessionActor
  participant C as 当前 Agent
  W->>A: 提交消息
  alt 空闲
    A->>C: session/prompt
    A-->>W: turn_created
  else AGY 立即追加
    A->>C: 并发 session/prompt
    A-->>W: 沿用 AGY 轮次切换
  else Codex 立即追加且支持 steering
    A->>C: _session/steering (idleBehavior=promptRequired)
    C-->>A: injected / promptRequired / failed
    A-->>W: 追加结果，保留当前轮
  else 当前不可追加
    A-->>W: 提示原因，保留草稿
  end
```

决策以 Actor 收到命令时的状态为准。空闲竞态返回 `promptRequired` 时保留草稿并提示重新发送。结果未知时禁止自动补发，避免重复执行。

---

## 3. 后端详细设计

### 3.1 会话标识及 SQLite Schema v4（storage.rs）

建议常量取值为 `SESSION_TYPE_AGY = 1`、`SESSION_TYPE_CODEX = 2`。进程类型独立定义 `PROCESS_TYPE_AGY_ACP`、`PROCESS_TYPE_CODEX_ACP`。数值是本稿的协议建议。

```rust
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SessionKey {
  pub session_type: i32,
  pub session_id: String,
}
```

外部输入先校验类型、非空 ID 和会话归属。内部路由使用完整键，发往 Agent 的 ACP 请求只传原生 ID。WS 与 REST 采用同名扁平字段。前端 Map 和持久化缓存使用序列化二元组，不能用冒号切割子代理 ID。

| 表 | v4 改动 |
|---|---|
| schema_migrations | 完成结构与数据校验后记录版本 4 |
| settings | 保留 global；Agent 专属设置按类型分组，不覆盖主题、TTS 等全局偏好 |
| sessions | 增加 session_type，主键改为 (session_type, session_id)，保留 selected_model、selected_thought_level、selected_mode 等全部旧列 |
| turns | 保留自增 id，增加 additional_inputs_json TEXT NOT NULL DEFAULT '[]'，唯一键和分页索引加入 session_type，复合外键级联删除 |
| pending_approvals | 主键含 session_type、session_id、request_id_kind、request_id，区分数字 0 和字符串 "0"。复合外键级联删除 |
| service_logs | 增加可空 session_type、process_type、pid、process_instance_id，保留 session_id。日志不随会话删除 |

```sql
-- turns 的约束片段
UNIQUE (session_type, session_id, turn_index),
FOREIGN KEY (session_type, session_id)
  REFERENCES sessions (session_type, session_id) ON DELETE CASCADE
```

**迁移顺序**

1. 启动接收请求前检查实际表结构与版本。新库直接建 v4；旧库先补齐 v3 历史列。迁移前使用 SQLite 一致性备份，避免遗漏 WAL。
2. 在独占迁移连接内启用外键并开启事务，依次建立新父表和新子表，显式列名复制。旧业务记录归 AGY，保留自增 ID、原始 JSON、偏好、排序和时间戳。旧日志仅在来源明确时回填。
3. 校验行数、外键、复合键唯一性，先移除旧子表再替换旧父表，重建索引。执行 `PRAGMA foreign_key_check` 和完整性检查。成功后写入版本并提交，失败回滚并阻止服务进入就绪态。
4. 二次启动不得重复复制。旧进程的审批记录不能恢复为可提交请求。降级使用迁移前备份，旧二进制不得直接写入 v4 库。

所有 JOIN、UPSERT、批量排序、历史分页、偏好、删除和图片清理都必须按完整键定位。仅给表加列无法阻止跨类型误操作。

### 3.2 进程、配置与日志（config.rs、process.rs、logging.rs）

- 保留 agy 启动方式。新增可配置的 Codex ACP 可执行文件路径，默认查找 `codex-acp`，禁止继承 agy 的 `acp --stdio`、`--sandbox` 或跳过审批参数。未安装或未认证时仅提示 Codex 不可用，不阻塞 AGY。systemd 用户服务需核对实际 PATH。
- 创建、历史查询、恢复、重启统一使用同一启动选择逻辑。先创建进程实例标识，spawn 后补 PID，获得 sessionId 后补会话键。旧进程退出通知不得清除新实例。
- 文件日志和 SQLite 同时记录归属。更新 `MessageVisitor`、`NewServiceLog` 及查询结果，覆盖数字和字符串字段。异步任务、stderr、超时、强制退出沿用所属实例上下文；仅在事件打点无法覆盖时补充 span 字段读取。服务级日志允许无会话。
- 不记录认证信息、完整提示、表单答案、图片数据或未经处理的 stderr。核验关闭时 App Server 无残留和写锁，禁止按程序名批量结束外部 Codex 进程。

### 3.3 握手、历史与扩展（client.rs、manager.rs、routes/system.rs）

1. 沿用 ACP v1，保留 fs、terminal 现有声明。Codex 表单和父子事件处理就绪后再声明 `elicitation.form = {}` 和 `subagents = {}`。保存 initialize 结果并按能力调用可选方法。
2. 新建用 session/new；首次历史加载用 session/load；本地缓存完整时用 session/resume。外部更新时间变化时先核验缓存，避免将旧历史重复追加。session/list 保留 nextCursor，分页失败不能解释为远端删除。按 cwd 分组，组内保留类型。
3. Codex 的 `-32600 / thread_active_writer` 映射为占用冲突。未知 ID、认证错误、归档、网络错误都不删除本地数据。限制 manager.rs 的外部扫描及 agy 专属 `-32002` 删除分支只处理 AGY。
4. AGY 使用 AgyExtension；Codex 使用 NoopExtension。现有 NoopExtension 默认拒绝文件访问，需复用公共路径校验以支持项目 Markdown 和图片，禁止放宽到整个用户目录。Codex 不读取 agy 产物及 Swarm 数据。
5. 不硬编码样本模型。Codex 31 次成功新建的初始组合为 `gpt-6.3-astra / low / agent / default / off`。恢复时优先使用已保存且仍有效的显式选择，逐次读取最新选项，失效时展示实际值。AGY 默认值不得写入 Codex。

### 3.4 立即追加与历史归属（actor.rs、handle_command.rs、handle_acp.rs）

- 由 Actor 根据当前会话和实际运行状态选择请求。空闲时发送普通 prompt。运行中直接交付 Agent，不在本地暂存待发消息。停止、重启保留既有生命周期限制。追加不能代替审批或表单回答。
- AGY 沿用并发 `session/prompt`。现有 `on_send_prompt` 的 superseded 分支限定 AGY 立即追加。S16 中旧请求提前 end_turn，后续仍有输出，旧请求的迟到响应不得结束当前轮。
- Codex 仅在支持时调用 `_session/steering`。injected 计入当前轮，不切换 current_turn；能力缺失时禁用立即追加，禁止静默转成普通 prompt。使用 turns.additional_inputs_json 保存本轮多次追加，不覆盖原始 user_text。
- 旧轮次初始化为空数组。按 Actor 接收顺序追加，每项含稳定的 input_id、轮内 seq、提交时间、文本及交付状态。异步回执按 input_id 原位更新，不能因返回顺序改变而覆盖其他追加。仅 injected 表示已交付；失败或结果未知不能显示为已执行。该数组不用于调度或重发。
- 轮次聚合器、数据库写回、turn_updated、历史分页和前端渲染均保留完整数组。流式刷新不能把数组重置。历史重放优先按可靠标识合并，不能仅凭文本去重。缺少顺序锚点时按轮内追加顺序展示，不伪造与输出分块的相对位置。
- Codex 运行中禁止用普通 prompt 回退，overlap 样本表明它可能开启后续轮次。仅在空闲时随普通 prompt 发送图片；多图 steering 通过验证前，Codex 运行中保留图片草稿并提示。明确失败允许用户重试，结果未知时提示核对，禁止自动重发。
- 异步回答可能触发无客户端 prompt 的新轮，要能建立独立轮次并在 idle 后归档。不能只依赖最新一次 prompt 的响应接收器。
- 两端共用历史解析器。先按完整会话键分流，仅合并同一非空 messageId 的相邻用户内容块。缺少 messageId 时沿用已验证的轮次边界，禁止把连续空 ID 视为同一条消息。按内容类型和实际字段解析，兼容图片 Data URI；限制解码大小、校验 MIME，不把 Base64 送去朗读。工具增量按 toolCallId 合并，保留 rawInput、locations、rawOutput 和字段缺失时的旧值。思考摘要沿用 P4 翻译。
- 断网样本 s01 仍返回 end_turn，保留明确错误事件，不以 end_turn 独立判定业务成功。计划模式切换已实测，结构化 plan 事件仍待采样。

### 3.5 工具审批与用户提问（transport.rs、session/）

| 交互 | 协议证据 | 行为 |
|---|---|---|
| 工具审批 | session/request_permission | 原样保存选项和 RPC ID，允许并发乱序回复，沿用审批界面 |
| 同步提问 | elicitation/create，waitingOnUserInput | 等待表单回答，普通 prompt 不能代答 |
| 异步提问 | elicitation/create，_meta.codex.delivery = async | 不阻塞工具和输入，原轮结束后仍可回答 |
| 普通提问 | 仅正文分块 | 按文本消息展示，不从正文推断表单 |

表单读取 requestedSchema.properties、required、oneOf 和关联的 user_note。接受时返回原 ID 和 `result.action = accept`、`result.content`；拒答和取消分别返回 decline、cancel。未知或不支持的表单明确拒绝，不猜测答案。首期仅处理已验证的非敏感表单，不接受 URL 登录请求。

每个未决交互绑定连接实例、SessionKey、原始 JsonRpcId 和交互类别。ID 0 有效。后端原子认领回复权，重复提交返回 409。收到 `$/cancel_request` 后移除对应项。断开浏览器保留请求，ACP 连接销毁使其失效。审批与提问独立计数，不能因收到 turn_finished 一并清空。历史文字不重建可点击表单。

### 3.6 原生子代理

解析 subagent_update、session_message 及父子工具引用。保留外层 sessionId、父会话键和根连接实例。未知子会话事件不得作为父会话正文写入。首期提供独立列表、状态、消息详情及可准确路由的工具审批。子代理提问、独立输入和取消操作待实测后开放。根连接退出时停用子会话操作，不启动额外写入进程。

---

## 4. HTTP、WebSocket 与多端一致性

### 4.1 REST 增量契约（建议）

保留 `/api/v1` 及现有路径。单会话路径的类型由查询参数传递，创建由请求体传递，批量操作逐项携带类型。定位会话时缺少类型或类型未知返回 400，类型冲突拒绝执行。禁止按裸 ID 搜索后回退到另一种 Agent。

| 端点 | 参数及响应增量 |
|---|---|
| GET /snapshot、/sessions、/projects | 统一返回双类型视图。会话、轮次、审批、项目引用均带类型，快照包含未决问题和可用能力 |
| GET /quota | 复用现有入口，按当前会话及其连接查询账号额度，返回剩余百分比、重置时间及可用状态 |
| GET /sessions/history | 按 session_type、cwd 查询，保留可用的分页游标 |
| POST /sessions/open | 增加 session_type，创建后返回实际模型、模式、可用配置 |
| PATCH /sessions/{id} | 保留原有偏好更新，成功后广播 session_updated。不得修改会话类型 |
| PUT /sessions/reorder | 只接受复合键数组 ordered_keys，拒绝旧 ordered_ids |
| POST /sessions/{id}/prompt | 普通新轮保留 200 + turn；AGY 立即追加沿用原响应，Codex 注入成功返回 200 + injected，不伪造新 turn |
| 其余 /sessions/{id} 子路径 | 涵盖 turns、upload-images、shell、mode、config、cancel、restart、close 和删除，全部校验类型 |
| POST /approvals/{session_id}/respond | 携带进程实例及原始类型的 request_id；校验与未决请求一致 |
| POST /sessions/{id}/questions/respond | 建议新增。请求携带进程实例、request_id、action、content。成功表示回答已交付连接，后续执行结果走事件 |

示例（数值按 §3.1 建议，空闲或运行中使用同一入口）：

```http
POST /api/v1/sessions/abc123/prompt?session_type=2
Content-Type: application/json

{"text":"同时检查 Android 端的兼容性"}
```

未认证、Agent 不可用、未知会话及写入冲突分别返回可区分的错误标识。新接口沿用现有鉴权和来源校验。不得让客户端传入任意可执行路径、进程参数或 ACP 方法。

### 4.2 WebSocket 与快照

沿用 `{"type":"...","data":{...}}`。session、turn、approval、config、commands、usage、扩展事件均补齐会话键。删除事件同样必须带类型。排序事件提供 ordered_keys。

| 建议事件 | 状态来源 |
|---|---|
| quota_updated | 按当前连接归属更新账号额度，携带来源会话键，不跨 Agent 覆盖 |
| question_requested | 反向表单请求，含连接实例、会话键、原始 ID、表单及交付类型 |
| question_resolved | 已回答、撤销、连接失效，携带原因 |
| subagent_updated | 根会话键、子会话键、父子关系、状态 |
| subagent_message | 发送方、接收方和消息标识，避免父子正文重复 |

统一使用 P6 事件结构。WS 握手要求协议版本标记，旧版或缺失标记拒绝连接并提示升级，不分发降级事件。会话类型仅用于定位，鉴权独立执行。重连用快照校准，按交互键去重。慢客户端恢复后不得重新弹出已撤销的问题。

---

## 5. 前端与 Android 详细设计

### 5.1 会话与输入框（remoteStore.ts、MessageComposer.vue）

- 新建会话选择 AGY / Codex；侧栏、顶栏和历史列表显示来源。已有会话不可原地换 Agent。相同 cwd 可分组，切换、标签、分屏、草稿、滚动位置、TTS 队列、翻译缓存及图片引用均核对归属。旧版裸 ID 草稿仅迁移到 AGY。
- 保留现有发送和停止入口。运行中发送仅执行立即追加。Codex 返回 injected 后显示“已追加到本轮”，不可追加时说明原因并保留草稿。
- 执行模式复用现有 mode 菜单。Codex 标为“权限”，按返回值显示只读、工作区访问、自动审查、完全访问及原始说明。完全访问仅有选项样本，实际行为验证前不默认启用。无需模拟 /permissions。
- 模型、推理深度和权限按快照中的字段映射定位配置项，控件可用性取自后端能力及当前有效选项。Codex 计划开关读取 collaboration_mode，与权限独立；若控件未批准，保留已验证的原生命令入口。切换模型后重新获取可选值。
- 动态菜单按当前 Agent 返回列表和已批准开放范围展示。/plan、/status、/skills、/mcp 查询、/compact、/rename 有执行样本；/goal 仅验证无参提示。review 系列和动态 Skill 不因出现在菜单就自动开放。禁止远程 /logout，手工输入与菜单使用同一限制。!Shell 仍由本项目按原白名单执行。

### 5.2 消息流与通知

同步问题显示“等待回答”，异步卡片允许折叠并从输入区重新定位。支持多道题、单选和补充文字。审批与待回答分别显示数量。父会话内显示子代理列表，展开详情时避免重复朗读、翻译或推送。占用冲突提示用户原会话仍由其他客户端使用，禁止自动结束外部进程。

Android WebView 沿用前端交互。RemoteMonitorService 的标题缓存、通知映射、点击定位和撤销均使用完整会话键，交互通知额外包含连接实例和请求 ID。旧通知只定位 AGY。锁屏默认不显示表单答案及工具原始参数。前台已答后后台通知同步撤销。

### 5.3 账号额度（routes/system.rs、remoteStore.ts、MessageComposer.vue）

- 依据 config.jsonl 的 quota/status 和 s02.jsonl 的 quota/status_update。握手确认 quota 能力后读取初始值，随后处理推送。按 poolId 和 meterId 合并增量，缺失字段不抹掉已有值。按账号连接归属缓存，无法识别同一账号时不跨连接复用。断连或切换账号时使旧值失效。
- 从 codex 池按 window 识别 PT5H 和 P7D。用 100 − usedPercent 分别填充 five_hour_pct、weekly_pct，resetsAt 对应 five_hour_reset_at、weekly_reset_at。保留现有重置倒计时。credits 池独立，不折算为窗口额度。
- 仅显示有依据的窗口，未知值显示“—”。AGY 当前样本未证实提供相同额度；usage_update 只表示会话上下文用量。切换分屏不得沿用另一 Agent 的额度。

---

## 6. 部署与回退

1. 先验收仅安装 agy 的环境，再验收双 Agent 环境。Codex 路径由部署者配置；本次采样使用的 .cache 目录和临时认证链接不写入安装脚本。
2. 保持 install.sh 不自动启停服务。正式升级前备份数据库，核对三端升级版本。先完成隔离数据迁移测试，再安排后端、Web 与 Android 同步升级。
3. Codex 启动失败时保留 AGY 可用，保留 Codex 历史，不自动切换 Agent 执行用户请求。二进制降级配套恢复旧数据库，迁移后新增记录需另存。部署操作另行授权。

---

## 7. 测试与验收矩阵

### 7.1 后端与协议回归

| 编号 | 场景 | 通过条件 |
|---|---|---|
| P6-U01 | 新库、v2/v3 升级、重复启动、迁移中断 | 旧行、偏好、排序及主键完整；失败可回滚；外键检查无异常 |
| P6-U02 | 两种 Agent 人工构造相同 session_id、turn_index、审批 ID | 路由、查询、排序、删除、级联、审批、媒体、日志均不串用；数字与字符串 ID 分离 |
| P6-U03 | agy 历史索引变化、Codex 占用或未知会话 | 不误删 Codex 数据，冲突不影响原写入者 |
| P6-U04 | 进程启动、历史查询、重启、stderr、异常退出 | 类型和实例关联准确；旧进程晚到事件不影响新进程；无敏感日志 |
| P6-U05 | 配置及输入回放 | 模型选项联动，图片块不重复建轮，思考摘要与工具增量正确 |
| P6-U06 | overlap、inject、S16 | Codex 运行中不发送普通 prompt；注入不另建轮；空闲竞态不重复提交；AGY 原行为保留 |
| P6-U07 | q_multi、q_note、block_send、block_cancel、q_mixed | 多题、补充文字、并发审批、撤销、重复回复、跨端失效均正确 |
| P6-U08 | q_idle、async_disconnect、children | 原轮结束后可回答；进程断开后旧表单失效；父子输出、通知和用量分开 |
| P6-U09 | 协议升级及服务退出 | 拒绝旧 WS 握手和缺少类型的会话操作；关闭中拒绝新任务 |
| P6-U10 | 静态映射与能力重建 | 两端配置映射正确；重启移除 steering 后前后端同步禁用，禁止误走 AGY 分支 |
| P6-U11 | 连续追加、停止与重启 | 旧实例的迟到响应不结束新轮；不可追加时保留草稿，禁止稍后自动发送 |
| P6-U12 | 统一回放与专属边界 | 空 ID 不误合并，父子消息分流，旧轮迟到响应隔离；错误码及历史清理只作用于对应 Agent |
| P6-U13 | 同轮多次追加 | 连续三条含相同文本、回执乱序、流式更新、刷新与历史回放后顺序和状态正确，无丢失或重复 |
| P6-U14 | 账号额度 | 初始值和增量推送正确，窗口缺失、跨端切换、credits 耗尽均不误报 |

协议单测使用经过脱敏、裁剪的最小固定样本。CI 不依赖被 Git 忽略的 .tmp，也不读真实凭据。

### 7.2 真机与客户端验收

- Rust 使用 `cargo test --manifest-path backend/Cargo.toml --workspace`。真实 ACP 集成测试单列，隔离 cwd、数据目录及会话；区分未安装、未登录、断网与协议失败，不用 Mock 结果代替真机结论。
- 前端执行 `npm --prefix frontend run build` 和 `npm --prefix frontend run test:e2e`。双浏览器覆盖同 ID 分屏、连续追加、草稿保持、表单与审批同时存在、断线重连和重复提交。
- Android 使用 `./android/build.sh` 离线构建，真机核对前后台通知、点击跳转、已答撤销及服务重启恢复。验证 P4 语音、翻译及远程重启无回归。
- 真机补测优先级最高的场景为连续立即追加、追加与停止竞态、运行中多图追加、同步提问断开、WS 单独重连及进程树回收。结果不明确时保留限制，不将未测项记录为通过。

### 7.3 实现注释与评审要求

所有批次在实现时同步补充必要注释，覆盖 Rust、TypeScript/Vue、Android 和迁移 SQL。评审逐项核对以下内容：

1. **公共接口**。为新增类型、公开方法、协议字段及状态变体说明职责、有效期和调用前提。AgentConfig 标明静态差异来源；AgentCapabilities 标明握手、会话动态选项及失效时机。
2. **双 Agent 边界**。在 §2.2 的五类分支入口就近说明适用端、协议事实、另一端为何不能复用以及错误处理。涉及实测差异时引用报告或样本短名，写清可观察行为和误用后果。仅写“兼容 Codex”不满足要求。
3. **状态与数据约束**。说明 迟到响应为何丢弃、无 prompt 的异步回答如何归档、父子会话如何分流、旧库为何回填 AGY。删除与权限分支标明作用域及禁止回退的原因。
4. **维护与验收**。注释放在约束生效处，避免逐行复述语法。调整语义时同步更新注释、样本引用和回归断言。缺少关键边界说明的批次不得标记完成。

示例（分别放在对应实现处）：

```rust
// AGY S16：并发 prompt 会让旧请求提前返回 end_turn，旧正文仍可能继续到达。
// 校验进程实例和活跃请求序号，避免旧请求结束新轮次。

// Codex inject：injected 表示输入已交给当前轮，后续输出仍归当前轮。
// 保留 current_turn，不能执行 AGY 的 superseded 归档逻辑。
```

---

## 8. 分批实施清单

以下按依赖排序。实施时将各批拆为可独立验证的小任务，沿用 P4 每次 1～2 个文件的组织方式。

1. **Batch 1（协议样本与兼容基线）**　固定最小样本，补测追加和停止语义，按 [P6 评估报告](p6-evaluation.md) 逐项确认范围。
2. **Batch 2（标识与迁移）**　SessionKey、Schema v4、存储查询及迁移回滚测试。
3. **Batch 3（进程与日志）**　AgentConfig、启动参数、进程实例关联、错误日志及隔离退出。
4. **Batch 4（会话与历史）**　AgentCapabilities、Manager、Actor、扩展选择、统一回放、模型权限及清理策略。
5. **Batch 5（运行中输入）**　立即追加、steering、消息归属及异常恢复。
6. **Batch 6（提问与子代理）**　反向请求、并发审批、撤销、父子事件及历史去重。
7. **Batch 7（多端协议）**　REST、WS、快照、额度和旧协议拒绝测试。
8. **Batch 8（Web 与 Android）**　会话标识、输入框、消息流、通知及分屏回归。
9. **Batch 9（验收）**　真实双 Agent、浏览器、Android、部署回退演练及验收记录。
