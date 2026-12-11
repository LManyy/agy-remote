import { spawn, type ChildProcess } from 'node:child_process'
import fs from 'node:fs'
import net from 'node:net'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import type { Page } from '@playwright/test'

export const ROOT_DIR = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..')

// Mock 使用采样确认的 ACP 字段；不运行真实 Agent，不读写用户会话。
const MOCK_ACP = `#!/usr/bin/python3
import json, sys, uuid
if "--version" in sys.argv:
    print("Mock ACP 1.0")
    sys.exit(0)

def send(value):
    print(json.dumps(value, ensure_ascii=False), flush=True)

def update(kind, **fields):
    send({"jsonrpc":"2.0", "method":"session/update", "params":{"sessionId":sid, "update":{"sessionUpdate":kind, **fields}}})

def configs(mode="default"):
    return [
        {"id":"mode", "name":"模式", "type":"select", "currentValue":mode, "options":[{"value":"default","name":"默认"},{"value":"accept-edits","name":"允许编辑"}]},
        {"id":"model", "name":"模型", "type":"select", "currentValue":"gemini-4-neon", "options":[{"value":"gemini-4-neon","name":"Neon"},{"value":"gemini-4-carbon","name":"Carbon"}]},
        {"id":"thought_level", "name":"思考深度", "type":"select", "currentValue":"low", "options":[{"value":"low","name":"低"},{"value":"high","name":"高"}]}]

sid = ""
for line in sys.stdin:
    message = json.loads(line)
    method = message.get("method")
    rid = message.get("id")
    params = message.get("params") or {}
    result = {}
    if method == "initialize":
        result = {"protocolVersion":1, "agentInfo":{"name":"Mock", "version":"1"}, "agentCapabilities":{"loadSession":True}}
    elif method in ("session/new", "session/resume", "session/load"):
        sid = params.get("sessionId") or str(uuid.uuid4())
        update("available_commands_update", availableCommands=[{"name":"compact","description":"压缩上下文"}])
        update("session_info_update", title="隔离验收会话")
        result = {"sessionId":sid, "configOptions":configs()}
    elif method == "session/list":
        result = {"sessions":[]}
    elif method == "session/set_config_option":
        options = configs()
        for item in options:
            if item["id"] == params.get("configId"): item["currentValue"] = params["value"]
        update("config_option_update", configOptions=options)
        result = {"configOptions":options}
    elif method == "session/set_mode":
        update("current_mode_update", modeId=params["modeId"])
    elif method == "session/prompt":
        prompt = " ".join(block.get("text", "") for block in params.get("prompt", []))
        update("agent_thought_chunk", content={"type":"text","text":"I will inspect the implementation carefully before responding."})
        update("tool_call", toolCallId="mock-tool", name="read_file", title="查看文件", status="completed")
        text = ("这是用于验证语音分段和预取的回复。" * 25) if "long audio" in prompt else "E2E_OK_P3：已完成隔离测试。"
        update("agent_message_chunk", content={"type":"text","text":text})
        result = {"stopReason":"end_turn", "usage":{"totalTokens":42}}
    elif method == "session/cancel":
        continue
    if rid is not None:
        send({"jsonrpc":"2.0", "id":rid, "result":result})
`

export class IsolatedServer {
  process: ChildProcess | null = null
  root = ''
  url = ''

  async start() {
    this.root = fs.mkdtempSync(path.join(ROOT_DIR, '.tmp', 'pw-e2e-'))
    const bin = path.join(this.root, 'bin')
    fs.mkdirSync(bin)
    fs.writeFileSync(path.join(bin, 'agy'), MOCK_ACP, { mode: 0o755 })
    fs.writeFileSync(path.join(this.root, 'config.json'), JSON.stringify({ allowed_ips: ['127.0.0.1/32', '::1/128'], translate_url: 'off' }))
    const port = await new Promise<number>((resolve, reject) => {
      const server = net.createServer()
      server.on('error', reject)
      server.listen(0, '127.0.0.1', () => {
        const address = server.address()
        const port = typeof address === 'object' && address ? address.port : 0
        server.close(() => resolve(port))
      })
    })
    this.url = `http://127.0.0.1:${port}`
    this.process = spawn(path.join(ROOT_DIR, 'backend/target/debug/remote-server'), [
      '--host', '127.0.0.1', '--port', String(port), '--data-dir', this.root,
      '--static-dir', path.join(ROOT_DIR, 'frontend/dist'),
    ], { cwd: this.root, stdio: ['ignore', 'ignore', 'pipe'],
      env: { ...process.env, PATH: `${bin}:${process.env.PATH}`, TMPDIR: this.root, PYTHONDONTWRITEBYTECODE: '1', AGY_REMOTE_DISABLE_TUI: '1' } })
    let errors = ''
    this.process.stderr?.on('data', chunk => { errors += String(chunk) })
    const deadline = Date.now() + 15000
    while (Date.now() < deadline) {
      if (this.process.exitCode !== null) throw new Error(`Test server failed: ${errors}`)
      try { if ((await fetch(`${this.url}/api/v1/health`)).ok) return } catch { /* 等待测试服务。 */ }
      await new Promise(resolve => setTimeout(resolve, 100))
    }
    throw new Error(`Test server timed out: ${errors}`)
  }

  async preparePage(page: Page) {
    await page.route('**/api/v1/projects', route => route.fulfill({ json: { projects: [
      { id: 'test', name: '隔离测试项目', cwd: this.root, sessions: [] },
    ] } }))
    // P3 的重点是 ACP 交互，翻译功能由 P4 独立 Mock 验证。
    await page.route('**/api/v1/translate', route => route.fulfill({ json: {
      translation: '我会仔细检查实现再回复。', cached: false, short_circuited: false, model: 'q4',
    } }))
  }

  async stop() {
    const child = this.process
    try {
      if (child && child.exitCode === null) {
        const exited = new Promise<number | null>(resolve => child.once('exit', code => resolve(code)))
        child.kill('SIGINT')
        const timer = setTimeout(() => child.kill('SIGKILL'), 10000)
        const code = await exited
        clearTimeout(timer)
        if (code !== 0) throw new Error(`Test server exited with ${code}`)
      }
    } finally {
      if (this.root) fs.rmSync(this.root, { recursive: true, force: true })
    }
  }
}
