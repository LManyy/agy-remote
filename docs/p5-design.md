# agy-remote P5 阶段详细设计文档：TUI 精确采集框架、配额采集、`/rename` 同步与存量体验修复

> **文档状态**：最终定稿（已与 `docs/qa.md` 全部问答对齐，作为实施与验收唯一依据）  
> **前置文档**：实施前必须先阅读 [p1-framework-design.md](p1-framework-design.md)、[p2-acp-design.md](p2-acp-design.md)、[p3-design.md](p3-design.md)、[p4-design.md](p4-design.md) 以及 `.tmp/tui_samples/` 下的真实采样快照，严格沿用现有架构分层与编码风格。

---

## 1. 阶段目标、范围与红线约束

### 1.1 P5 交付范围

1. **TUI 精确采集基础框架（`agy-ext::tui`）**：
   - 基于隔离无头 `tmux` 托管 `agy` TUI 进程（零 GUI 窗口、独立临时 socket、服务停机与对象销毁时强制 `kill-server` 防残留）；
   - 实现**零颜色依赖、零关键字/模糊正则**的严格结构化帧解析器（`TuiFrame`），精确识别底部输入框上下两条全宽横线并切分四区，兼容 `/swarm` 三横线并严格规避图 1 无匹配斜杠弹层与历史 60 列分隔线；
   - **生产运行固定 `400×100`**；**`320×80` 仅用于采样与自动化复核单测**；其余尺寸直接报 `UnsupportedGeometry` 不兼容；
   - 预留长文本剪贴板粘贴能力（`send_text_auto`：`<= 128` 字符 `send-keys -l`，超长文本通过隔离 `tmux load-buffer` + `paste-buffer -p` 一次上屏，不污染宿主机剪贴板）；
   - 渐进式轮询（`50ms -> 100ms -> 150ms -> 250ms` 封顶）、发送前 `"No matches"` 兜底按 `Escape` 恢复与失败/超时兜底 `Escape`。
2. **账号 5h / 7d 配额采集（双实现 + 硬编码备用开关）**：
   - **主路径（默认启用）**：常驻单一永久空会话 TUI（`400×100`，纳入 `Draining` 停机与重启清理），通过 `/usage` 面板精确结构解析采集各模型组 5h/7d 剩余额度与重置时间，并在退出面板后严格校验回归干净空闲态；
   - **备用路径（完整实现 + 单测保留，入口通过硬编码开关屏蔽）**：实现 `agy -p "/usage" --output-format json` 强类型 JSON 采集器，在 `QuotaCollector` 中通过 `const USE_CLI_JSON_QUOTA: bool = false;` 与注释入口保留一键切换能力；
   - 替换 `routes/system.rs` 中的 `compat_quota_handler`，对接 `GET /api/v1/quota`（`60s` 缓存）与前端双环配额 UI。
3. **`/rename` 同步回写**：
   - 短生命周期隔离 TUI（`agy --conversation <session_id>`，`400×100`）执行 `/rename <new_title>` 并精确校验历史区输出 `⎿  Conversation renamed to: <new_title>` 且回归空闲态；
   - 与 `PATCH /api/v1/sessions/{id}` 联动（仅在非 `Running` 态允许 TUI 回写，已实测 `Idle` 态与活跃 ACP 共存无抢占）。
4. **前后端文本前缀处理规范**：
   - `/` 开头：前端高亮命令名与提示，发送载荷附带 `input_kind: "command"`；后端仅放行白名单命令，非白名单直接返回 `400` 拒绝；
   - `!` 开头：前端高亮 `!` 与提示，发送载荷附带 `input_kind: "shell"`，实行**二次确认机制**（首次回车/点击发送进入「待确认发送」UI 状态，第二次回车/点击发送才真正执行，编辑文本或按 `Esc` 取消）；
   - `$` 开头：前后端均不做拦截与改写，原样透传交由 `agy-helper` 插件处理。
