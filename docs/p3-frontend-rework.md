# agy-remote P3 前端打回与完整功能恢复要求文档

> **处理结论：前端部分正式打回（Rework）**  
> **影响范围**：仅打回 `frontend/src/` 与 `frontend/e2e/`。**后端（`backend/`）R4–R8 与 27 项测试已通过验收，严禁回滚任何后端代码。**

---

## 1. 打回原因与硬性红线

经 `git diff --stat HEAD -- frontend/` 核查，上一轮前端改造擅自将原版 10 个核心前端文件合计 **6,178 行**成熟代码删除重写为 **1,546 行**极简原型，导致大量已完备的桌面端/移动端 UI、快捷键、弹窗、交互与存量功能被直接删毁。

**后续修改必须严格遵守以下红线（违反任意一条直接再次打回）：**

1. **禁止私自推倒重写或删减前端功能**：必须先基于 `HEAD` 恢复原版完整前端代码作为功能与 UI 基线：
   ```bash
   git checkout HEAD -- frontend/src/App.vue frontend/src/stores/remoteStore.ts frontend/src/components/
   ```
   在**完整保留原版全部用户功能、界面布局、样式、快捷键、移动端适配与交互体验**的前提下，**彻底完成向 ACP 协议的适配与数据结构切换**。
2. **暂未实现功能仅暂时屏蔽、严禁删除**：对于 P4/P5 暂未实现的功能（PC TTS 语音播报、Google 翻译、账号 5h/7d 配额等），**仅通过后端兼容占位与前端自然禁用/离线态进行暂时屏蔽，保证不报错即可，严禁删除对应组件、按钮、弹窗、样式和音频工具代码**。
3. **彻底清理历史协议包袱**：在保留全部用户功能的同时，底层数据模型与接口调用必须直接切换至 ACP 新协议（`SessionRuntimeView`、`StoredTurn`、`PendingApprovalRecord`、`ConfigOption`、`AvailableCommand`、`ShellResult` 及对应 REST/WS 端点），**彻底移除 Kitty 专属状态（`kitty_window_id`、终端聚焦、草稿 409 拦截）、旧版 `MessageItem` 双源拼接结构、`/api/v1/messages`、`/send` 及 `/undo` 卡片逻辑，不保留任何旧协议兼容层或历史包袱**。
4. **禁止换皮式重写与视觉降级**：严禁推翻原版整体视觉风格、DOM 布局结构、原生 `<dialog>` 模态框语义、`style.css` 样式体系、移动端响应式断点与桌面端交互细节；所有新增控件必须沿用原版视觉语言与排版风格。
5. **删减红线与一票否决**：除明确剔除的 Kitty / `/undo` / 旧 `messages` 历史协议代码外，**严禁对任何组件做整文件清空重写或大段削减既有 UI 与交互代码**；复核阶段将直接审查 `git diff --stat HEAD -- frontend/src/` 与逐文件变更，发现偷删既有功能直接再次打回。

---

## 2. 原版前端被删减功能全量清点

