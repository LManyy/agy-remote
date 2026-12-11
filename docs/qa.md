# QA 链式问答工具（`qa` CLI + Web QA 面板）

## 1. 架构与存储规范

- **零独立服务**：复用 `agy-remote` 后端与独立 Python CLI 工具（`~/.local/bin/qa`，纯标准库，随 `./install.sh` 安装到与 `agy-remote` 同路径）。
- **目录结构**：
  - 活跃会话：`~/.local/share/agy-remote/qa/<session_id>/qa.json`
  - 进程间锁：`~/.local/share/agy-remote/qa/<session_id>/qa.json.lock`（Rust 后端与 Python `qa` CLI 共用 `flock` 排他/共享锁）
  - 自动备份：`~/.local/share/agy-remote/qa/<session_id>/backups/`（每次写入前自动备份，滚动保留最近 **3 份**）
- **15 天延迟清理**：
  - 删除会话时不会立即删除 QA 文件，而是将 `qa/<session_id>` 重命名为 `qa/<session_id>.bak` 并记录删除时间；
  - 服务启动及后台每小时巡检会自动清理超过 **15 天** 的 `*.bak` 目录。
- **并发与防覆盖**：
  - 写入统一走乐观锁版本号（`base_rev`）+ `flock` 文件锁 + 临时文件原子替换；
  - 会话运行中前端禁止重复发送，防止旧版改写与旧版回复冲突。

---

## 2. `qa` CLI 命令参考（供 Agent 使用）

Agent 仅拥有**只读查询**与**单向追加回复**权限，禁止修改已有历史或直接编辑 `.json` 文件：

```bash
# 查看所有待回复的 QA 链（默认省略已完结与等待用户输入的链，以节省 Token）
qa list <qa_file>

# 查看全部链（含已完结与等待用户输入）
qa list <qa_file> --all

# 查看指定链的完整历史（仅在上下文不足时使用）
qa show <qa_file> <chain_id>

# 单条追加回复（一条 QA 链在一轮 QA 中只允许追加一条回复，统一通过标准输入传入）
qa <qa_file> <chain_id> - <<'EOF'
你的 Markdown 回复内容
EOF

# 多条链批量追加回复（仅支持严格 JSON 对象，全成功或全回滚）
qa batch <qa_file> - <<'EOF'
{
  "c1": "链 c1 的 Markdown 回复",
  "c2": "链 c2 的 Markdown 回复"
}
EOF
```

---

## 3. Agent 提示词（推荐写入全局 `~/.gemini/GEMINI.md`）

将以下规则写入全局 `~/.gemini/GEMINI.md`（静态前缀永久命中缓存），之后每轮 `POST /api/v1/sessions/{id}/qa/send` 仅发送极短触发指令 `[QA] 使用QA指令，文件：<qa_file_path>`：

````markdown
QA指令，规则如下：
   1. 严禁直接读取或编辑该 JSON 文件，仅允许通过 `qa` 命令操作（下文 `<file>` 即指上述路径）。
   2. 运行 `qa list <file>` 查看待回复的 QA 链；`qa show <file> <chain_id>` 仅在上下文不足时使用。
   3. 一条 QA 链在一轮 QA 中只允许追加一条回复，统一通过标准输入传入：
      ```bash
      # 单条追加
      qa <file> <chain_id> - <<'EOF'
      <回复内容>
      EOF

      # 多条批量追加（优先，严格 JSON 对象）
      qa batch <file> - <<'EOF'
      {
        "c1": "<链 c1 的回复内容>",
        "c2": "<链 c2 的回复内容>"
      }
      EOF
      ```
   4. 全部回复完成后，简短告知已回复的链 ID 即可。
````

---

## 4. Web 端交互说明

- **入口**：每个会话输入框 `+` 右侧设有独立 `QA` 按钮；收到 QA 回复的消息卡片顶部会显示显眼的 `QA 面板` 徽标，点击后先从服务端拉取最新版 `.qa` 数据再打开面板。
- **链式时间轴**：分组内按倒序展示（最新节点在最上方），内容支持 Markdown 渲染。
- **追加与修改**：每条链默认仅允许追加 1 条未提交草稿，追加后可修改或删除，提交给 Agent 后锁定。
- **一键完结与折叠**：每个已提交节点带「完结」按钮，点击后自动标记本条及之前所有节点为已完结，并统一折叠为单个可展开节点。
- **自动保存与防误刷新**：草稿 300ms 防抖自动保存至浏览器本地缓存，关闭/切页时强制保存，面板打开期间拦截 `Ctrl+R` / `Cmd+R` / `F5`。