5. **存量问题修复与旧占位清理**：
   - 修复外部删会话自动清理的 2 处遗漏（启动后立即执行首轮全量对账；活跃 `Idle` 已落盘历史会话被外部删除时同步关闭清理）+ 前端 `SessionDeleted` 同步清理 `splitSessionIds`（彻底解决固定会话删除残留）；
   - 为沙盒环境（`--sandbox`）与无审批模式（`--dangerously-skip-permissions`）补充前端标签栏与输入状态栏视觉徽标；
   - 前端 WebSocket 断连重连改为两阶段有限重连（`0~60s` 每 `3s` 一次，`60~180s` 每 `15s` 一次，满 `180s` 停止自动重连并提供手动重连按钮）；
   - 移除废弃的 `GET /api/v1/queue` 占位端点、更新 [deferred-features.md](deferred-features.md)、删除过时 [TODO.md](../TODO.md)。

### 1.2 非目标与红线约束

- **暂不实现 `/undo` 与外部手动终端只读监控**。
- **严禁关键字检索与模糊正则（强制）**：所有 TUI 交互与面板提取必须基于 `parse_tui_frame()` 精确锚定与固定相对行结构，不符即 Fail-Fast 报错并转储诊断帧，绝不降级模糊匹配。
- **严禁依赖终端颜色值（强制）**：全部基于「几何列宽 `== cols` + 精确 Unicode 字符 + 硬件光标坐标 `(cursor_x, cursor_y)`」判定。
- **非阻断报错原则**：TUI 横线匹配失败、超时、面板布局不符等错误必须同时输出后端 `ERROR` 日志、转储诊断帧至 `<data_dir>/tmp/tui_diag/` 并向前端展示错误（进入错误中心与顶部错误横幅），但**不阻断 `agy-remote` 主服务及其他正常会话运行**。
- **零新增外部依赖（强制）**：后端仅使用 `backend/Cargo.lock` 已有 crate，确保 `cargo test --offline` 与 `cargo clippy --offline` 通过；前端不新增 npm 依赖。
- **代码风格锁死（强制）**：Rust 统一 **2 空格缩进**（禁止 `cargo fmt` 全量重排）、链式调用 `>= 3` 节点跨行、字段带 `///` 中文文档注释、`match` 分支 `// --- ... ---` 分隔、零 `unwrap()`/`expect()`、5 层日志规范、严禁黑话与口语词。
- **严禁写入 `~/.gemini/` 或系统 `/tmp/`**。

---

## 2. 总体架构与核心时序

### 2.1 P5 模块关系图

```mermaid
flowchart LR
  Web["Web 前端\n(双环配额 / 沙盒徽标 / 有限重连 / !二次确认)"]
  Server["remote-server (Axum)"]
  QuotaSvc["QuotaCollector\n(默认常驻空会话 TUI / 备用 CLI JSON 开关)"]
  RenameSvc["TuiRenameRunner\n(短生命周期 400x100 TUI)"]
  TuiGuard["agy-ext::tui::guard\n(渐进轮询 + No matches/超时 Esc 兜底)"]
  TuiFrame["agy-ext::tui::frame\n(零颜色精确锚定与四区切分)"]
  TmuxProc["agy-ext::tui::session\n(隔离 tmux + send_text_auto 剪贴板粘贴)"]
  AgyTui["agy TUI 进程"]
  AgyCli["agy -p '/usage' --output-format json\n(备用入口)"]

  Web -->|"GET /api/v1/quota"| Server
  Web -->|"PATCH /api/v1/sessions/{id} (title)"| Server
  Server --> QuotaSvc
  Server --> RenameSvc
  QuotaSvc -->|"主路径 (默认)"| TuiGuard
  QuotaSvc -.->|"备用开关"| AgyCli
  RenameSvc --> TuiGuard
  TuiGuard --> TuiFrame
  TuiGuard --> TmuxProc
  TmuxProc --> AgyTui
```

### 2.2 底部横线锚定与四区切分流程（零颜色依赖）

