import { test, expect, type Page } from '@playwright/test'
import { IsolatedServer } from './isolatedServer'

test.describe.serial('P4 语音与本地翻译', () => {
  let server: IsolatedServer

  test.beforeEach(async ({ page }) => {
    server = new IsolatedServer()
    await server.start()
    await server.preparePage(page)
    await page.request.patch(`${server.url}/api/v1/settings`, { data: { include_thinking: false, global_auto_play: false } })
    await page.addInitScript(() => {
      const state = { plays: 0, active: null as any, instances: [] as any[] }
      ;(window as any).__audio = state
      ;(window as any).Audio = class {
        paused = true
        volume = 1
        currentTime = 0
        duration = 2
        src = ''
        onended: (() => void) | null = null
        onerror: (() => void) | null = null
        ontimeupdate: (() => void) | null = null
        ondurationchange: (() => void) | null = null
        constructor() { state.instances.push(this) }
        async play() { this.paused = false; state.active = this; state.plays++; this.ontimeupdate?.() }
        pause() { this.paused = true }
        removeAttribute() { this.src = '' }
        load() {}
      }
    })
  })

  test.afterEach(async () => { await server.stop() })

  async function enableTts(page: Page, online = true) {
    await page.route('**/api/v1/tts/status', route => route.fulfill({ json: {
      enabled: true, online, base_url: 'http://mock', source_dir: '', error: online ? '' : 'TTS 服务离线',
    } }))
    await page.route('**/api/v1/tts/voices', route => route.fulfill({ json: {
      voices: [{ name: '中文音色', locale: 'zh-CN', locale_name: '中文', installed: true }],
    } }))
  }

  async function createTurn(long = false) {
    const opened = await serverRequest('/api/v1/sessions/open', { cwd: server.root })
    const sid = opened.session.session_id
    await serverRequest(`/api/v1/sessions/${sid}/prompt`, { text: long ? 'long audio' : 'test reply' })
    await expect.poll(async () => {
      const response = await fetch(`${server.url}/api/v1/sessions/${sid}/turns`)
      const body = await response.json()
      return body.turns[0]?.status
    }).toBe('done')
    return sid
  }

  async function serverRequest(path: string, data: unknown) {
    const response = await fetch(`${server.url}${path}`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(data) })
    expect(response.ok).toBeTruthy()
    return response.json()
  }

  test('本地翻译文案、并发触发去重与原文切换', async ({ page }) => {
    await page.request.patch(`${server.url}/api/v1/settings`, { data: { include_thinking: true } })
    await enableTts(page)
    let translations = 0
    await page.route('**/api/v1/translate', async route => {
      translations++
      await new Promise(resolve => setTimeout(resolve, 150))
      await route.fulfill({ json: { translation: '我会仔细检查实现再回复。', cached: false, short_circuited: false } })
    })
    await createTurn()
    await page.goto(server.url)
    await expect(page.getByText('我会仔细检查实现再回复。', { exact: true })).toBeVisible()
    await page.getByRole('button', { name: '查看原文', exact: true }).click()
    await expect(page.getByText('I will inspect the implementation carefully before responding.', { exact: true })).toBeVisible()
    await page.getByRole('button', { name: '查看译文', exact: true }).click()
    expect(translations).toBe(1)
    await page.getByRole('switch', { name: /开启本地 TTS/ }).click()
    await page.getByRole('button', { name: '设置', exact: true }).click()
    await expect(page.getByText('非中文思考摘要自动翻译（本地翻译）', { exact: true })).toBeVisible()
  })

  test('PC 分段预取、暂停继续、进度音量与队列切换取消', async ({ page }) => {
    const errors: string[] = []
    page.on('pageerror', error => errors.push(error.message))
    page.on('console', message => { if (message.type() === 'error') errors.push(message.text()) })
    await enableTts(page)
    const texts: string[] = []
    await page.route('**/api/v1/tts/synthesize', async route => {
      texts.push(route.request().postDataJSON().text)
      await route.fulfill({ contentType: 'audio/wav', body: Buffer.from('RIFFmockWAVE') })
    })
    await createTurn(true)
    await page.goto(server.url)
    await page.getByRole('switch', { name: /开启本地 TTS/ }).click()
    const contentBlock = page.locator('[data-block-section="content"]').first()
    await expect(contentBlock).toBeVisible()
    await contentBlock.dblclick()
    await expect.poll(() => texts.length).toBe(2)
    expect(texts.every(text => Array.from(text).length <= 180)).toBeTruthy()
    expect(await page.evaluate(() => (window as any).__audio.plays)).toBe(1)
    await page.getByRole('button', { name: '暂停', exact: true }).click()
    expect(await page.evaluate(() => (window as any).__audio.active.paused)).toBeTruthy()
    await page.getByRole('button', { name: '播放', exact: true }).click()
    expect(await page.evaluate(() => (window as any).__audio.active.paused)).toBeFalsy()
    await page.evaluate(() => (window as any).__audio.active.onended())
    await expect.poll(() => page.evaluate(() => (window as any).__audio.plays)).toBe(3)
    await expect.poll(() => texts.length).toBe(3)
    await expect(page.locator('progress').first()).toHaveAttribute('max', '2')
    await page.getByRole('switch', { name: /关闭本地 TTS/ }).click()
    expect(await page.evaluate(() => (window as any).__audio.active.paused)).toBeTruthy()
    expect(errors).toEqual([])
  })

  test('TTS 离线自动复位与恢复连接不产生 console.error', async ({ page }) => {
    const errors: string[] = []
    page.on('console', message => { if (message.type() === 'error') errors.push(message.text()) })
    page.on('pageerror', error => errors.push(error.message))
    await enableTts(page, false)
    await page.goto(server.url)
    const toggle = page.getByRole('switch', { name: /开启本地 TTS/ })
    await toggle.click()
    await expect(toggle).toHaveAttribute('aria-checked', 'false')
    await expect(page.getByTestId('global-error-banner')).toContainText('TTS 服务离线')
    await page.unroute('**/api/v1/tts/status')
    await page.route('**/api/v1/tts/status', route => route.fulfill({ json: { enabled: true, online: true, base_url: 'mock', source_dir: '' } }))
    await toggle.click()
    await expect(page.getByRole('switch', { name: /关闭本地 TTS/ })).toHaveAttribute('aria-checked', 'true')
    expect(errors).toEqual([])
  })

  test('停止时中止在途预取，重新播放不会消费旧结果', async ({ page }) => {
    await enableTts(page)
    let requests = 0
    let releasePrefetch: (() => void) | undefined
    const prefetched = new Promise<void>(resolve => { releasePrefetch = resolve })
    const failures: string[] = []
    page.on('requestfailed', request => {
      if (request.url().endsWith('/api/v1/tts/synthesize')) failures.push(request.failure()?.errorText || '')
    })
    await page.route('**/api/v1/tts/synthesize', async route => {
      requests++
      if (requests === 2) await prefetched
      await route.fulfill({ contentType: 'audio/wav', body: Buffer.from('RIFFmockWAVE') }).catch(() => {})
    })
    await createTurn(true)
    await page.goto(server.url)
    await page.getByRole('switch', { name: /开启本地 TTS/ }).click()
    await page.locator('[data-block-section="content"]').first().dblclick()
    await expect.poll(() => requests).toBe(2)
    await page.getByRole('switch', { name: /关闭本地 TTS/ }).click()
    await expect.poll(() => failures.length).toBe(1)
    releasePrefetch?.()
    await page.getByRole('switch', { name: /开启本地 TTS/ }).click()
    await page.locator('[data-block-section="content"]').first().dblclick()
    await expect.poll(() => requests).toBe(4)
    expect(await page.evaluate(() => (window as any).__audio.plays)).toBe(2)
  })

  test('自动播报单游标支持上一条、下一条并响应关闭自动播放', async ({ page }) => {
    await enableTts(page)
    await page.route('**/api/v1/tts/synthesize', route => route.fulfill({ contentType: 'audio/wav', body: Buffer.from('RIFFmockWAVE') }))
    await page.goto(server.url)
    await page.getByRole('switch', { name: /开启本地 TTS/ }).click()
    await page.getByRole('switch', { name: '开启自动播放', exact: true }).click()
    const sid = await createTurn()
    await expect.poll(() => page.evaluate(() => (window as any).__audio.plays)).toBe(1)
    await serverRequest(`/api/v1/sessions/${sid}/prompt`, { text: 'second reply' })
    await expect(page.getByRole('button', { name: '下一条', exact: true })).toBeEnabled()
    await page.getByRole('button', { name: '下一条', exact: true }).click()
    await expect.poll(() => page.evaluate(() => (window as any).__audio.plays)).toBe(2)
    await page.getByRole('button', { name: '上一条', exact: true }).click()
    await expect.poll(() => page.evaluate(() => (window as any).__audio.plays)).toBe(3)
    await page.getByRole('switch', { name: '关闭自动播放', exact: true }).click()
    await expect.poll(() => page.evaluate(() => (window as any).__audio.active.paused)).toBeTruthy()
  })

  test('PC 开关 5 秒超时自动复位，迟到响应不会重新开启', async ({ page }) => {
    await enableTts(page)
    await page.goto(server.url)
    await page.unroute('**/api/v1/tts/status')
    let complete: (() => void) | undefined
    const delayed = new Promise<void>(resolve => { complete = resolve })
    await page.route('**/api/v1/tts/status', async route => {
      await delayed
      await route.fulfill({ json: { enabled: true, online: true, base_url: 'mock', source_dir: '' } })
    })
    await page.getByRole('switch', { name: /开启本地 TTS/ }).click()
    await expect(page.getByRole('switch', { name: /关闭本地 TTS/ })).toHaveAttribute('aria-checked', 'true')
    await expect(page.getByTestId('global-error-banner')).toContainText('5 秒内未连接成功', { timeout: 7000 })
    complete?.()
    await expect(page.getByRole('switch', { name: /开启本地 TTS/ })).toHaveAttribute('aria-checked', 'false')
  })

  test('移动端独立使用系统 TTS，翻译失败保留原文', async ({ page }) => {
    await page.addInitScript(() => {
      ;(window as any).__spoken = []
      ;(window as any).AgyAndroidTTS = {
        isReady: () => true,
        listVoices: () => JSON.stringify([{ name: '原生中文', locale: 'zh-CN' }]),
        speak: (_id: string, text: string) => { (window as any).__spoken.push(text); return true },
        stop: () => {},
      }
    })
    await page.request.patch(`${server.url}/api/v1/settings`, { data: { include_thinking: true } })
    await page.route('**/api/v1/translate', route => route.abort('failed'))
    await createTurn()
    await page.goto(server.url)
    await expect(page.getByText('I will inspect the implementation carefully before responding.', { exact: true })).toBeVisible()
    await expect(page.getByRole('switch', { name: /开启本地 TTS/ })).toHaveCount(0)
    await page.getByRole('button', { name: '朗读此轮回复' }).click()
    await expect.poll(() => page.evaluate(() => (window as any).__spoken.length)).toBe(1)
    await expect(page.getByTestId('global-error-banner')).toHaveCount(0)
  })
})
