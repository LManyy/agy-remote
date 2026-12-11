# P2 `agy acp --stdio` 真实协议采样报告

> 采样时间：2026-12-11  
> 采样版本：`agy 1.5.28`（`Antigravity ACP Server 1.5.28`）  
> 原始逐帧 NDJSON 存档目录：`.tmp/acp_samples/`（保留完整 `tx`/`rx`/`stderr` 原始帧，后续编写协议结构体与 Mock 单测直接复用，无需重复采样）

---

## 1. 采样文件索引

| 文件 | 覆盖场景 | 结果摘要 |
| :--- | :--- | :--- |
| `.tmp/acp_samples/s1_s2_s3_multi_turn.jsonl` | S1 `initialize` + S2 `session/list` / `session/new` + S3 两轮上下文对话 | 全量成功，返回完整能力、历史会话列表、两轮对话与 Token 用量 |
| `.tmp/acp_samples/s2_session_load_replay.jsonl` | S2 跨进程 `session/load` 重载新会话 + 第 3 轮续接 | 回放 7 条事件，第 3 轮准确记住前两轮上下文 |
| `.tmp/acp_samples/s4_permission_and_tools.jsonl` | S4 工具调用（`run_command`）+ 反向 `session/request_permission` | 完整捕获审批请求（字符串 `id: "1"`）与批准后工具完成流 |
| `.tmp/acp_samples/s5_cancel.jsonl` | S5 运行中 `session/cancel` + 取消后新提问恢复 | 立即返回 `stopReason: "cancelled"`，随后新一轮正常返回 `end_turn` |
| `.tmp/acp_samples/s6_s7_mode_model_commands.jsonl` | S6 模式/模型/配置切换 + S7 斜杠命令 + 非法参数/会话错误帧 | 全量捕获 `set_mode`、`set_config_option`、`set_model`、错误码与斜杠命令差异 |
| `.tmp/acp_samples/s9_long_session_load.jsonl` | S9 当前真实长会话（`83fc51ee-...`）只读 `session/load` | 耗时 `4.817s`，完整回放 156 条结构化历史事件（未发新 `prompt`） |
| `.tmp/acp_samples/s10_image_prompt.jsonl` | S10 多模态图片 `session/prompt` | `{"type":"image","data":"<base64>","mimeType":"image/png"}` 生效，准确识别纯红图 |
| `.tmp/acp_samples/s11_deny_and_ask_question.jsonl` | S11 审批拒绝（`deny`）+ `ask_question` 工具 | 拒绝后推送 `tool_call_update(status:"failed")`；`ask_question` 无反向 RPC，转为正文提问 |
| `.tmp/acp_samples/s12_resume_fork_close.jsonl` | S12 `session/resume` / `session/fork` / `session/close` | `resume` **不回放历史**（仅下发命令与标题）；`fork` 返回新 `sessionId`；`close` 返回 `{}` |
| `.tmp/acp_samples/s13_plan_thought_undo.jsonl` | S13 `thought_level` 切换 + `update_steps` + `/undo` | `thought_level` 切换生效；`update_steps` 走 `tool_call`；`/undo` 为 TUI 本地命令 |
| `.tmp/acp_samples/s14_sandbox_flag.jsonl` / `s14_skip_permissions_flag.jsonl` | S14 `--sandbox` 与 `--dangerously-skip-permissions` | 两者均正常启动与 EOF 退出；`--dangerously-skip-permissions` 下 `request_permission` 为 0 |
| `.tmp/acp_samples/s15_concurrent_permissions.jsonl` | S15 单轮并行 2 条需审批命令（延迟 1.5s 回复第 1 条） | `agy 1.5.28` 服务端**串行逐条**下发审批（回复 `id:"1"` 后 0.25s 才发出 `id:"2"`） |

---

## 2. 关键协议事实与字段核实