```mermaid
flowchart TD
  Screen["输入: 纯文本行网格 lines[0..rows] + (cols, rows) + (cursor_x, cursor_y)"]
  GeoCheck{"尺寸是否在白名单?\n(运行 400x100 / 复核 320x80)"}
  ErrGeo["返回 UnsupportedGeometry"]
  FindRules["收集全部全宽横线索引 rules:\nchars().count() == cols 且全为 '─'"]
  ScanPairs["枚举相邻横线对 (r_top, r_bot):\nr_bot > r_top + 1 且 lines[r_top + 1] 为 '>' 或以 '> ' 开头"]
  MatchCount{"合法输入框对数量?"}
  ErrZero["返回 InputAnchorNotFound + 转储帧"]
  ErrMulti["返回 AmbiguousInputAnchor + 转储帧"]
  ExtraCheck{"r_bot 下方额外全宽横线数?"}
  NoAux["aux_bar = None\nfooter = [r_bot + 1 .. rows]"]
  OneAux["aux_bar = Some([r_bot + 1 .. r_third])\nfooter = [r_third + 1 .. rows]\n(兼容 Swarm 三横线)"]
  ErrExtra["返回 UnexpectedExtraRules + 转储帧"]
  FocusCheck["结合硬件光标判定 UiFocusState:\nIdleEmpty / InputDraft / FooterFocused / UnexpectedCursor"]

  Screen --> GeoCheck
  GeoCheck -->|"否"| ErrGeo
  GeoCheck -->|"是"| FindRules
  FindRules --> ScanPairs
  ScanPairs --> MatchCount
  MatchCount -->|"0"| ErrZero
  MatchCount -->|"> 1"| ErrMulti
  MatchCount -->|"1"| ExtraCheck
  ExtraCheck -->|"0"| NoAux
  ExtraCheck -->|"1"| OneAux
  ExtraCheck -->|"> 1"| ErrExtra
  NoAux --> FocusCheck
  OneAux --> FocusCheck
```

### 2.3 常驻空会话 TUI `/usage` 采集与兜底时序

```mermaid
sequenceDiagram
  participant API as GET /api/v1/quota
  participant QC as QuotaCollector
  participant Guard as TuiGuard (常驻 400x100 空会话)
  participant TUI as 隔离 tmux + agy

  API->>QC: get_quota(force_refresh)
  alt 命中 60s 内有效缓存且非强制刷新
    QC-->>API: 返回缓存 QuotaSnapshot
  else 执行采集 (USE_CLI_JSON_QUOTA == false)
    QC->>Guard: 获取串行锁并确保常驻空会话存活
    Guard->>TUI: capture_frame()
    alt footer_area 含 "No matches" 弹层
      Guard->>TUI: send_key("Escape") 并重检 is_clean_idle()
      Note right of Guard: 若仍未恢复立即报错并转储帧
    end
    Guard->>TUI: send_text_auto("/usage") + send_key("Enter")
    loop 渐进式轮询 (50ms -> 100ms -> 150ms -> 250ms, 最长 8s)
      Guard->>TUI: capture_frame() 校验 FooterFocused 且 footer[0] == "└ Models & Quota"
    end
    Guard->>Guard: parse_usage_panel(footer_lines) 严格行结构解析
    Guard->>TUI: send_key("Escape") (无论成功或失败/超时均兜底执行)
    Guard->>TUI: 渐进式轮询校验回归 is_clean_idle()
    Guard-->>QC: 返回 QuotaSnapshot
    QC-->>API: 200 OK { quota, session_quotas }
  end
```

---

## 3. TUI 精确采集基础框架设计（`backend/crates/agy-ext/src/tui/`）

