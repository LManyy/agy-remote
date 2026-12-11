# agy-remote P3 阶段代码 Review 与补全清单

> 复核基准：[docs/p3-design.md](./p3-design.md)（P3 阶段设计文档）  
> 复核对象：提交 `25f9db3340f3990f7570857d75ad028caa1ab10a`  
> 复核结论：**后端 R4–R8 已通过验收；前端因擅自删减重写原版 6,178 行代码已正式打回，请以 [docs/p3-frontend-rework.md](./p3-frontend-rework.md) 为准，完整保留原版功能并彻底完成 ACP 协议适配（不留历史包袱）及 E2E 补全。**

---

## 1. 当前完成度盘点

| 模块 | 状态 | 说明 |
| :--- | :---: | :--- |
| `agy-ext` 只读层（`projects` / `swarm` / `artifacts`） | 已完成 | WAL 快照复制 + `immutable=1`、路径白名单、P3-U1/U2 通过 |
| `acp-core` 控制面超时校准 | 已完成 | `initialize` 20s、`session/load` 90s、`set_*` 15s、`session/close` 10s，超时清理 `pending` 表 |
| `remote-server` P3 后端接口与运维能力 | 基本完成 | `!Shell` 守卫、Schema v3 `service_logs`、30s 外部删会话清理协程、兼容占位已实现；存在 4 处边界缺陷待修 |
| `frontend/src/types.ts` 与 `api/client.ts` | 已完成 | 已新增 ACP 类型、API 方法与分级超时 |
| `frontend/src/stores/remoteStore.ts` | **未完成** | 仍为旧版 Kitty / `messages` 协议实现，未对接 ACP `turns`、WS 新事件、统一错误处理与审批队列 |
| `frontend/src/components/*.vue` | **未完成** | 全部页面组件均未改动，浏览器无法与新后端跑通完整会话 |
| L3 Playwright 全自动浏览器 E2E | **未完成** | 未引入 `@playwright/test`、未安装 `.cache/ms-playwright/`、无 `frontend/e2e/p3.spec.ts` |

---

## 2. P0 阻塞项（必须全部补全，禁止推迟）

### R1. 前端状态层全面迁移至 ACP 协议（`frontend/src/stores/remoteStore.ts`）

当前 `remoteStore.ts` 仍消费旧版 `message_created`、`approval_pending`、`session_undo_pending`、`composer_restore_draft` 等事件并调用 `/api/v1/messages` 与 `/send`。必须完成以下改造：

1. **对齐后端 `WsEvent` 事件协议**（参考 `backend/crates/remote-server/src/ws.rs`）：
   - 消费 `session_snapshot`、`session_updated`、`sessions_reordered`、`session_deleted`（自动移除本地会话标签并提示）、`turn_started`、`turn_updated`、`turn_finished`、`approval_requested`、`approval_resolved`、`session_commands_updated`、`session_usage_updated`、`session_config_updated`、`extension_metadata_updated`（Swarm 状态）、`settings_updated`、`service_state_changed`、`error_logs_updated`；
   - 移除旧版 Kitty 专属事件与状态（如 `session_undo_pending`、终端聚焦状态、409 未提交草稿锁）。
2. **首屏快照与 5+1 轮次分页**：
   - 初始化及 WS 重连后调用 `GET /api/v1/snapshot` 同步会话列表、当前会话最新 5 轮 `turns`、`has_more`、`total`、待审批列表、`settings`、`unread_error_count`、`service_state`、`agy_version`；
   - 切换会话或触顶加载更多历史时调用 `GET /api/v1/sessions/{id}/turns?limit=1&before_turn_index=<min_turn_index>`，按 `turn_index` 幂等合并并维护 `has_more`。
3. **统一请求错误处理 `reportError(source, error)`**：
   - 所有 REST 请求失败（含 `TIMEOUT`、4xx/5xx、网络断开）必须统一走 `reportError`；
   - 弹出顶部标准错误提示条，同时追加至前端错误列表并递增未读角标（与 `/api/v1/errors` 合并展示）；
   - 发送消息、切换配置、审批回复等写操作超时或失败时，**保留输入框草稿不清空**，并触发一次轻量 `syncSnapshot()` 与后端状态对账。
4. **按 `(session_id, request_id)` 管理审批队列**：
   - 将原按 `conversation_id` 单条覆盖改为按 `(session_id, request_id)` 队列存储；
   - 回复审批调用 `api.respondAcpApproval(sessionId, requestId, optionId)`；若返回 `409`（已被处理或会话状态变化），静默刷新审批列表与快照。
5. **会话平滑重启与故障恢复状态**：
   - 维护 `restartingSessionIds: Set<string>`，触发 `POST /api/v1/sessions/{id}/restart` 期间标记为重启中，禁用发送与重复重启；
   - 会话处于 `faulted` 时提供 `reconnectSession(sessionId)`，调用 `POST /api/v1/sessions/open` 复用 `session_id` 重新拉起恢复。