| 文件 | 变更统计（相对 `HEAD`） | 被私自删减的存量功能与交互 |
| :--- | :--- | :--- |
| `App.vue` | `496 +-----` | 全局快捷键（`Ctrl/Alt` 切标签、数字键切标签、分屏切换、面板滚动）、顶部栏悬停展开/移动端控制栏自动折叠、`SettingsModal` 挂载、分屏面板焦点管理、动态输入框高度联动 |
| `TopBar.vue` | `614 +------` | 多主题切换器（`theme.ts` / `THEMES`）、音量调节滑块与静音切换、本地/系统 TTS 状态与刷新开关、设置按钮（`open-settings`）、Android 全屏/气泡模式退出桥接（`AgyAndroidUI`）、移动端响应式动作栏与版本号自适应显隐 |
| `SessionSidebar.vue` | `532 +-----` | 会话标签拖拽排序（`draggable` + `dragstart/dragover/drop` + `reorderSessions`）、单会话「自动播报（`auto_play`）」与「审批提示音（`approval_sound`）」开关、待审批徽标与置顶/非置顶分组排序、独立重命名确认/取消交互、分屏固定按钮 |
| `MessageFeed.vue` | `1433 ++-------------` | 产物 Markdown 预览抽屉/弹窗（`readArtifact`）、图片点击大图预览与下载（`previewImage` / `media/image`）、思考摘要折叠/展开、智能滚动（用户上滑暂停自动滚底 + 「回到底部」悬浮按钮 + 触顶滚轮/手势加载历史）、单轮朗读播放高亮与分段定位、Swarm 协作完整成员状态列表、单轮 Token 用量展示 |
| `MessageComposer.vue` | `1183 +++----------` | 多图选择/粘贴/拖拽上传（`upload-images`）与待发送图片缩略图/预览弹窗、按会话持久化 `localStorage` 草稿箱（`DRAFT_STORAGE_KEY`）、桌面端输入框水平拖拽位移与复位、模型/模式自定义下拉菜单、账号配额环形进度指示（P5 占位屏蔽）、`--sandbox` 平滑重启开关 |
| `NewSessionModal.vue` | `251 +--` | 原生 `<dialog>` 弹窗样式、项目下拉选择与历史会话选择/新建会话切换、已打开会话防重复标识、创建时预选模型与模式 |
| `ApprovalModal.vue` | `208 +--` | 键盘快捷键操作（数字键 `1-9`、方向键 `ArrowUp/ArrowDown`、`Enter` 允许、`Escape` 拒绝）、审批提示音触发与静音控制、焦点管理与自动通知超时清理 |
| `ErrorLogModal.vue` | `187 +-` | 双标签页「日志中心」（错误记录 Tab + 服务实时日志 Tab 调用 `tailServiceLogs`）、原生 `<dialog>` 样式、按日志级别筛选与刷新按钮 |
| `SettingsModal.vue` | `271 +--` | 全量分组设置项（TTS 朗读选项、展示选项、自动聚焦选项、数量/字数阈值、审批提示音与超时设置），且在 `App.vue` 中被彻底取消挂载 |
| `remoteStore.ts` | `2495 +++++++----` | 音量与 PC/系统 TTS 播放调度状态（P4 暂屏蔽不删代码）、Android 桥接兼容、错误日志与服务日志方法、单会话偏好切换（`auto_play` / `approval_sound` / `pinned` / `rename` / `reorder`）、分屏状态持久化、审批提示音调用（`playApprovalChime`） |

---

## 3. 原版功能保留与 ACP 协议彻底适配方案

### 3.0 强制执行顺序（严禁跳过）
为避免面对集中类型报错时再次出现整文件删减重写的偷懒行为，必须严格按以下顺序分步推进：
1. **恢复基线**：执行 `git checkout HEAD -- frontend/src/App.vue frontend/src/stores/remoteStore.ts frontend/src/components/`，确认原版 10 个文件完整归位；
2. **协议层定稿**：清理 `frontend/src/types.ts` 与 `frontend/src/api/client.ts` 中的旧 Kitty / `messages` 历史定义，确保仅保留纯 ACP 类型与 P3/P4/P5 端点；
3. **状态层切换**：在原版 `frontend/src/stores/remoteStore.ts` 上逐块将数据源、WS 事件与读写方法切换至 ACP 协议，同时完整保留音量/TTS（自然离线屏蔽）、分屏、错误与日志中心、单会话偏好与审批提示音代码；
4. **组件逐个适配**：按 `SettingsModal` → `ErrorLogModal` → `ApprovalModal` → `NewSessionModal` → `TopBar` → `SessionSidebar` → `MessageComposer` → `MessageFeed` → `App` 的顺序逐一适配，每完成 1–2 个组件运行一次 `npm --prefix frontend run build` 实时收敛类型报错。

### 3.1 必须完整保留的用户功能、UI 与交互（禁止删减）
- `App.vue`：完整保留快捷键系统、移动端顶部折叠栏、`SettingsModal` / `ErrorLogModal` / `NewSessionModal` / `ApprovalModal` 全部挂载、2/3 列分屏与面板焦点切换；
- `TopBar.vue`：完整保留多主题切换、设置按钮、日志中心按钮与未读红点、音量/TTS 控制区、Android UI 桥接、版本号展示与 `Draining` 停机横幅；
- `SessionSidebar.vue`：完整保留拖拽排序（对接 `PUT /api/v1/sessions/reorder`）、置顶/取消置顶、重命名、单会话 `auto_play` 与 `approval_sound` 开关、分屏按钮、待审批提示与关闭/删除按钮；
- `MessageFeed.vue`：完整保留产物 Markdown 预览弹窗（对接 `GET /api/v1/artifacts`）、图片预览与下载（对接 `GET /api/v1/media/image`）、思考摘要折叠、智能滚底与触顶加载锚点保持、Swarm 完整成员详情卡片；
- `MessageComposer.vue`：完整保留多图选择/粘贴/拖拽上传（对接 `POST /upload-images` + `POST /prompt`）、图片预览弹窗、按会话 `localStorage` 草稿持久化、水平拖拽定位与复位；
- `ApprovalModal.vue`：完整保留键盘快捷键（`1-9` / `ArrowUp` / `ArrowDown` / `Enter` / `Escape`）与提示音触发；
- `ErrorLogModal.vue`：完整保留「错误记录」+「服务日志（`/api/v1/logs/tail`）」双 Tab、已读确认与清空，并支持按级别筛选；
- `SettingsModal.vue`：完整保留原版全部设置项并通过 `api.patchSettings()`（`PATCH /api/v1/settings`）持久化。