模块拆分：
- `backend/crates/agy-ext/src/tui/mod.rs`：导出、`TuiError`、诊断帧转储（写入 `<diag_dir>/tui_err_<ts>.json`，最多保留 20 份）。
- `backend/crates/agy-ext/src/tui/frame.rs`：零 I/O 帧解析器、几何白名单（`400×100` 主运行、`320×80` 复核）、双/三横线锚定、四区切分与 `UiFocusState`。
- `backend/crates/agy-ext/src/tui/session.rs`：隔离无头 `tmux` 托管、`capture_raw()`、`send_text_auto()`（长文本剪贴板粘贴预留）、`send_key()`、渐进式轮询辅助与 `Drop` 自动 `kill-server`。
- `backend/crates/agy-ext/src/tui/guard.rs`：命令执行前/后守卫（`"No matches"` 弹层 `Escape` 恢复、`is_clean_idle()` 断言、失败/超时兜底 `Escape`）。
- `backend/crates/agy-ext/src/tui/quota.rs`：常驻空会话 TUI `/usage` 面板精确解析 + `agy -p "/usage" --output-format json` 备用解析器 + `QuotaCollector`（含硬编码切换开关 `USE_CLI_JSON_QUOTA = false`）。
- `backend/crates/agy-ext/src/tui/rename.rs`：短生命周期隔离 TUI `/rename` 执行器与精确反馈校验。

### 3.1 帧解析规则（`tui/frame.rs`）

1. **尺寸白名单**：
   - `TUI_RUNTIME_GEOMETRY = (400, 100)`（生产运行固定使用）；
   - `TUI_VERIFY_GEOMETRY = (320, 80)`（仅用于采样与自动化复核单测）；
   - 其他尺寸一律返回 `Err(TuiError::UnsupportedGeometry { cols, rows })`。
2. **全宽横线判定**：`line.chars().count() == cols && line.chars().all(|c| c == '─')`。
3. **输入框横线对筛选**：
   - 枚举 `rules.windows(2)`：`r_bot > r_top + 1` 且 `lines[r_top + 1]` 为 `">"` 或以 `"> "` 开头；
   - 命中 `0` 个返回 `InputAnchorNotFound`；命中 `> 1` 个返回 `AmbiguousInputAnchor`；
   - `r_bot` 下方有 `0` 条额外全宽横线则 `aux_bar = None`，有 `1` 条则切出 `aux_bar`（兼容 Swarm 三横线），`> 1` 条返回 `UnexpectedExtraRules`。
4. **光标与空闲态判定**：
   - `IdleEmpty`：`cursor_y == top_rule + 1 && cursor_x == 2 && bottom_rule == top_rule + 2`；
   - `InputDraft`：`cursor_y > top_rule && cursor_y < bottom_rule`；
   - `FooterFocused`：`cursor_y > bottom_rule && cursor_y < rows`；
   - `is_clean_idle()`：`focus_state == IdleEmpty && footer_lines.len() == 2`；
   - `has_no_matches_popup()`：`footer_lines.iter().any(|ln| ln.trim() == "No matches")`。

### 3.2 隔离 `tmux` 与长文本剪贴板粘贴（`tui/session.rs`）

- 每次创建会话分配独立 socket：`agy-remote-tui-{pid}-{seq}`，命令前缀 `tmux -f /dev/null -L <socket>`。
- 生产运行入口 `TuiSession::spawn(cwd, program, args, diag_dir)` 固定使用 `TUI_RUNTIME_GEOMETRY`（`400×100`）；另提供 `spawn_with_geometry(cols, rows, ...)` 供复核单测显式测试 `320×80` 与非法尺寸拒绝。
- **长文本剪贴板粘贴预留（`send_text_auto`）**：
  - 阈值常量 `PASTE_THRESHOLD_CHARS = 128`；
  - 若 `text.chars().count() <= PASTE_THRESHOLD_CHARS && !text.contains('\n')`：直接执行 `tmux send-keys -t main:0.0 -l -- <text>`；
  - 否则：通过 stdin 将 `text` 写入隔离 tmux buffer（`tmux load-buffer -b agy_paste -`），再执行 `tmux paste-buffer -p -d -b agy_paste -t main:0.0`（Bracketed Paste 一次性粘贴并自动删除 buffer，绝不触碰宿主机剪贴板）。
- **渐进式轮询 helper（`wait_frame_progressive`）**：
  - 步进间隔序列：`[50ms, 100ms, 150ms, 250ms]`（到达 `250ms` 后保持 `250ms` 直至达到总超时）。