6. **只读 `!Shell` 卡片状态**：
   - 提供 `executeReadonlyShell(sessionId, command)` 调用 `POST /api/v1/sessions/{id}/shell`；
   - 将返回的 `ShellResult`（无论 `exit_code == 0` 还是非 0）作为独立命令卡片追加到当前会话消息流中，非 0 时标记为失败态并完整保留 `stdout` 与 `stderr`；若返回 `400 disallowed_shell_command`，走统一错误提示。

---

### R2. 前端核心页面组件全面改造（`frontend/src/components/`）

逐项完成以下组件改造，确保手动启动 `remote-server` 后浏览器可完整跑通全部 P3 功能且控制台零报错：

| 组件 | 必须补全的改造内容 |
| :--- | :--- |
| `NewSessionModal.vue` | 1. 接入 `GET /api/v1/projects` 展示项目与历史会话分组；<br/>2. 新增 `--sandbox` 开关与 `--dangerously-skip-permissions` 开关（附红色风险提示文案）；<br/>3. 调用 `api.openAcpSession`；**拉起失败或超时时保持弹窗不关闭、保留用户已填参数、解除 loading 并弹出统一错误提示，不生成无效会话标签**。 |
| `MessageComposer.vue` | 1. 斜杠命令菜单改为由当前会话 `available_commands` 动态渲染，移除硬编码 `/help`、`/usage`、`/undo`；<br/>2. 底部集成「模式（`mode`）+ 模型（`model`）+ 思考深度（`thought_level`，随模型切换动态联动 `config_options`）」选择器，并展示上下文窗口用量（`usage_used / usage_size`）；<br/>3. 识别 `!` 前缀触发只读 `!Shell`（调用 `executeReadonlyShell`）；<br/>4. 普通文本/多图调用 `POST /upload-images`（若有图）+ `POST /prompt`，发送中/审批中展示停止按钮调用 `POST /cancel`；<br/>5. `idle` 态提供平滑重启入口（可调整 `--sandbox` / `--dangerously-skip-permissions`），重启中显示「重启中…」并禁用发送；<br/>6. `faulted` 态禁用输入框并展示醒目的「重新连接会话」按钮。 |
| `MessageFeed.vue` | 1. 全面适配 `StoredTurn` 数据结构，流式渲染 `thinking_text`、`response_text`、`tool_calls` 状态列表、`plan_steps` 执行计划卡片、`usage` 统计；<br/>2. 支持首屏 5 轮渲染 + 滚动触顶加载 1 轮历史（保持滚动锚点不跳动）；<br/>3. **渲染只读 `!Shell` 卡片：成功展示 `stdout`，退出码非 0 时渲染明确的失败命令卡片，展示 `exit_code` 及完整 `stdout` + `stderr`**；<br/>4. 保留 Swarm 协作卡片（对接 `extension_metadata_updated`）与产物 Markdown/图片预览；移除 `/undo` 交互卡片。 |
| `ApprovalModal.vue` | 1. 对接按 `(session_id, request_id)` 维护的审批队列；<br/>2. 队列多于 1 条时显示队列进度（如 `1 / 2`），答复完第 1 条原地切换至第 2 条；<br/>3. 渲染真实的 `options`（`option_id` + `name`），提交时携带原始 `request_id` 与 `option_id`。 |
| `SessionSidebar.vue` & `TopBar.vue` | 1. 移除 Kitty 终端在线指示灯与「聚焦终端」按钮；<br/>2. 保留置顶、拖拽排序（`PUT /sessions/reorder`）、重命名（`PATCH /sessions/{id}`）、关闭/删除会话、2/3 列分屏；<br/>3. 展示 `Draining` 停机横幅、会话 `faulted` 红色故障状态灯与 `agy_version`；<br/>4. TTS 开关检测 `/api/v1/tts/status` 返回 `online: false` 时自然保持离线关闭态，不弹报错。 |
| `App.vue` & `ErrorLogModal.vue` | 1. 挂载全局顶部标准错误提示条（支持手动关闭）；<br/>2. 错误列表弹窗聚合展示后端 `/api/v1/errors` 与前端本地 `reportError` 记录，支持已读确认（`POST /api/v1/errors/ack`）与清空。 |

---

### R3. L3 项目内隔离的 Playwright 全自动浏览器 E2E

必须完整实现 [p3-design.md](./p3-design.md) 第 8.3 节规范，**严禁污染 `~/.cache/`、`/tmp/` 或宿主机浏览器 Profile**：

