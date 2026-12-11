# agy-remote（Antigravity CLI 远程控制平台）

基于 **Rust（Axum + ACP 协议直连）**、**Vue 3 / TypeScript** 与 **Android WebView 客户端** 的 Antigravity CLI（`agy`）远程控制平台，支持多端实时同步、2/3 列分屏、权限审批与会话/全局授权管理、精确单轮 `/undo`、只读 `!Shell`、多图上传、链式 QA 问答面板与语音播报/本地翻译。

> 详细专项文档：
> - QA 链式问答工具与 Agent 提示词：[`docs/qa.md`](./docs/qa.md)

---

## 核心特性

- **ACP 直连与只读安全边界**：
  - 后端通过 `agy acp --stdio` 直接托管会话生命周期，支持启动增量同步与单条轮次校正；
  - 对 `~/.gemini/` 历史会话数据库与转录文件只读扫描，绝不删除原始会话。
- **多端实时同步与分屏视图**：
  - 宽屏支持 2 列 / 3 列分屏，顶部工具栏、会话标签栏与消息卡片统一采用悬浮胶囊风格；
  - 支持标签置顶（刷新持久保留）、拖拽排序、重命名、单会话自动播报与提示音独立开关；
  - 输入框内置备份草稿文本框、多图粘贴上传与 Emacs 快捷键。
- **审批、授权与安全防护**：
  - 支持「允许」「本会话始终允许」「全局始终允许（二次确认）」「拒绝」，设置页提供授权查看与删除管理；
  - 会话级生命周期串行锁，防止重连、关闭、删除、`/undo` 与发送消息并发冲突；
  - `!Shell` 经只读白名单校验，禁止写文件参数与复合 Shell 操作符；
  - `/undo` 采用隔离 TUI 精确字面匹配单轮回滚，执行期间全屏冻结防护。
- **QA 链式问答工具（`qa` CLI + Web 面板）**：
  - 每个会话输入框 `+` 右侧提供独立 `QA` 按钮，支持分组倒序链式时间轴（Markdown 渲染）、一键完结统一折叠、浏览器自动缓存与后端 3 轮滚动备份；
  - 配套独立 Python CLI（`~/.local/bin/qa`），Agent 仅可只读查询与单向追加（一条 QA 链在一轮 QA 中只允许追加一条回复），详情见 [`docs/qa.md`](./docs/qa.md)。
- **语音播报、分段翻译与通知**：
  - 思考摘要支持按段并发翻译，正文到达时自动跳过剩余摘要播报；
  - 仅 `ERROR` 级别进入错误记录与未读角标；Android 客户端按会话合并通知气泡。

---

## 环境要求

- **操作系统**：Linux（支持 `systemd --user`）
- **Rust 工具链**：用于编译 `backend/`（`cargo build --release`）
- **Node.js**：18+（用于构建 `frontend/` 静态资源）
- **Python 3**：系统自带即可（运行独立 `qa` CLI，零第三方依赖）
- **Antigravity CLI（`agy`）**：已登录并可正常运行 `agy acp --stdio`

---

## 构建与安装

`install.sh` 仅负责编译（可加 `--skip-build` 跳过）与安装文件，**不会自动启动或重启服务**：

```bash
# 全量构建并安装 agy-remote、qa CLI、前端静态资源与 systemd 单元文件
./install.sh

# 已手动编译后仅安装产物
./install.sh --skip-build
```

安装产物路径：
- 后端二进制：`~/.local/bin/agy-remote`
- QA CLI 工具：`~/.local/bin/qa`
- 前端静态资源：`~/.local/share/agy-remote/frontend/dist/`
- 运行时数据与配置：`~/.local/share/agy-remote/`（SQLite、`config.json`、`uploads/`、`qa/`、`logs/`）
- 用户级服务单元：`~/.config/systemd/user/agy-remote.service`

手动加载与启停服务：

```bash
systemctl --user daemon-reload
systemctl --user enable --now agy-remote.service
systemctl --user restart agy-remote.service
```

---

## 测试验证

```bash
# 后端单元测试
cargo test --manifest-path backend/Cargo.toml

# QA CLI 单元测试
python3 -B -m unittest tests/test_qa_cli.py -v

# 前端类型检查与生产构建
npm --prefix frontend run build
```