- `shutdown()` 与 `Drop` 兜底：无论正常关闭还是异常提前退出，强制执行 `tmux -f /dev/null -L <socket> kill-server`。

### 3.3 交互前后守卫（`tui/guard.rs`）

1. **`ensure_clean_idle_before_command(session)`**：
   - 调用 `capture_frame()`；
   - 若 `frame.has_no_matches_popup()`：打 `warn!` 日志，发送一次 `Escape`，用渐进式轮询等待最多 `1.5s` 重检 `is_clean_idle()`；若仍未恢复，转储诊断帧并立即返回 `TuiError::UnexpectedState`；
   - 若 `frame.is_clean_idle()` 为 `false`：转储诊断帧并返回 `TuiError::UnexpectedState`。
2. **`recover_escape_after_failure(session)`**：
   - 命令执行超时、解析失败或状态异常时，兜底发送一次 `Escape`（忽略次生发送错误并记录 `warn!`），防止面板残留影响后续调用。
3. **`assert_returned_clean_idle(session, send_escape: bool)`**：
   - 若命令为面板类（如 `/usage`），先发一次 `Escape`，再用渐进式轮询校验回归 `is_clean_idle()`；超时则转储诊断帧报错。

---

## 4. 配额采集（双实现）、`/rename` 与外部删会话修复

### 4.1 配额采集双实现与备用开关（`tui/quota.rs`）

在 `tui/quota.rs` 内同时实现两种采集器，并通过硬编码开关控制：

```rust
/// 备用开关：默认 false（走常驻空会话 TUI `/usage` 面板精确解析）；
/// 设为 true 时切换为备用 CLI `agy -p "/usage" --output-format json` 采集。
pub const USE_CLI_JSON_QUOTA: bool = false;
```

1. **主路径（`collect_via_tui_session`）**：
   - `QuotaCollector` 内部持有常驻 `400×100` 空会话 `TuiSession`（按需懒启动，并在 `AppState` 停机 `Draining` 阶段调用 `quota.shutdown().await` 强制清理）；
   - 执行守卫 -> 发送 `/usage` + `Enter` -> 渐进式轮询等待 `FooterFocused` 且 `footer_lines[0].trim() == "└ Models & Quota"` -> `parse_usage_panel(&frame.footer_lines)` 精确解析 `GEMINI MODELS` 与 `CLAUDE AND GPT MODELS` 的 `Weekly Limit Remaining` / `Five Hour Limit Remaining` 百分比与 `Refreshes in ...` 文本 -> 发送 `Escape` 并断言回归 `is_clean_idle()`。
   - 若空会话进程异常退出，自动销毁重建重试一次；仍失败则记录 `ERROR` 日志、转储帧并返回错误（不阻断主服务）。
2. **备用路径（`collect_via_cli_json` + `parse_cli_usage_json`）**：
   - 完整实现执行 `agy -p "/usage" --output-format json` 并解析 `command.data.groups[].buckets[]`（`remaining_fraction * 100.0`、精确 RFC 3339 `reset_time` 转为 `reset_at` Unix 秒）；
   - 在 `QuotaCollector::fetch_fresh` 中默认以 `if USE_CLI_JSON_QUOTA { /* 备用入口：collect_via_cli_json */ }` 注释/开关保留，确保零编译警告且可随时切换，并编写完整离线单元测试覆盖 `parse_cli_usage_json`。
3. **缓存与 API 响应（`GET /api/v1/quota`）**：
   - 缓存 TTL = `60s`，支持 `?refresh=1` 强制刷新；
   - 采集报错时后端写入 `ERROR` 日志（自动进入错误中心并广播 `ErrorLogsUpdated`），接口返回 `200 OK` 携带 `{ "quota": ..., "session_quotas": {}, "stale": true/false, "error": "..." }`（前端收到非空 `error` 时调用 `reportError('quota', ...)` 展示非阻断 UI 报错，且不中断其他会话）。

