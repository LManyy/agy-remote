# Codex ACP v1 实测记录

2026-12-13，Linux x86_64，Node 26.3.1，@agentclientprotocol/codex-acp 2.14.1，配套 Codex CLI 0.177.4。客户端按 agy-remote 当前 initialize 参数，fs 读写及 terminal 均为 false，仅 children 额外声明 plan 和 subagents。使用独立 CODEX_HOME、合成输入和测试工作目录，登录态来自本机。未读取生产会话。

## 样本索引

本地目录 `.tmp/codex_acp_samples/`。每个文件名追加 `.jsonl`。每行保存 Unix 秒 ts、方向 dir 和解析后的 payload，含 stderr、进程退出状态，邮件地址和常见令牌脱敏。index.json 按方向、请求 ID 记录请求与响应行号、耗时、错误码和事件行号，行号从 1 开始。tx 是发送尝试，不保证对端已接收。样本含本机路径和额度信息，仅限本地。离线运行 `python3 inspect_frames.py *.jsonl` 汇总，不发起模型请求。

| 样本 | 观测结果 |
|---|---|
| s00_clean | 未登录时 initialize、session/options 成功，list 和 new 返回 -32000 |
| s01 | 断网时重连信息在 session_info_update._meta.codex.error，失败文字走正文，最终仍为 end_turn |
| s02 | 真实联网两轮 READY、MAPLE42，含能力、模式、模型、命令和 usage_update.used/size |
| load | 跨进程 load 回放两轮，续问正确回答 MAPLE42 |
| resume | resume 不回放正文，续问及 fork 后均正确回答 MAPLE42 |
| config | quota/status 返回 pools/meters。动态 model、reasoning_effort、mode、collaboration_mode、fast-mode 可设置。thought_level、非法推理值、auto 模式返回 -32602。不存在的 UUID 和非法 ID 测试返回 -32603 |
| model | set_model 要求 modelId[effort]，裸模型名见 config 的 -32603。set_config_option 的 model 使用裸值。set_title 成功 |
| tools | 读取 fixture.txt、红色 PNG 识别、两次审批拒绝。文件名含 allow 的请求也被拒绝 |
| replay | tools 的四轮回放产生五个 user_message_chunk。图片作为 Markdown data URI 文本，与对应提问共用 messageId，不能按每块新建一轮 |
| approve | 仅对指定目录的 touch approved.txt 选择 allow_once 并核验生成文件。拒绝两条并行命令及一次文件编辑。请求 ID 为数字，含 0。执行参数在 toolCall.rawInput，编辑路径在 locations |
| parallel | 首条审批延迟 1.5 秒，第二条约 4 毫秒后已到达。第二条拒绝后 prompt 先结束，采样端关闭 stdin，stderr 报连接关闭。首条延迟 tx 不作送达证据 |
| cancel | 两条 prompt 重叠，cancel 后首条 cancelled、第二条回答 SECOND，随后回复 RECOVERED |
| history、ownership | 两个进程同时恢复同一会话，第二个收到 -32600，data.reason 为 thread_active_writer。原进程仍能回答 WAVES |
| commands | /status、/skills、/mcp 返回正文，连续 /plan 将 collaboration_mode 从 default 切换到 plan 再恢复，/compact 产生 think 工具事件 |
| goal | 无参数 /goal 返回参数提示，/rename 推送标题，未设持续目标 |
| plan | 计划模式提问以正文返回，未见独立反向提问请求 |
| children | 观察到 subagent_update、session_message。父子均输出 CHILD42，外层 params.sessionId 不同，必须先分流再聚合 |
| extended、extended_load | 切换模型后发送含 1000 行标记的合成输入，正确返回 marker0999。跨进程 load 后收到模型回退警告，需区分提示和历史正文。这是长输入样本，未覆盖大量轮次 |
| parallel_retry | 修正关闭时机后，两次审批相隔约 1.8 毫秒，先回 ID 1，延迟 1.5 秒回 ID 0，之后 close 成功。并发审批测试以此文件为准 |

## 使用边界

共 21 个 JSONL、1026 条记录。151 个带 ID 请求中有 10 个反向审批，包含 parallel 的一次未送达回复。所有适配器进程退出码为 0。回归测试优先使用 parallel_retry。命令以 s02 的 available_commands_update 为准，其中包含 plan、rename、goal、compact、review 系列及动态 Skill。未执行注销、删除历史、持久授权、全权限模式或真实项目审查。未成功捕获独立 plan、plan_update、agent_thought_chunk、多页游标和大量轮次回放。不要从一次未观察到事件推断协议永久缺失。

同级归档 `.tmp/codex-acp-v1-20261213.tar.gz` 含脚本、脱敏帧、索引、版本锁和本报告，不含 profile、认证文件及 node_modules。目录和归档均被 Git 忽略，清理 .tmp 前应保留归档。采样脚本按文件名排他创建，重跑应使用独立副本和空输出目录，保持 capture.py 所在目录距仓库根两级。先离线运行 capture.py s00_clean，联网场景由 run.py 临时连接本机登录态，依次运行 multi.py s02、suite.py tools config load resume cancel commands replay plan children、extra.py approve model history goal、more.py 和 retry.py。s01 是断网样本，正常联网无需重采。more.py 的首段为已知提前关流复现，正常采样用 retry.py 替代该段。联网会消耗模型额度。
