# Codex ACP 与 agy-remote 兼容性结论

2026-12-13。适用范围为 agy 1.5.28、@agentclientprotocol/codex-acp 2.14.1、Codex CLI 0.177.4、ACP v1。本文记录协议实测及后续设计建议。项目尚未接入 Codex。版本、账号、模型或客户端能力变化时，优先复核受影响的场景。

## 证据与边界

- [agy 采样](p2-acp-samples.md)及本地 `.tmp/acp_samples/s16_concurrent_prompt.jsonl`。
- [Codex 基础采样](codex-acp-samples.md)和[提问与追加补采](codex-acp-input-samples.md)。共 46 个 JSONL、1,891 条记录。下文短名对应 `.tmp/codex_acp_samples/<短名>.jsonl`，行号从 1 起。index.json 和 supplement.json 分别记录两批样本的事件行号、RPC 配对和 SHA-256。
- 本地归档为 `.tmp/codex-acp-v1-20261213.tar.gz` 和 `.tmp/codex-acp-v1-20261213-input.tar.gz`。Git 不跟踪 .tmp，清理或迁移前需另存。用同目录 timeline.py、inspect_frames.py 可离线查看时序和输出。
- “未观察到”限于本轮握手、配置和行为。未点验的菜单、未执行的高权限操作与真实成功的调用分开记录。本文中的 UI、数据库和实现方案均为后续评估依据。

## 默认配置与权限

31 次成功的 session/new 均返回下表的 Codex 初始值。测试使用独立 CODEX_HOME，未指定模型。其他环境应读取 session/options 和会话实际返回的 configOptions，不能硬编码样本值。extended_load 出现历史模型与恢复模型不同的警告，恢复后应重新核对配置。

| 功能 | Codex 初始值 | 与现有实现的关系 |
|---|---|---|
| model | gpt-6.3-astra | 复用模型菜单。set_config_option 用裸模型名，set_model 用模型名[effort]，裸名实测 -32603 |
| reasoning_effort | low | 对应 agy 的 thought_level，直接发送 thought_level 返回 -32602 |
| mode | agent | 权限下拉框读取原生选项。直接发送 agy 的 auto 返回 -32602 |
| collaboration_mode | default | /plan 在 default 与 plan 间切换，与权限独立。agy 的 plan 是 mode 选项 |
| fast-mode | off | 观察到配置项，未验证加速效果、计费或所有模型支持情况 |

Codex 权限选项为 read-only、workspace-write、agent、agent-full-access。前两项已切换，agent 为本次默认，完全访问仅确认选项存在。原生命令列表未下发 /permissions，界面用 mode 控件提供权限选择。隐藏 agy 的沙箱和跳过审批启动开关，不透传 agy 参数。依据 s02、config、model、commands。

## 运行中发送方式

| 场景 | 实测行为 | 对项目的要求 |
|---|---|---|
| Codex 排队 | overlap 第 27 行发送第二个 session/prompt，第 41 行首轮结束，第 42 行再次 active。先回答 FIRST 后回答 SECOND | 首轮继续收取输出。下一轮开始后再切换归属，不提前归档 |
| Codex 立即追加 | inject 第 32–34 行工具调用期间发送 _session/steering，收到 injected，首轮最终答 INJECTED | 保留当前轮次。injected 表示已交付，不保证指令完成或当前工具被中断 |
| Codex 空闲竞态 | inject 第 10–11 行指定 _meta.steering.idleBehavior 为 promptRequired，得到 promptRequired/noRunningTurn。第 50–51 行省略该参数则 startedNewTurn | 明确空闲策略。只有确认未注入时才转普通发送，超时不能盲目重发 |
| agy 并发提示 | S16 第 10–11 行第二条 session/prompt 发出约 8 ms 后首请求 end_turn。第 14–69 行继续输出旧任务，第 71 行输出 STEER_OK，第 73 行第二请求结束 | 支持运行中直接提交。不能据此保证立即打断或独立排队。握手和配置中未发现原生排队切换或 Codex 式 steering 回执 |

### 开关与数据保存建议