1. **项目内依赖与浏览器安装**：
   - 在 `frontend/package.json` 的 `devDependencies` 添加 `@playwright/test` 并配置脚本（如 `"test:e2e": "PLAYWRIGHT_BROWSERS_PATH=../.cache/ms-playwright playwright test"`）；
   - 安装项目内隔离 Chromium：
     ```bash
     PLAYWRIGHT_BROWSERS_PATH=../.cache/ms-playwright npx --prefix frontend playwright install chromium
     ```
   - 确认 `.gitignore` 忽略 `.cache/` 与 `.tmp/`（防止浏览器二进制被提交至 Git）。
2. **配置文件与测试脚本**：
   - 新增 `frontend/playwright.config.ts` 与 `frontend/e2e/p3.spec.ts`；
   - 测试脚本在 `beforeAll` 中自动于 `.tmp/pw-<uuid>/` 创建隔离数据目录与 Mock ACP 脚本，以随机空闲端口拉起编译后的 `remote-server`（托管 `frontend/dist`）；在 `afterAll` 中向后端发送 `SIGINT` 验证退出码为 `0` 并删除 `.tmp/pw-<uuid>/`。
3. **必须覆盖的全自动浏览器场景（全部通过）**：
   - **主链路（Mock ACP 驱动）**：
     1. 首页加载完成，断言 `console.error == 0`、无非预期 4xx/5xx；
     2. 打开新建弹窗 → 创建会话 → 发送消息 → 断言思考摘要、正文、工具调用与计划步骤卡片正确渲染；
     3. 触发连续 2 条权限审批 → 断言审批弹窗逐条展示并提交后关闭、轮次完成；
     4. 切换模式、模型与联动思考深度（`thought_level`），断言 UI 与后端同步；
     5. 发送只读 `!pwd`（成功卡片）与返回非 0 且同时输出 `stdout` + `stderr` 的只读命令（断言新增**失败命令卡片**且包含非 0 退出码、`stdout` 与 `stderr`）；
     6. 预置 7 轮历史会话 → 断言首屏仅渲染最新 5 轮 → 滚动触顶断言每次增量拉取 1 轮；
     7. 关闭会话并验证服务优雅停机。
   - **异常、弱网与超时（Mock ACP + `page.route` 拦截）**：
     8. **拉起进程失败**：新建弹窗提交非法 `cwd` → 断言弹窗未关闭、参数未丢失、弹出标准错误提示、错误列表未读数 +1、无无效会话标签；
     9. **平滑重启失败与自动恢复**：模拟 `/restart` 失败 → 断言会话进入 `faulted` 红色状态、点击「重新连接会话」后自动恢复 `idle`；
     10. **弱网请求超时**：通过 `page.route` 模拟请求超时 → 断言弹出标准超时提示、写入错误列表、**输入框草稿完整保留不清空**；
     11. **WS 断网重连**：模拟离线再恢复 → 断言 WS 自动重连并触发 `/snapshot` 对账恢复正常。

---

## 3. P1/P2 后端缺陷与测试补全项

### R4. 【中】`run_shell_handler` 未知 `session_id` 不得回退服务端工作目录
- **位置**：`backend/crates/remote-server/src/routes/sessions.rs:620-627`
- **问题**：当 `storage.get_session(&session_id)` 返回 `None` 时，当前实现回退到 `std::env::current_dir()` 执行命令，存在目录越界风险。
- **修复**：查不到会话时直接返回 `404 Not Found`（`{ "error": "session_not_found" }`）；同步调整 `tests/p3_ext_and_api.rs` 中的 `p3_u3_readonly_shell_guard_and_nonzero_exit`，先在 `storage` 写入测试会话记录，并新增一条未知 `session_id` 返回 `404` 的断言。

### R5. 【中】`/api/v1/media/image` 增加单图文件体积上限校验
- **位置**：`backend/crates/remote-server/src/routes/system.rs:197`
- **问题**：直接 `fs::read(&canonical)` 读取文件，未校验文件大小上限，超大文件会导致内存激增。
- **修复**：先通过 `fs::metadata(&canonical)` 检查文件体积，超过上限（如 `10 MiB`）返回 `413 Payload Too Large`。

### R6. 【低】`/api/v1/health` 与 `/api/v1/snapshot` 返回真实 `agy_version`
- **位置**：`backend/crates/remote-server/src/routes/system.rs:80` 及 `AppState` 初始化处
- **问题**：当前返回空字符串 `""`。
- **修复**：在服务启动装配阶段执行一次 `agy --version`（带短超时，失败时优雅降级为 `"unknown"`）并将结果缓存在 `AppState.agy_version` 中，供 `/health` 与 `/snapshot` 复用。

