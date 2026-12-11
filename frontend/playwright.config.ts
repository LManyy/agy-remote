import { defineConfig } from '@playwright/test'
import path from 'node:path'
import fs from 'node:fs'
import { fileURLToPath } from 'node:url'

const currentDir = path.dirname(fileURLToPath(import.meta.url))
const projectRoot = path.resolve(currentDir, '..')

const browserTemp = path.join(projectRoot, '.tmp', 'playwright-runtime')
fs.mkdirSync(browserTemp, { recursive: true })
process.env.TMPDIR = browserTemp
process.env.TMP = browserTemp
process.env.TEMP = browserTemp

export default defineConfig({
  testDir: './e2e',
  timeout: 45_000,
  fullyParallel: false,
  workers: 1,
  outputDir: path.join(projectRoot, '.tmp', 'pw-test-results'),
  use: {
    headless: true,
    viewport: { width: 1440, height: 900 },
  },
})