### 2.1 `initialize` 能力声明
- 协议版本：`protocolVersion: 1`
- 服务端信息：`agentInfo: { name: "Antigravity ACP Server", version: "1.5.28" }`
- 核心能力（`agentCapabilities`）：
  - `loadSession: true`（同时下发 snake_case `load_session: true`）
  - `promptCapabilities: { image: true, audio: true, embeddedContext: true }`
  - `sessionCapabilities: { resume: {}, close: {}, load: {}, list: {}, additionalDirectories: {}, fork: {} }`
  - `mcpCapabilities: { http: true }`
  - `_meta.antigravity`: `{ tier: true, systemPrompt: { append: true }, autoReview: true }`

### 2.2 历史会话列表与长会话回放（`session/list` & `session/load`）
1. **`session/list` 原生可用**：
   - 请求：`{"method": "session/list", "params": {"cwd": "..."}}`
   - 响应：`result.sessions[]`，每项含 `sessionId`、`cwd`、`title`、`updatedAt`（注意：部分早期会话 `updatedAt` 可能为零值 `"0001-01-01T00:00:00Z"`，排序与展示需兼容）。
2. **`session/load` 完整回放历史**：
   - 对当前真实长会话（`83fc51ee-b26d-4a73-9ca5-04e5bf162b0f`）只读加载耗时 `4.817s`，回放 **156 条** `session/update` 通知：
     - `user_message_chunk` (23)
     - `tool_call` (78)
     - `agent_thought_chunk` (30，含 `messageId: "step-N"`)
     - `agent_message_chunk` (22)
     - `available_commands_update` (1)
     - `usage_update` (1，`used: 223450, size: 1048576`)
     - `session_info_update` (1，`title: "框架设计讨论"`)
   - 同时在 `session/load`（及 `session/new`）的 `result` 中直接返回完整的 `models`、`modes`、`configOptions`（`model` / `thought_level` / `mode`）与 `_meta.antigravity.tier`。

### 2.3 对话轮次与用量（`session/prompt` & `session/cancel`）
- 正常完成返回：`result: { stopReason: "end_turn", usage: { inputTokens, outputTokens, cachedReadTokens, cachedWriteTokens, thoughtTokens, totalTokens } }`；
- 取消中止返回：`result: { stopReason: "cancelled", usage: { ... } }`，取消后可直接发起下一轮 `session/prompt` 恢复正常；
- 执行期间异步推送 `usage_update: { used, size }`（上下文窗口已用 Token / 上限 `1048576`）与 `session_info_update: { title }`。

### 2.4 工具调用与反向权限审批（`session/request_permission`）
- 工具状态流转：`tool_call(in_progress)` → `tool_call_update(pending)` → **反向 RPC `session/request_permission`** → `tool_call_update(in_progress)` → `tool_call_update(completed, rawOutput, content)`。
- **重要细节**：`session/request_permission` 由 Agent 主动下发的 JSON-RPC `id` 为**字符串**（如 `"id": "1"`），`acp-core` 必须原样保留 `JsonRpcId` 类型（`Number` / `String`）回传响应。
- 响应格式（已实测生效）：
  ```json
  {
    "jsonrpc": "2.0",
    "id": "1",
    "result": {
      "outcome": { "outcome": "selected", "optionId": "allow" }
    }
  }
  ```

### 2.5 模式、模型与思考深度切换
- `session/set_mode`（`{ sessionId, modeId }`）：返回 `{}`，推送 `current_mode_update` 与 `config_option_update`；非法模式返回 JSON-RPC Error `code: -32602, message: "Unknown mode: ..."`。
- `session/set_config_option`（`{ sessionId, configId, value }`，支持 `configId = "model" | "thought_level" | "mode"`）：直接返回更新后的完整 `configOptions` 并推送 `config_option_update`。
  - **关键联动**：不同模型的 `thought_level` 可选项动态变化（例如 `gemini-4-neon` 含 `low/medium/high/xhigh`，切到 `gemini-4-carbon` 后自动变为 `low/medium/high`），前端与后端必须以服务端返回的最新 `configOptions` 为准，不可硬编码。
- `session/set_model`（`{ sessionId, modelId }`）：返回 `{}` 并同步推送 `config_option_update`。