### 4.2 `/rename` 同步回写（`tui/rename.rs` & `PATCH /api/v1/sessions/{id}`）

1. **校验与冲突拦截**：
   - 标题 `trim()` 后非空、`<= 120` 字符、禁止 `\r` / `\n` / ASCII 控制字符，否则返回 `400`；
   - 会话实时状态为 `Running` / `WaitingApproval` / `Starting` / `Closing` 时返回 `409 Conflict`。
2. **短生命周期 TUI 执行**：
   - 启动 `400×100` 隔离 `tmux`：`agy --conversation <session_id>`（工作目录为会话 `cwd`）；
   - 渐进式轮询等待 `is_clean_idle()`（超时 `20s`）；
   - 执行 `ensure_clean_idle_before_command` -> `send_text_auto("/rename <title>")` -> 等待 `300ms` -> `send_key("Enter")`；
   - 渐进式轮询（超时 `10s`）校验同时满足：`is_clean_idle()` 且 `history_lines` 尾部存在 `line.trim().strip_prefix("⎿").map(str::trim) == Some("Conversation renamed to: <title>")`；
   - 失败/超时兜底 `Escape` + 转储诊断帧 + `kill-server`，返回 `502`（含清晰错误信息供前端展示）；
   - 成功后立即 `kill-server`，更新自有 SQLite `sessions.title` 并广播 `WsEvent::SessionUpdated`。
3. **测试隔离**：通过 `AgentExtension` trait 提供 `rename_session_via_tui(...)` 方法，`AgyExtension` 执行真实 TUI，单测注入的 `NoopExtension` 直接返回 `Ok(())` 不触发真实 `tmux`。

### 4.3 外部删会话清理 2 处遗漏修复（`session/manager.rs`）

1. **启动后立即执行首轮全量对账**：`spawn_external_deletion_reaper` 初始化 `last_sig = None`（而非启动时即赋当前签名），确保首次 tick（或启动后立即执行一次）必然比对 `conversation_summaries.db`，彻底清理服务停机期间被外部删除的会话（包括 `pinned = true` 的固定会话）。
2. **清理被外部删除的活跃 `Idle` 会话**：在 `reaper` 循环中，对不在 `valid_ids` 中的会话：
   - 若不在 `active_ids`：直接删库并广播 `SessionDeleted`；
   - 若在 `active_ids`：仅当该会话当前状态为 `Idle` 或 `Faulted` **且**已有至少 1 轮历史记录（`count_turns > 0`，避免误删刚新建尚未发首条消息的空会话）时，平滑关闭该会话、删库并广播 `SessionDeleted`。

### 4.4 命令白名单兜底（`routes/sessions.rs` & `session/handle_command.rs`）

- `POST /api/v1/sessions/{id}/prompt` 请求体新增可选字段 `input_kind: Option<String>`（`"text"` / `"command"` / `"shell"`）：
  - 当文本以 `/` 开头或 `input_kind == Some("command")` 时：校验命令名是否在已验证的受支持白名单中（如 `/compact`、`/clear`、`/help`、`/cost`、`/status` 等已由 ACP `available_commands` 实测支持的命令，或专门实现的控制命令）；不在白名单中直接返回 `400 Bad Request` `{"error": "不支持的斜杠命令: /xxx"}`；
  - 当文本以 `$` 开头时：不触发命令/Shell 拦截，原样透传。

---

## 5. 前端详细改动设计

### 5.1 输入框前缀提示、高亮与 `!` 二次确认（`MessageComposer.vue`）

1. **`/` 开头**：
   - 输入框顶部显示命令模式提示徽标与高亮命令名（如 `/compact`），发送时附带 `input_kind: 'command'`。
