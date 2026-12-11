# Codex ACP 用户提问与运行中追加实测

2026-12-13，沿用 [首轮环境](codex-acp-samples.md) 和独立测试目录，Codex ACP 2.14.1、CLI 0.177.4、ACP v1。初始化额外声明 `clientCapabilities.elicitation.form = {}` 和 `subagents = {}`。下列样本名对应 `.tmp/codex_acp_samples/<名称>.jsonl`，行号从 1 起。

## 两种提问

| 样本 | 实测结果 |
|---|---|
| q_sync5 | gpt-5.6-luna 计划模式。收到 elicitation/create，包含 toolCallId、required、autoResolutionMs=null。状态 activeFlags 出现 waitingOnUserInput，答 Blue 后继续。 |
| q_multi | 默认模型计划模式。一次异步表单两道题，按属性键提交，返回 Blue, Large。计划模式不保证同步。 |
| q_note | 选择 None of the above，同时填写对应 user_note，模型采用 Amber。 |
| q_async_late | 第 31 行发出异步表单，第 33 行调用读取工具，第 37 行才收到回答，最终同一轮输出文件内容和 Blue。 |
| q_idle | 第 21 行原 prompt 已 end_turn，第 23 行提交表单后自动 active，再输出 Blue 并恢复 idle。客户端未发送第二条 prompt。 |
| q_decline、q_cancel | 表单分别回 action=decline、cancel，两个 prompt 均以 end_turn 结束。表单取消和轮次中断分开处理。 |
| q_mixed | 异步表单 ID 0 未决时，收到审批 ID 1。拒绝命令后本轮 cancelled，随后回答原表单仍触发新一轮。测试文件未创建。 |
| q_child | 子代理成功运行，但报告异步提问工具不可用，没有收到子代理表单。不能据此推断其他模型或版本的行为。 |

两类提问都通过 `elicitation/create` 反向请求到达，回包使用原始 RPC ID 和 `result.action`，接受时带 `content` 对象。异步样本含 `params._meta.codex.delivery = "async"`。同步样本结合等待标记识别，不能仅从缺少 async 推断所有表单都阻塞。工具审批另走 `session/request_permission`。不要从正文匹配选项或解析成审批。关联键需要连接实例、会话类型、会话 ID 和原始请求 ID，数字 0 有效。

## 运行中追加

inject 第 10–11 行空闲时用 `_session/steering`，指定 `_meta.steering.idleBehavior = "promptRequired"`，得到 promptRequired/noRunningTurn。第 32–34 行在工具调用期间以同样方法追加，得到 injected，原轮次最终输出 INJECTED。第 50–51 行空闲时省略该参数，返回 startedNewTurn。注入成功只确认输入已交给当前轮，执行结果仍需观察后续输出。

overlap 第 27 行在工具调用中发送第二个普通 session/prompt。第 41 行前一请求 end_turn 后才再次 active，分别回答 FIRST、SECOND。block_send 第 24–26 行在同步问题未答时发送新 prompt，仍需单独回复表单，拒答后第一轮输出 STOP，第二轮才输出 SECOND。该文件还捕获了 agent_thought_chunk。block_cancel 在同步提问时发送 session/cancel，适配器通过 $/cancel_request 撤销 requestId=0，prompt 返回 cancelled。

当前 remote-server/src/session/handle_command.rs 的 on_send_prompt 会把旧轮次归档为 superseded。对 Codex 建议保留当前轮，普通追加在下一轮开始后切换，立即追加按 injected 记入本轮。需要可撤回的队列时，在客户端或后端持有待发消息，等上轮结束再发送。不要对已发出的 ACP 请求承诺可单条撤回。

## 回放与恢复

re_q_multi 和 re_q_idle 将异步回答作为 user_message_chunk 文本回放，多道题的回答合在一个引用块中。re_q_sync5 没有独立的用户表单回答块。三份回放均未重新发出 elicitation/create，历史文本不能作为可操作表单。form_disconnect 首次尝试只获得文本问题，form_after_resume 和 form_after_load 为普通文本对照组。

## UI 建议（待批准）

- 复用 MessageComposer 的 mode 下拉框，Codex 标为“权限”，展示原生选项及说明。计划模式另设独立开关，绑定 collaboration_mode。隐藏 agy 专属重启参数，推理强度读取 reasoning_effort。
- 同步提问显示“等待回答”，异步提问显示可折叠的问题卡片，不阻止输入、审批或切换会话。支持多题、选项、补充文字。等待回答和待审批独立计数，处理撤销、跨端已答及失效状态。
- 运行中提供“排队发送”和“立即追加”。收到 injected 后显示“已追加到本轮”，不要显示“已执行”。若希望限定本轮，显式设置 idleBehavior；切换到空闲时保留草稿，由用户决定是否新发。

## 补采归档

pending_disconnect 及 pending_after_* 是第二组普通文本对照，未触发同步表单。async_disconnect 在收到异步表单后关闭进程输入，async_after_resume 和 async_after_load 均未重新发起表单，load 只回放问题文字。该测试为 ACP 进程断开，未模拟仅 WebSocket 断开。建议后端进程仍在时通过快照恢复未决请求，连接已销毁则将旧表单标为失效。

25 个 JSONL，865 条记录，11 次 elicitation/create。block_cancel 的反向请求 0 已被撤销，async_disconnect 的请求 4 和反向请求 0 因主动断开未配对。supplement.json 记录每份文件的行号、事件和 SHA-256。归档位于 `.tmp/codex-acp-v1-20261213-input.tar.gz`，不含登录文件。离线查看可运行 `python3 timeline.py q_idle.jsonl overlap.jsonl inject.jsonl`。首轮 index.json 仅索引原 21 个文件，勿对混合目录直接运行首轮 index.py。