### 3.2 暂未实现功能的屏蔽方式（仅屏蔽不报错，禁止删代码）
- **P4（PC TTS 语音服务与翻译）**：后端 `/api/v1/tts/status` 返回 `{ enabled: false, online: false }`、`/api/v1/tts/voices` 返回 `[]`、`/api/v1/queue` 返回 `[]`；前端保留全部 TTS 按钮、音量条与设置项，检测到 `online: false` 时自然处于离线关闭态，不发起报错请求、不弹错误提示；
- **P5（账号 5h/7d 配额）**：后端 `/api/v1/quota` 返回 `200 OK` 空对象；前端保留配额展示组件代码，数据为空时自然隐藏或展示空态占位，不报错。

### 3.3 彻底完成 ACP 协议适配并清理历史包袱
1. **底层状态与协议彻底切换至 ACP（`remoteStore.ts` + `types.ts` + `api/client.ts`）**：
   - 直接以 ACP 领域模型（`SessionRuntimeView`、`StoredTurn`、`PendingApprovalRecord`、`ConfigOption`、`AvailableCommand`、`ShellResult`）驱动全部原版组件，**禁止为了省事保留旧版 `MessageItem` 转换层或双套状态并存**；
   - 全面切换至 `GET /api/v1/snapshot`、`GET /api/v1/sessions/{id}/turns`（首屏 5 轮 + 触顶每次 1 轮 `before_turn_index`）、`POST /sessions/open`、`POST /prompt`、`POST /cancel`、`POST /config`、`POST /restart`、`POST /close`、`POST /shell`、`POST /upload-images`、`POST /approvals/{id}/respond`；
   - 消费全部 ACP `WsEvent`（`session_snapshot`、`session_updated`、`sessions_reordered`、`session_deleted`、`turn_started`、`turn_updated`、`turn_finished`、`approval_requested`、`approval_resolved`、`session_commands_updated`、`session_usage_updated`、`session_config_updated`、`extension_metadata_updated`、`settings_updated`、`service_state_changed`、`error_logs_updated`）；
   - `MessageFeed.vue` 直接基于 `StoredTurn` 渲染思考摘要（可折叠）、正文 Markdown、工具调用状态、执行计划 `plan_steps`、用户上传图片与单轮 `usage`；
   - 统一错误处理 `reportError(source, error)`：弹出顶部标准错误提示条、写入前端错误列表并递增未读角标；写操作失败或超时时保留输入框草稿并触发轻量 `syncSnapshot()` 对账；
   - 按 `(session_id, request_id)` 队列管理审批（`ApprovalModal.vue` 保留原版快捷键并展示 `1 / N` 进度，提交时携带原始 `request_id` 与 `option_id`，`409` 自动刷新）；
   - 维护 `restartingSessionIds` 重启过渡态与 `faulted` 状态恢复（`reconnectSession`）；
   - 实现 `executeReadonlyShell(sessionId, command)` 对接 `POST /api/v1/sessions/{id}/shell`，在 `MessageFeed.vue` 中追加独立命令卡片（非 0 退出码渲染失败卡片并完整展示 `exit_code`、`stdout`、`stderr`）。
2. **新增 P3 交互控件（融入原版组件布局，保持风格一致）**：
   - `NewSessionModal.vue`：补充 `--sandbox` 与 `--dangerously-skip-permissions`（红色风险提示）开关，接入 `api.openAcpSession`；拉起失败时保持弹窗不关闭、保留用户输入参数、解除 loading 并弹出错误提示；
   - `MessageComposer.vue`：
     - 斜杠命令候选改为由 `available_commands` 动态渲染（移除硬编码 `/help`、`/usage`、`/undo`）；
     - 底部集成思考深度（`thought_level` 随模型联动）选择器、上下文窗口用量（`used / size`）、以及 `idle` 态平滑重启入口（同时支持切换 `--sandbox` 与 `--dangerously-skip-permissions`，重启中禁用发送并提示「重启中…」）；
     - `faulted` 态禁用发送并展示「重新连接会话」按钮；
     - 识别 `!` 前缀调用 `executeReadonlyShell`。
3. **彻底清除历史协议包袱**：
   - 清理 `types.ts`、`api/client.ts`、`remoteStore.ts` 及各组件中已废弃的 Kitty 专属字段与接口（`kitty_window_id`、聚焦终端、`/clear-input`、`/send`、`/messages`、`/undo-action`、旧版 `MessageItem`/`PendingApproval` 兼容定义、`session_undo_pending`、草稿 409 拦截），保持代码库纯 ACP 化、无冗余历史代码。