2. **`!` 开头**：
   - 输入框顶部显示终端命令模式高亮提示（`!` 高亮），发送时附带 `input_kind: 'shell'`；
   - **二次确认状态机（`pendingShellConfirm: ref<boolean>`）**：
     - 当输入以 `!` 开头，首次按 `Enter` 或点击发送按钮时，**不立即发送**，将 `pendingShellConfirm` 置为 `true`，发送按钮与提示条变为「再次确认执行 `!xxx`（再按回车/发送确认，Esc 或修改取消）」；
     - 在 `pendingShellConfirm === true` 时再次按 `Enter` 或点击发送按钮，才真正调用 `runReadonlyShell` 并复位 `pendingShellConfirm = false`；
     - 只要用户修改输入文本、切换会话或按 `Escape`，立即复位 `pendingShellConfirm = false`。
3. **`$` 开头**：不做任何前缀拦截与提示改写，直接作为普通文本透传给后端。

### 5.2 沙盒 / 无审批模式视觉徽标（`SessionSidebar.vue` & `MessageComposer.vue`）

1. [SessionSidebar.vue](../frontend/src/components/SessionSidebar.vue)：
   - 若 `session.sandbox` 为 `true`，在会话标签内显示紧凑蓝色/青色徽标（如 `沙盒`）；
   - 若 `session.skip_permissions` 为 `true`，在会话标签内显示高危红色徽标（如 `无审批`）。
2. [MessageComposer.vue](../frontend/src/components/MessageComposer.vue)：
   - 在输入区底部状态栏同步展示当前会话的 `沙盒` 与 `无审批` 徽标（悬浮 `title` 说明对应启动参数 `--sandbox` / `--dangerously-skip-permissions`）。

### 5.3 WebSocket 两阶段有限重连（`remoteStore.ts` & `TopBar.vue`）

1. 在 [remoteStore.ts](../frontend/src/stores/remoteStore.ts) 中新增重连状态：
   - `wsDisconnectedAt: number | null`
   - `wsReconnectExhausted = ref(false)`（满 `180s` 停止自动重连后为 `true`）
   - 重连调度规则：
     - 断连瞬间记录 `wsDisconnectedAt = Date.now()`；
     - `elapsed < 60_000ms`：延迟 `3_000ms` 重连；
     - `60_000ms <= elapsed < 180_000ms`：延迟 `15_000ms` 重连；
     - `elapsed >= 180_000ms`：停止自动重连，设置 `wsReconnectExhausted.value = true`。
   - 连接成功时清零 `wsDisconnectedAt` 与 `wsReconnectExhausted`。
   - 提供 `manualReconnectWs()`：清零计时器与 `wsReconnectExhausted` 并立即发起 `connectWs()`；浏览器 `online` 事件触发时若已耗尽也自动重置一次。
2. [TopBar.vue](../frontend/src/components/TopBar.vue)：
   - 当 `wsReconnectExhausted` 为 `true` 时，WS 状态胶囊切换为可点击按钮（提示「已断开 · 点击重连」），点击调用 `store.manualReconnectWs()`。

### 5.4 配额刷新与 `SessionDeleted` 分屏清理（`remoteStore.ts`）

- `refreshQuota()`：解析 `quota` 并在后端返回非空 `error` 时调用 `reportError('quota', ...)`（非阻断 UI 报错）；仅在 `wsConnected` 为 `true` 时按 `120s` 定时刷新，并在 `turn_finished` 后按 `60s` 节流触发一次刷新。
- 收到 `SessionDeleted` 时，同步从 `splitSessionIds`（及 `localStorage`）移除该 `session_id`，确保固定/分屏会话无残留。

---

## 6. 测试与验收矩阵

### 6.1 离线单元测试与集成测试（`backend/crates/remote-server/tests/p5_tui_ext.rs` & `agy-ext` 单测）

