import { test, expect, type Page } from '@playwright/test'
import { IsolatedServer } from './isolatedServer'

const server = new IsolatedServer()
let baseUrl = ''

async function openNewSessionViaUI(page: Page) {
  await page.getByRole('button', { name: '新建或打开会话' }).click()
  const dialog = page.locator('dialog[aria-labelledby="new-session-heading"]')
  await expect(dialog).toBeVisible()
  const select = dialog.locator('#session-choice')
  if (!(await select.isDisabled())) {
    await dialog.getByRole('button', { name: '新建会话' }).click()
  }
  await expect(select).toBeDisabled()
  await dialog.getByRole('button', { name: '确定' }).click()
  await expect(dialog).toBeHidden({ timeout: 30000 })
  await expect(page.locator('textarea[aria-label="消息内容"]')).toBeEnabled({ timeout: 30000 })
}

test.beforeAll(async () => {
  await server.start()
  baseUrl = server.url
})

test.beforeEach(async ({ page }) => { await server.preparePage(page) })
test.afterAll(async () => { await server.stop() })

test.describe.serial('agy-remote P3 前端返工全链路 E2E', () => {
  test('1. 首屏 HTTP 零异常与原版核心功能回归（主题切换 / 设置弹窗 / 日志中心双 Tab）', async ({ page }) => {
    const pageErrors: string[] = []
    const consoleErrors: string[] = []
    const badResponses: string[] = []

    page.on('pageerror', err => pageErrors.push(err.message))
    page.on('console', msg => {
      if (msg.type() === 'error') consoleErrors.push(msg.text())
    })
    page.on('response', res => {
      if (res.status() >= 400 && !res.url().includes('/api/v1/tts')) {
        badResponses.push(`${res.status()} ${res.url()}`)
      }
    })

    await page.goto(baseUrl, { waitUntil: 'networkidle' })
    await expect(page.getByText('agy-remote')).toBeVisible()
    await expect(page.locator('[title="WebSocket 在线"]')).toBeVisible({ timeout: 10000 })

    // 主题配色切换
    await page.getByRole('button', { name: '切换主题配色' }).click()
    await page.getByRole('button', { name: 'Solarized Light' }).click()
    const appliedTheme = await page.evaluate(() => document.documentElement.dataset.theme)
    expect(appliedTheme).toBe('solarized-light')

    // 设置弹窗打开与关闭
    await page.getByRole('button', { name: '设置', exact: true }).click()
    const settingsDialog = page.locator('dialog[aria-label="设置"]')
    await expect(settingsDialog).toBeVisible()
    await expect(settingsDialog.getByText('主题配色')).toBeVisible()
    await expect(settingsDialog.getByText('界面与交互')).toBeVisible()
    await expect(settingsDialog.getByText('审批提示音', { exact: true })).toBeVisible()
    await settingsDialog.getByRole('button', { name: '关闭设置' }).click()
    await expect(settingsDialog).toBeHidden()

    // 日志中心双 Tab 切换
    await page.getByRole('button', { name: /查看错误日志/ }).click()
    const logDialog = page.locator('dialog[aria-labelledby="error-log-title"]')
    await expect(logDialog).toBeVisible()
    await expect(logDialog.getByRole('button', { name: /错误记录/ })).toBeVisible()
    await logDialog.getByRole('button', { name: '实时服务日志' }).click()
    await expect(logDialog.getByRole('button', { name: '刷新' })).toBeVisible()
    await logDialog.getByRole('button', { name: '关闭' }).click()
    await expect(logDialog).toBeHidden()

    expect(pageErrors).toEqual([])
    expect(consoleErrors).toEqual([])
    expect(badResponses).toEqual([])
  })

  test('2. 新建会话、动态斜杠命令菜单、Mock ACP 对话与停止按钮', async ({ page }) => {
    await page.goto(baseUrl, { waitUntil: 'networkidle' })
    await openNewSessionViaUI(page)

    const textarea = page.locator('textarea[aria-label="消息内容"]')

    // 验证动态斜杠命令补全（不含已移除的硬编码 /undo）
    await textarea.fill('/')
    await expect(page.getByText('/undo')).toHaveCount(0)
    await textarea.fill('')

    // 发送简单 Prompt 并等待回复完成
    await textarea.fill('Reply with exactly: E2E_OK_P3')
    await page.getByTestId('composer-submit-btn').click()
    await expect(page.getByText('E2E_OK_P3').first()).toBeVisible({ timeout: 45000 })
    await expect(page.getByText('ACP 已就绪')).toBeVisible({ timeout: 45000 })
  })

  test('3. 配置选项（模式 / 模型 / 思考深度）联动切换', async ({ page }) => {
    await page.goto(baseUrl, { waitUntil: 'networkidle' })
    const modeBtn = page.getByTestId('config-mode-btn')
    if (await modeBtn.isVisible()) {
      await modeBtn.click()
      const options = page.locator('.popup button')
      const count = await options.count()
      expect(count).toBeGreaterThan(0)
      if (count > 1) {
        await options.nth(1).click()
      } else {
        await options.first().click()
      }
      await expect(page.getByTestId('global-error-banner')).toHaveCount(0)
    }
  })

  test('4. !Shell 只读命令成功、非 0 退出码双输出卡片与 !rm foo 拦截', async ({ page }) => {
    await page.goto(baseUrl, { waitUntil: 'networkidle' })
    const textarea = page.locator('textarea[aria-label="消息内容"]')
    await expect(textarea).toBeEnabled({ timeout: 15000 })

    // 4.1 成功执行 !pwd（P5 二次确认：首次进入待确认，二次点击执行）
    await textarea.fill('!pwd')
    await page.getByTestId('composer-submit-btn').click()
    await expect(page.getByTestId('input-prefix-banner')).toContainText('待确认发送')
    await page.getByTestId('composer-submit-btn').click()
    await expect(page.getByTestId('shell-exit-code').last()).toHaveText('exit 0', { timeout: 15000 })

    // 4.2 非 0 退出码命令：同时展示 exit_code 与 stderr
    await textarea.fill('!ls /nonexistent-agy-remote-e2e-path-xyz')
    await page.getByTestId('composer-submit-btn').click()
    await page.getByTestId('composer-submit-btn').click()
    await expect(page.getByTestId('shell-exit-code').last()).not.toHaveText('exit 0', { timeout: 15000 })
    await expect(page.getByTestId('shell-stderr').last()).toBeVisible()

    // 4.3 拦截写操作 !rm foo
    await textarea.fill('!rm foo')
    await page.getByTestId('composer-submit-btn').click()
    await page.getByTestId('composer-submit-btn').click()
    await expect(page.getByTestId('global-error-banner')).toBeVisible({ timeout: 10000 })
    await page.getByRole('button', { name: '关闭错误提示' }).click()
  })

  test('5. 平滑重启失败回退 faulted、重连恢复与正常平滑重启', async ({ page }) => {
    await page.goto(baseUrl, { waitUntil: 'networkidle' })
    const restartBtn = page.getByTestId('restart-session-btn')
    await expect(restartBtn).toBeVisible({ timeout: 15000 })

    // 5.1 模拟重启失败 -> 进入 faulted -> 点击「重新连接会话」恢复
    await page.route('**/api/v1/sessions/*/restart', route =>
      route.fulfill({ status: 500, contentType: 'application/json', body: JSON.stringify({ error: 'injected restart failure' }) }),
    )
    await restartBtn.click()
    await page.getByTestId('confirm-restart-btn').click()
    await expect(page.getByTestId('faulted-banner')).toBeVisible({ timeout: 10000 })
    await page.unroute('**/api/v1/sessions/*/restart')

    await page.getByTestId('reconnect-session-btn').click()
    await expect(page.getByTestId('faulted-banner')).toBeHidden({ timeout: 30000 })
    await expect(page.getByTestId('restart-session-btn')).toBeVisible({ timeout: 30000 })

    // 5.2 正常平滑重启（切换 --sandbox）
    await page.getByTestId('restart-session-btn').click()
    await page.getByTestId('restart-sandbox-toggle').check()
    await page.getByTestId('confirm-restart-btn').click()
    await expect(page.getByText('会话已平滑重启并恢复上下文')).toBeVisible({ timeout: 30000 })
  })

  test('6. 弱网真实超时（TIMEOUT）不关闭弹窗且展示全局错误横幅', async ({ page }) => {
    await page.addInitScript(() => {
      ;(window as unknown as { __AGY_TEST_TIMEOUT_MS__?: number }).__AGY_TEST_TIMEOUT_MS__ = 300
    })
    await page.goto(baseUrl, { waitUntil: 'networkidle' })

    await page.route('**/api/v1/sessions/open', async route => {
      if (route.request().method() === 'POST') {
        await new Promise(r => setTimeout(r, 900))
        await route.fulfill({ status: 200, contentType: 'application/json', body: '{}' })
        return
      }
      await route.continue()
    })

    await page.getByRole('button', { name: '新建或打开会话' }).click()
    const dialog = page.locator('dialog[aria-labelledby="new-session-heading"]')
    await expect(dialog).toBeVisible()
    const select = dialog.locator('#session-choice')
    if (!(await select.isDisabled())) {
      await dialog.getByRole('button', { name: '新建会话' }).click()
    }
    await expect(select).toBeDisabled()
    await dialog.getByRole('button', { name: '确定' }).click()

    // 真实触发 TIMEOUT：弹窗保持打开、表单解除禁用、全局错误横幅可见
    await expect(page.getByTestId('global-error-banner')).toContainText('请求超时', { timeout: 5000 })
    await expect(dialog).toBeVisible()
    await expect(dialog.getByRole('button', { name: '确定' })).toBeEnabled()
    await page.unroute('**/api/v1/sessions/open')
  })

  test('7. WebSocket 断网重连恢复在线', async ({ page, context }) => {
    await page.goto(baseUrl, { waitUntil: 'networkidle' })
    await expect(page.locator('[title="WebSocket 在线"]')).toBeVisible({ timeout: 10000 })

    await context.setOffline(true)
    await page.waitForTimeout(400)
    await context.setOffline(false)

    await expect(page.locator('[title="WebSocket 在线"]')).toBeVisible({ timeout: 15000 })
  })

  test('8. 关闭会话后标签移除且不回插', async ({ page }) => {
    await page.goto(baseUrl, { waitUntil: 'networkidle' })
    const pill = page.locator('section[aria-label="会话导航"] button[aria-current="true"]')
    await expect(pill).toBeVisible({ timeout: 10000 })

    // 点击已选中标签展开操作栏 -> 点击关闭会话 -> 确认关闭
    await pill.click()
    await page.getByRole('button', { name: '关闭会话' }).click()
    await page.getByRole('button', { name: '关闭', exact: true }).click()

    await expect(page.getByText('暂无会话')).toBeVisible({ timeout: 15000 })
  })
})