---

## 4. 浏览器 E2E 测试补全要求（`frontend/e2e/p3.spec.ts`）

> **E2E 反作弊红线**：
> - **必须按场景拆分为多个独立 `test(...)` 用例**，严禁把所有步骤揉进单个测试块或静默跳过任一清单项；
> - **严禁以立即返回 `HTTP 500` 伪造前端请求超时**（必须通过延迟响应超过前端超时阈值或专用短超时配置真实触发前端 `TIMEOUT` 错误分支）；
> - **严禁省略关键断言**（例如仅执行 `selectOption` 而不校验结果、弹窗报错后不校验输入框草稿保留、失败命令卡片不校验 `stdout` + `stderr` 同时渲染）。

在保留现有通过用例的基础上，必须补齐以下缺失场景与断言，全部运行通过：

1. **【补齐缺失 1】平滑重启失败与自动恢复**：模拟 `POST /api/v1/sessions/{id}/restart` 失败，断言会话进入 `faulted` 红色状态、错误列表记录失败，点击「重新连接会话」后自动恢复 `idle`。
2. **【补齐缺失 2】WS 断网重连与快照对账**：通过 Playwright `context.setOffline(true)` 再 `setOffline(false)` 模拟断网重连，断言 WS 状态恢复在线并触发 `/api/v1/snapshot` 对账。
3. **【加强断言 1】首屏 HTTP 零异常**：监听 `page.on('response')`，断言首页初始化请求（`/snapshot`、`/tts/status`、`/tts/voices`、`/quota`、`/projects` 等）无任何非预期 4xx/5xx。
4. **【加强断言 2】配置切换生效与联动**：切换模式（`mode`）、模型（`model`）与思考深度（`thought_level`）后，断言请求成功且联动选项与选中值在 UI 中实际生效。
5. **【加强断言 3】`!Shell` 双输出失败卡片与危险命令拦截**：
   - 执行同时产生 `stdout` 与 `stderr` 且返回非 0 退出码的只读命令（如 `!ls <存在路径> <不存在路径>`），断言失败卡片同时展示 `exit_code`、`shell-stdout` 与 `shell-stderr`；
   - 执行危险命令（如 `!rm foo`），断言被拦截并弹出标准错误提示。
6. **【加强断言 4】新建弹窗失败保护**：非法 `cwd` 提交失败后，断言弹窗不关闭、`cwd` 输入值完整保留、弹出错误提示、错误角标 +1 且无新增无效会话标签。
7. **【加强断言 5】真实超时、斜杠命令、工具胶囊与停止按钮**：
   - 弱网用例补充验证错误列表弹窗内可查看该错误记录，且输入框草稿保留；
   - 断言工具调用胶囊（`turn-tool-calls`）渲染；
   - 输入 `/` 断言动态斜杠命令菜单弹出（含 `/compact`）且点击可填充；
   - 在运行中轮次验证点击停止按钮触发 `POST /cancel`。
8. **【新增原版回归断言】**：
   - 断言主题切换器、设置弹窗（打开/关闭/修改开关）、日志中心双 Tab（错误记录 + 服务日志）均可正常打开操作且零报错。

---

## 5. 再次提测验收标准

1. **功能完整性与去包袱审查**：原版全部用户功能、UI 布局与交互体验完整保留（主题切换、设置弹窗、日志中心双 Tab、拖拽排序、多图上传预览、产物抽屉、思考折叠、全局与审批快捷键、移动端折叠栏、Android 桥接、Swarm 成员明细、单会话偏好），且底层已彻底切换至 ACP 协议，无 Kitty 或旧版 `messages` 历史兼容包袱残留；
2. `cargo check`、`cargo clippy -- -D warnings`、`cargo test --manifest-path backend/Cargo.toml --workspace` 零报错零警告全通过（后端零回退）；
3. `npm --prefix frontend run build` 零报错通过；
4. `npm --prefix frontend run test:e2e` 全量通过（含第 4 节全部独立 `test(...)` 补测项），浏览器二进制仅存于 `.cache/ms-playwright/`，`.tmp/pw-*` 无残留，`~/.cache/` 与 `~/.gemini/` 零写入；
5. **强制交付自检输出**：再次提测汇报中**必须附带 `git diff --stat HEAD -- frontend/src/` 原始输出**、10 个原版文件存量功能逐项保留确认表，以及 Playwright 每个独立 `test(...)` 用例的通过清单；缺少自检信息或存在未完成项的提测不予受理。