### 2.6 斜杠命令边界（重要纠偏）
- `available_commands_update` 动态下发 17 个后端可用斜杠命令（`goal`、`compact`、`schedule`、`browser`、`plan`、`grill-me`、`teamwork`、`learn`、`boost` 及已安装 skill 命令等）。
- **`/help`、`/usage` 属于 TUI 本地拦截命令**，在 ACP 中直接作为 `prompt` 发送会被当作普通对话交给模型回答；因此 ACP 模式下**不得转发 `/help`、`/usage` 给 Agent**，应直接由前端读取 `available_commands` 与 `usage_update`（及后续 P3 配额扩展）展示。
- **`/compact` 原生支持**；`/btw` 在 ACP 下会被当成普通对话轮次执行，无独立旁路浮层。

### 2.7 错误码与进程退出行为
- 无效会话 ID：`code: -32002, message: "Session not found: ..."`；
- 无效参数（如未知模式）：`code: -32602, message: "Unknown mode: ..."`；
- 关闭 `stdin`（EOF）退出耗时：全部真机实测均在 **`0.60s – 1.22s`** 内以退出码 `0` 经 `stdin_eof` 干净退出，完全匹配 P1 `ManagedProcess` 阶梯回收机制。

### 2.8 补充采样核心发现（S10–S14）
1. **图片多模态输入（S10）**：`session/prompt` 的 `prompt` 数组直接支持 `{"type": "image", "data": "<base64>", "mimeType": "image/png"}`，与 `{"type": "text", "text": "..."}` 混排发送，实测准确识别图片内容。
2. **审批拒绝与 `ask_question`（S11）**：
   - 审批回传 `{"outcome": {"outcome": "selected", "optionId": "deny"}}` 后，工具推送 `tool_call_update(status: "failed", rawOutput: "permission check failed ...")`，Agent 随后正常回复并 `end_turn`；
   - `ask_question` 在 `agy 1.5.28` ACP 模式下**不会发起 `session/request_permission` 反向 RPC**，仅推送 `tool_call(name: "ask_question")` 后由模型以正文提问结束本轮，后端无需为其挂起审批弹窗。
3. **`session/resume` vs `session/load` 与 `fork`/`close`（S12）**：
   - `session/resume` **不回放历史消息**，仅下发 `available_commands_update` 与 `session_info_update`；因此「重启子进程接管已有会话（如切换 `--sandbox`）」应使用 `session/resume`，首次拉取未缓存历史会话使用 `session/load`；
   - `session/fork` 返回新 `sessionId`；`session/close` 返回 `{}`。
4. **`thought_level`、执行计划（`update_steps`）与 `/undo`（S13）**：
   - `session/set_config_option(configId: "thought_level", value: "low")` 立即返回更新后的 `configOptions` 并推送 `config_option_update`；
   - 执行计划通过 `tool_call` / `tool_call_update`（`name: "update_steps"`, `args: { "steps": [{ "title", "status" }] }`）透出，而非独立的 `sessionUpdate: "plan"` 帧；
   - `/undo` 属于 TUI 本地命令，在 ACP `session/prompt` 中发送仅由模型回复无法执行，ACP 模式下不应转发 `/undo`。
5. **进程启动级开关（S14）**：
   - `--sandbox` 与 `--dangerously-skip-permissions` 均通过 `agy acp --stdio <flags>` 生效，不支持热切换；
   - `--dangerously-skip-permissions` 实测执行 `echo skip-perm-ok` 期间 `session/request_permission` 次数为 `0`，自动放行。
6. **单轮多工具审批下发顺序（S15）**：
   - 单轮同时发起 `echo parallel-cmd-1` 与 `echo parallel-cmd-2`，故意延迟 `1.5s` 回复第 1 条审批（`id: "1"`）期间未收到第 2 条；回复 `id: "1"` 后 `0.25s` 才收到第 2 条审批（`id: "2"`）；
   - 说明 `agy 1.5.28` 服务端内部串行逐条下发审批；后端与前端仍保持按 `request_id` 队列管理，同时兼容串行与并发多条审批的标准 ACP Agent。