- 运行中使用一个会话级开关，在“立即追加”和“排队发送”间切换。空闲时统一走 session/prompt。切换只影响之后发送的消息。建议默认立即追加以延续项目习惯，默认值尚未确认。
- 两端均未暴露可持久化该偏好的配置项。建议 sessions 增加 send_mode，取值 immediate 或 queued，按已确认的 SessionKey(session_type, session_id) 保存并向多端同步。不要混用权限字段 mode_id。
- 首期无撤回、编辑或重排需求。Codex 优先用原生排队，需按请求跟踪待执行轮次。agy 若也要排队，在 SessionActor 内按会话 FIFO 暂存，前一轮结束再发。内存队列随进程退出丢失，开关偏好与待发消息的持久性分开处理。
- [现有发送逻辑](../backend/crates/remote-server/src/session/handle_command.rs#L212) 会把旧轮归档为 superseded。Codex 两条路径都不能直接沿用。多条排队、取消后的剩余队列、混用立即追加、断线及失败重试仍需专测。

## 审批、同步提问、异步提问

三种交互独立于用户发送方式。提问需声明 clientCapabilities.elicitation.form = {}。按请求和事件判断，不按问题文字、截图样式、模型名或计划模式推断。

| 类型 | 识别依据 | 实测及界面建议 |
|---|---|---|
| 工具权限审批 | session/request_permission，返回选定 optionId | approve、parallel_retry。命令与文件编辑可触发审批。命令参数见 rawInput，文件见 locations。两条审批可同时未决，数字 ID 0 有效。复用审批框 |
| 同步提问 | elicitation/create，q_sync5 出现 toolCallId、required 和 waitingOnUserInput | 等待填写。block_send 中另发 prompt 只排队，不能替代表单回答。block_cancel 中 session/cancel 触发 $/cancel_request，需撤销对应问题 |
| 异步提问 | elicitation/create，params._meta.codex.delivery 为 async | q_async_late 在回答前继续调用工具。q_idle 在原轮结束后回答会再次 active，无第二次客户端 prompt。用可折叠问题卡片，保留到回答、撤销或失效 |
| 普通正文提问 | 仅 agent_message_chunk | 作为对话文本显示，不能根据文字伪造表单 |

- q_multi 实测一个表单多题，q_note 实测其他选项和自定义文字。按 requestedSchema.properties 的原键提交 result.action 和 content。q_decline、q_cancel 表单拒答和取消后均收到 end_turn，不等同停止任务。
- q_mixed 证明待审批与异步提问能并存，拒绝工具后仍可回答问题。独立计数，按连接实例、会话及原始 RPC ID 关联。客户端切换或重连时建议从后端快照恢复有效请求。
- re_q_multi、re_q_idle 回放异步回答为用户文本，re_q_sync5 未单独回放同步答案。async_disconnect 后新进程 resume/load 未重发未答表单。旧连接销毁后应禁用旧操作。仅 WebSocket 断开尚未实测。
- 同步待答时进程断开、自动超时、子代理表单仍未验证。q_child 仅见子代理报告工具不可用。不要把所有缺少 async 标识的表单都认定为阻塞。

## 其他能力与兼容性

| 领域 | 支持情况及限制 | 样本 |
|---|---|---|
| 通信与进程 | stdio JSON-RPC v1 可复用。独立构造 codex-acp 启动参数。进程树异常退出清理仍需验收 | s00_clean、s02 |
| 认证和网络 | 未登录时 list/new 返回 -32000。断网可在错误正文后返回 end_turn，需检查错误事件 | s00_clean、s01 |
| 会话 | new、list、load、resume、fork、close、set_title 成功。load 回放，resume 不回放正文。可按 cwd 分组，分页未验证 | load、resume、model |
| 占用与清理 | 第二写入者收到 -32600、thread_active_writer。不存在或非法 ID 的测试返回 -32603。错误不作删除依据，agy 外部删除扫描仅限 AGY | ownership、history、config |
| 消息及图片 | 支持流式文本、图片和思考摘要。图片历史以 Markdown data URI 文本回放，同一 messageId 的多块需合为一轮 | tools、replay、block_send |
| 计划 | /plan 切换成功。未捕获独立 plan 或 plan_update，不能假定 agy 的 update_steps 可直接复用 | commands、plan、extended |
| 子代理 | 声明 subagents 后收到 subagent_update、session_message。父子共享连接，按外层 sessionId 分流。独立展示，不实现 /swarm | children、q_child |
| 用量 | usage_update 的 used/size 为上下文用量，quota/status 的 pools/meters 为账号额度，分开展示 | s02、config |
| 命令 | /status、/mcp 查询、/skills、/plan、/compact、/rename 已执行。/goal 只测无参提示。review 系列、动态 Skill 仅见菜单，未测试执行。/logout 不开放 | s02、commands、goal |
| 项目独有功能 | !Shell、TTS、翻译、分屏及 Android 通知可沿用框架，未做双 Agent 集成验收。agy 专属产物、数据库监控、Skills 不自动移植 | 项目源码静态评估 |

优先沿用现有 ProcessSpec、ManagedProcess、AcpClient 和 AgentExtension，不新增 codex-ext。NoopExtension 默认不提供媒体读取，需要复用通用路径校验。会话类型贯穿数据库、内存、HTTP、WebSocket、前端与 Android。会话日志带会话类型与 ID，进程日志带进程类型、PID 和实例标识。上述方案不代表业务代码已修改。