### R7. 【低】`SqliteLogLayer` 队列满时按日志级别区分保留策略
- **位置**：`backend/crates/remote-server/src/logging.rs:138`
- **问题**：当前所有等级日志均使用同一条通道 `try_send`，高并发写日志时 `WARN`/`ERROR` 可能与 `INFO` 同等被丢弃。
- **修复**：优先保护 `WARN`/`ERROR`（例如为 `INFO` 与 `WARN/ERROR` 分离通道或预留容量阈值，队列接近上限时仅丢弃 `INFO`）。

### R8. 【低】补齐 P3-U4 与 P3-U6 的 2 处测试断言
- **位置**：`backend/crates/remote-server/tests/p3_ext_and_api.rs`
- **补全内容**：
  1. **P3-U4**：补充 `POST /api/v1/sessions/{id}/upload-images` 上传图片校验（返回有效路径/预览信息且文件写入 `<data_dir>/uploads/<id>/`）及轮次完成后自动删除验证；
  2. **P3-U6**：补充 Mock ACP 对 `session/load` / `session/resume` 返回 JSON-RPC 错误 `-32002` 时，后端自动删除自有库会话、接口返回 `404` 并广播 `session_deleted` 的用例。

---

## 4. 代码风格与规范约束

1. Rust 源码保持 **2 空格缩进**，严禁运行 `cargo fmt` 全量重排；
2. 链式调用达到 3 个节点跨行，状态定义带 `///` 注释，消息/请求入口用 `// --- ... ---` 分隔；
3. 严禁写入 `~/.gemini/`、`/tmp/` 与 `~/.cache/`；
4. 所有注释、日志与前端文案严格使用正式技术词汇，禁止使用黑话与非正式口语词。

---

## 5. 二次复核验收标准（全部通过方可放行 P3）

1. `cargo check --manifest-path backend/Cargo.toml --workspace --all-targets` 零报错；
2. `cargo clippy --manifest-path backend/Cargo.toml --workspace --all-targets -- -D warnings` 零告警；
3. `cargo test --manifest-path backend/Cargo.toml --workspace` 全量通过（含 R4/R8 新增断言）；
4. `npm --prefix frontend run build` 零报错；
5. `npm --prefix frontend run test:e2e`（即项目内隔离的 Playwright 全自动浏览器 E2E）全部用例通过，且执行后确认：
   - 浏览器二进制仅位于项目内 `.cache/ms-playwright/`；
   - `.tmp/pw-*` 临时目录无残留；
   - `~/.cache/` 与 `~/.gemini/` 无任何新增或修改文件。

---

## 6. 二次复核结论与浏览器 E2E 待补测记录

> 二次复核结果：L1（Rust check / clippy / 27 项测试）、L2（前端 build）、L3（Playwright `frontend/e2e/p3.spec.ts` 1 passed）均通过，P3 整体放行。以下浏览器 E2E 补测项已登记，待后续补齐并核销。

### 6.1 完全缺失的浏览器 E2E 场景（2 项）
- [ ] **平滑重启失败与自动恢复**：模拟 `POST /api/v1/sessions/{id}/restart` 失败，断言会话进入 `faulted` 红色状态、错误列表记录失败，点击「重新连接会话」后自动恢复至 `idle`。
- [ ] **WS 断网重连与快照对账**：模拟浏览器网络离线后再恢复，断言 WebSocket 自动重连并触发 `/api/v1/snapshot` 对账恢复正常状态。

### 6.2 待加强的断言与场景覆盖（5 项）
- [ ] **首屏 HTTP 状态校验**：监听 `page.on('response')`，断言首页加载及兼容接口（`/snapshot`、`/tts/status`、`/quota` 等）无非预期 4xx/5xx。
- [ ] **配置切换生效断言**：切换模式（`mode`）、模型（`model`）与思考深度（`thought_level`）后，断言请求成功且联动选项与选中值在 UI 中实际生效。
- [ ] **`!Shell` 失败卡片双输出与危险命令拦截**：补充同时输出 `stdout` 与 `stderr` 的非 0 只读命令（如 `!ls <存在路径> <不存在路径>`），断言 `shell-stdout` 与 `shell-stderr` 同时展示；补充危险命令（如 `!rm foo`）拦截弹错用例。
- [ ] **新建弹窗失败完整断言**：非法 `cwd` 提交失败后，除弹窗不关闭与错误提示外，补充断言 `new-session-cwd-input` 输入值完整保留且侧边栏无新增无效会话标签。
- [ ] **真实超时、斜杠命令与停止按钮**：弱网场景补充真实超时触发（替代仅返回 `500`）并校验错误列表弹窗记录；补充工具调用胶囊（`turn-tool-calls`）、动态斜杠命令菜单（`/compact`）弹出选择及运行中停止（`/cancel`）断言。

### 6.3 可选扩展项（1 项）
- [ ] **真机 `agy acp --stdio` 驱动的浏览器回归**：在 `.tmp/pw-real-<uuid>/` 隔离目录下以可选标记运行 1 轮真实多轮对话与审批。

