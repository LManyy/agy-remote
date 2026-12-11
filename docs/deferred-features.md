# 暂未实现与暂不考虑实现功能清单

> 本文档集中记录 `agy-remote`（Rust + ACP 重构版）中**明确暂不考虑实现**及**暂缓评估**的功能边界，避免开发与设计过程中产生范围漂移。

---

## 一、ACP 协议层（暂不考虑实现）

1. **`mcpServers` 动态注入**（`session/new` / `session/load` 参数）：本机已配置的 MCP 服务由 `agy acp` 自动加载，无需由远程控制端重复挂载，固定传空数组 `[]`。
2. **`additionalDirectories`**（`--add-dir`）：单会话当前绑定单个项目 `cwd`，暂不做单会话跨多仓库根目录挂载。
3. **`clientCapabilities.fs` / `terminal`**（`initialize` 客户端能力声明）：面向本地 IDE 的反向代理执行能力；本项目作为远程控制端统一声明 `false`，由 `agy acp` 自行执行。
4. **`authenticate` / `auth/logout`**：服务端复用本机已登录凭据，不通过远程控制面提供账号登录与登出入口。
5. **其他尚未纳入规划的 ACP 能力**：
   - `promptCapabilities.audio`（音频多模态直传）；
   - `promptCapabilities.embeddedContext`（IDE 嵌入式上下文资源块）；
   - `_meta.antigravity.systemPrompt.append` 与 `_meta.antigravity.autoReview`；
   - `agy acp --process-per-session`（当前按一活跃会话一独立进程隔离管理）。

---

## 二、业务交互层（明确暂不实现）

1. **`/undo` 命令**：`agy acp` 协议未暴露回滚操作，与 TUI 混用存在状态双写风险，暂不实现。
2. **消息排队追加（Queue）模式**：当前统一对齐 `Send Immediately`（运行中发送立即移交新轮次），暂不实现 Queue 模式。
3. **外部手动终端只读监控**：纯 ACP 架构已解除对 Kitty 远程控制与外部 Hook 插件的强依赖，用户可通过 `session/load` 直接接管历史会话，不再引入外部终端监控。