1. `p5_u1_frame_anchor_400x100_and_320x80`：验证 `400×100` 与 `320×80` 精确锚定、忽略 60 列历史横线、识别 `IdleEmpty`。
2. `p5_u2_frame_unsupported_geometry_rejected`：验证 `160×48`、`52×24`、`240×48` 均返回 `UnsupportedGeometry`。
3. `p5_u3_frame_swarm_three_rules_and_extra_rules`：验证 Swarm 三横线正确切出 `aux_bar`；四横线返回 `UnexpectedExtraRules`。
4. `p5_u4_frame_no_matches_popup_detected`：验证图 1 `No matches` 弹层命中 `has_no_matches_popup() == true` 且 `is_clean_idle() == false`。
5. `p5_u5_usage_panel_and_cli_json_parsers`：同时验证 TUI `/usage` 面板精确解析（正常 + 异常布局报错）与备用 `parse_cli_usage_json` 解析。
6. `p5_u6_rename_validation_conflict_and_command_whitelist`：验证 `/rename` 非法标题返回 `400`、`Running` 态返回 `409`；验证 `/prompt` 非白名单 `/` 命令返回 `400`、`$` 开头原样放行。
7. `p5_u7_reaper_initial_pass_and_pinned_cleanup`：验证服务启动首轮即清理停机期间外部删除的 `pinned = true` 会话并广播 `SessionDeleted`。

### 6.2 真实 `agy` TUI 集成测试（`#[ignore]`，隔离 `tmux`）

1. `p5_e1_real_tui_quota_400x100_and_320x80`：以 `400×100` 主测与 `320×80` 复核验证真实 `/usage` 采集、退出回归 `IdleEmpty` 及无残留 `tmux` socket。
2. `p5_e2_real_tui_rename_coexist_with_acp`：验证 `400×100` 隔离 TUI `/rename` 与活跃 `Idle` ACP 共存无抢占。

### 6.3 前端构建与 Playwright E2E（`frontend/e2e/p5.spec.ts`）

- `npm --prefix frontend run build` 0 错误；
- `frontend/e2e/p5.spec.ts` 覆盖：
  1. 双环配额渲染与错误非阻断提示；
  2. 沙盒 / 无审批徽标展示；
  3. `!` 终端命令二次确认（首次进入待确认态、修改或 Esc 取消、二次回车才发送）与 `/` 命令高亮、白名单拦截、`$` 透传；
  4. WS 断连有限重连调度（`3s` -> `15s` -> 停止并展示手动重连按钮）。

---

## 7. Codex 分批派单实施清单

1. **Batch 1**：`backend/crates/agy-ext/src/tui/mod.rs`、`backend/crates/agy-ext/src/tui/frame.rs`（含离线单测）。
2. **Batch 2**：`backend/crates/agy-ext/src/tui/session.rs`、`backend/crates/agy-ext/src/tui/guard.rs`（含 `send_text_auto` 剪贴板粘贴与渐进式轮询）。
3. **Batch 3**：`backend/crates/agy-ext/src/tui/quota.rs`、`backend/crates/agy-ext/src/tui/rename.rs`（双配额实现 + 备用开关 + `/rename`）。
4. **Batch 4**：`backend/crates/agy-ext/src/lib.rs`、`backend/crates/remote-server/src/state.rs`、`backend/crates/remote-server/src/main.rs`（装配常驻 `QuotaCollector` 与停机清理）。
5. **Batch 5**：`backend/crates/remote-server/src/session/manager.rs`、`backend/crates/remote-server/src/routes/mod.rs`、`backend/crates/remote-server/src/routes/system.rs`、`backend/crates/remote-server/src/routes/sessions.rs`（外部删会话首轮对账与活跃清理、配额路由、`/rename` 联动、命令白名单、移除 `/api/v1/queue`）。
6. **Batch 6**：`backend/crates/remote-server/tests/p5_tui_ext.rs`（离线单测 + `#[ignore]` 真机测试）。
7. **Batch 7**：`frontend/src/types.ts`、`frontend/src/api/client.ts`、`frontend/src/stores/remoteStore.ts`、`frontend/src/components/TopBar.vue`（配额刷新、有限重连、分屏删除同步）。
8. **Batch 8**：`frontend/src/components/SessionSidebar.vue`、`frontend/src/components/MessageComposer.vue`（沙盒/无审批徽标、`/`/`!`/`$` 提示高亮与 `!` 二次确认）。
9. **Batch 9**：`frontend/e2e/p5.spec.ts`、`docs/deferred-features.md`、删除过时 `TODO.md`。
