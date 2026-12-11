import { test, expect } from '@playwright/test'
import { IsolatedServer } from './isolatedServer'

test.describe.serial('P5 配额展示、沙盒/无审批徽标与前缀交互', () => {
  let server: IsolatedServer

  test.beforeEach(async ({ page }) => {
    server = new IsolatedServer()
    await server.start()
    await server.preparePage(page)
  })

  test.afterEach(async () => {
    await server.stop()
  })

  test('双环配额展示、沙盒/无审批徽标、!二次确认与 / 命令白名单拦截', async ({ page }) => {
    // 1. Mock /api/v1/quota 返回真实结构
    await page.route('**/api/v1/quota*', route =>
      route.fulfill({
        json: {
          quota: {
            five_hour_pct: 92.5,
            weekly_pct: 88.2,
            five_hour_reset: '3h 20m',
            weekly_reset: '5d 12h',
            updated_at: Math.floor(Date.now() / 1000),
          },
          session_quotas: {},
          stale: false,
        },
      }),
    )

    // 2. 新建带 --sandbox 与 --dangerously-skip-permissions 的会话
    const openResp = await fetch(`${server.url}/api/v1/sessions/open`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({
        cwd: server.root,
        sandbox: true,
        dangerously_skip_permissions: true,
      }),
    })
    expect(openResp.ok).toBeTruthy()

    await page.goto(server.url, { waitUntil: 'networkidle' })

    // 3. 验证标签栏与输入区均显示「沙盒」与「无审批」徽标
    await expect(page.getByTestId('session-sandbox-badge').first()).toHaveText('沙盒')
    await expect(page.getByTestId('session-skip-perms-badge').first()).toHaveText('无审批')
    await expect(page.getByTestId('composer-sandbox-badge')).toHaveText('沙盒')
    await expect(page.getByTestId('composer-skip-perms-badge')).toHaveText('无审批')

    // 4. 点击双环配额按钮验证渲染真实数值
    await page.getByRole('button', { name: '查看额度与重置时间' }).click()
    await expect(page.getByText('92.5%')).toBeVisible()
    await expect(page.getByText('88.2%')).toBeVisible()

    // 5. 验证 ! 命令高亮、二次确认与 Esc 取消
    const textarea = page.locator('textarea[aria-label="消息内容"]')
    await textarea.fill('!pwd')
    await expect(page.getByTestId('input-prefix-banner')).toContainText('只读终端命令模式')
    await page.getByTestId('composer-submit-btn').click()
    await expect(page.getByTestId('input-prefix-banner')).toContainText('待确认发送')
    await textarea.press('Escape')
    await expect(page.getByTestId('input-prefix-banner')).not.toContainText('待确认发送')

    // 6. 验证 / 命令高亮及非白名单命令被后端 400 拦截
    await textarea.fill('/not_a_valid_cmd')
    await expect(page.getByTestId('input-prefix-banner')).toContainText('斜杠命令模式：/not_a_valid_cmd')
    await page.getByTestId('composer-submit-btn').click()
    await expect(page.getByTestId('global-error-banner')).toContainText('不支持的斜杠命令')

    // 7. 验证 $ 开头无前缀拦截提示
    await textarea.fill('$helper_action')
    await expect(page.getByTestId('input-prefix-banner')).toHaveCount(0)
  })

  test('WebSocket 两阶段有限重连：3s -> 15s -> 180s 停止并支持手动重连', async ({ page }) => {
    await page.addInitScript(() => {
      const delays: number[] = []
      const realSetTimeout = window.setTimeout.bind(window)
      const realDateNow = Date.now.bind(Date)
      let timeOffset = 0
      ;(window as any).__wsDelays = delays
      ;(window as any).__advanceNow = (ms: number) => { timeOffset += ms }
      ;(window as any).__forceFailWs = false
      Date.now = () => realDateNow() + timeOffset

      const RealWebSocket = window.WebSocket
      ;(window as any).WebSocket = class extends RealWebSocket {
        constructor(url: string | URL, protocols?: string | string[]) {
          const target = (window as any).__forceFailWs ? 'ws://127.0.0.1:1/ws' : url
          super(target, protocols)
          ;(window as any).__lastWs = this
        }
      }
      window.setTimeout = ((fn: TimerHandler, delay?: number, ...args: unknown[]) => {
        if (delay === 3000 || delay === 15000) {
          delays.push(delay)
          return realSetTimeout(fn, 40, ...args)
        }
        return realSetTimeout(fn, delay, ...args)
      }) as typeof window.setTimeout
    })

    await page.goto(server.url, { waitUntil: 'networkidle' })
    await expect(page.getByTitle('WebSocket 在线')).toBeVisible()

    // 1. 阶段一（0~60s）：触发断连，预期记录 3000ms 重连
    await page.evaluate(() => {
      ;(window as any).__forceFailWs = true
      ;(window as any).__lastWs?.close()
    })
    await expect.poll(() => page.evaluate(() => (window as any).__wsDelays.includes(3000))).toBe(true)

    // 2. 阶段二（60~180s）：推进时钟 70s，预期切换为 15000ms 重连
    await page.evaluate(() => { (window as any).__advanceNow(70_000) })
    await expect.poll(() => page.evaluate(() => (window as any).__wsDelays.includes(15000))).toBe(true)

    // 3. 阶段三（>=180s）：再推进时钟 120s，预期停止自动重连并展示手动「重连」按钮
    await page.evaluate(() => { (window as any).__advanceNow(120_000) })
    const manualBtn = page.getByTestId('ws-manual-reconnect-btn')
    await expect(manualBtn).toBeVisible({ timeout: 5000 })

    // 4. 恢复网络后点击手动「重连」按钮，恢复在线
    await page.evaluate(() => { ;(window as any).__forceFailWs = false })
    await manualBtn.click()
    await expect(page.getByTitle('WebSocket 在线')).toBeVisible({ timeout: 5000 })
  })

  test('发送消息按需预热本地翻译（查状态->未加载再预热->倒计时内不重复）', async ({ page }) => {
    let statusCalls = 0
    let warmupCalls = 0
    let warmed = false
    await page.route('**/api/v1/translate/status', async route => {
      statusCalls += 1
      await route.fulfill({
        json: {
          enabled: true,
          online: true,
          base_url: 'http://127.0.0.1:8787',
          state: warmed ? 'ready' : 'unloaded',
          idle_timeout_seconds: 120,
          unload_in_seconds: warmed ? 115 : null,
        },
      })
    })
    await page.route('**/api/v1/translate/warmup', async route => {
      warmupCalls += 1
      warmed = true
      await route.fulfill({ json: { status: 'loading', model: 'q4', already_loaded: false } })
    })

    const openResp = await fetch(`${server.url}/api/v1/sessions/open`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ cwd: server.root }),
    })
    expect(openResp.ok).toBeTruthy()

    await page.goto(server.url, { waitUntil: 'networkidle' })
    const input = page.locator('textarea[aria-label="消息内容"]')
    await expect(input).toBeVisible()

    // 首次发送消息：触发 查状态 -> 未加载再预热 -> 查状态
    await input.click()
    await input.fill('first prewarm prompt')
    await page.getByTestId('composer-submit-btn').click()
    await expect.poll(() => warmupCalls).toBe(1)
    await expect.poll(() => statusCalls).toBe(2)
    await expect(page.getByText('E2E_OK_P3：已完成隔离测试。').first()).toBeVisible({ timeout: 10_000 })

    // 倒计时内再次发送消息：不应重复调用预热接口
    await input.click()
    await input.fill('second prompt within ttl')
    await page.getByTestId('composer-submit-btn').click()
    await expect(page.getByText('E2E_OK_P3：已完成隔离测试。')).toHaveCount(2, { timeout: 10_000 })
    expect(warmupCalls).toBe(1)
    expect(statusCalls).toBe(2)
  })

  test('单游标播放：游标末尾下一条置灰，双击段落起播与设置文案校验', async ({ page }) => {
    await page.addInitScript(() => {
      ;(window as any).__audio = { plays: 0, active: null }
      ;(window as any).Audio = class {
        volume = 1
        duration = 2
        currentTime = 0
        paused = true
        onended: (() => void) | null = null
        ontimeupdate: (() => void) | null = null
        onloadedmetadata: (() => void) | null = null
        onerror: (() => void) | null = null
        play() {
          this.paused = false
          ;(window as any).__audio.plays += 1
          ;(window as any).__audio.active = this
          return Promise.resolve()
        }
        pause() { this.paused = true }
      }
      URL.createObjectURL = () => 'blob:mock'
      URL.revokeObjectURL = () => {}
    })
    await page.route('**/api/v1/tts/status', route =>
      route.fulfill({ json: { enabled: true, online: true, base_url: 'mock', source_dir: '' } }),
    )
    await page.route('**/api/v1/tts/voices', route => route.fulfill({ json: { voices: [] } }))
    await page.route('**/api/v1/tts/synthesize', route =>
      route.fulfill({ contentType: 'audio/wav', body: Buffer.from('RIFFmockWAVE') }),
    )

    const openResp = await fetch(`${server.url}/api/v1/sessions/open`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ cwd: server.root }),
    })
    expect(openResp.ok).toBeTruthy()

    await page.goto(server.url, { waitUntil: 'networkidle' })
    await page.getByRole('switch', { name: /开启本地 TTS/ }).click()

    const input = page.locator('textarea[aria-label="消息内容"]')
    await input.fill('cursor test message')
    await page.getByTestId('composer-submit-btn').click()
    await expect(page.getByText('E2E_OK_P3：已完成隔离测试。').first()).toBeVisible({ timeout: 10_000 })

    // 游标在末尾时「下一条」必须置灰禁用
    await expect(page.getByRole('button', { name: '下一条', exact: true })).toBeDisabled()

    // 双击正文段落即可起播
    const contentBlock = page.locator('[data-block-section="content"]').first()
    await contentBlock.dblclick()
    await expect.poll(() => page.evaluate(() => (window as any).__audio.plays)).toBe(1)

    // 校验设置弹窗文案精简准确
    await page.getByRole('button', { name: '设置', exact: true }).click()
    await expect(page.getByText('新消息与审批自动切换会话', { exact: true })).toBeVisible()
  })
})
