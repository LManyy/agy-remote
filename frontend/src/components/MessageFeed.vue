<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, reactive, ref, watch } from 'vue'
import {
  AlertTriangle,
  ArrowDown,
  Check,
  ChevronDown,
  ChevronUp,
  Circle,
  CircleDot,
  Download,
  FileText,
  Image as ImageIcon,
  Loader2,
  Terminal,
  User,
  Volume2,
  X,
} from 'lucide-vue-next'
import { api } from '../api/client'
import { useRemoteStore } from '../stores/remoteStore'
import type { ArtifactDoc, StoredTurn, ToolCallUpdate } from '../types'
import type { TurnBlock } from '../utils/turnBlocks'
import { renderMarkdown } from '../utils/markdown'

const IDLE_DELAY_MS = 5000

const props = withDefaults(defineProps<{ bottomInset?: number; conversationId?: string | null }>(), {
  bottomInset: 96,
  conversationId: undefined,
})

const store = useRemoteStore()
const effectiveSid = computed(() =>
  props.conversationId !== undefined ? props.conversationId : store.selectedSessionId,
)
const feedTurns = computed<StoredTurn[]>(() =>
  effectiveSid.value ? store.turnsForSession(effectiveSid.value) : [],
)
const feedShellCards = computed(() =>
  effectiveSid.value ? store.shellCardsForSession(effectiveSid.value) : [],
)
const navCursor = ref<{ turnId: number } | null>(null)
const feed = ref<HTMLElement | null>(null)
const highlightedId = ref<number | null>(null)
const isAtBottom = ref(true)
const hasUnseenNewMessage = ref(false)
const openArtifact = ref<ArtifactDoc | null>(null)
const loadingArtifactPath = ref('')
const previewImage = ref<{ path: string; name: string; url: string; downloadUrl: string; error: boolean } | null>(null)
const thinkingExpanded = reactive<Record<number, boolean>>({})
const thinkingOriginal = reactive<Record<number, boolean>>({})

function getBlocks(turn: StoredTurn): TurnBlock[] {
  if (thinkingOriginal[turn.id]) {
    // 用户手动切回「查看原文」时，用原文切分摘要段
    return store.getBlocksForTurn({ ...turn }).map(b => b)
  }
  return store.getBlocksForTurn(turn)
}

function getThinkingBlocks(turn: StoredTurn): TurnBlock[] {
  const blocks = getBlocks(turn).filter(b => b.section === 'thinking')
  if (!thinkingOriginal[turn.id] || !store.thinkingTranslations[turn.id]) return blocks
  // 查看原文模式下，若当前有译文覆盖，展示原始思考摘要文本
  const raw = turn.thinking_text.trim()
  if (!raw) return blocks
  const parts = raw.split(/\n{2,}/).map(s => s.trim()).filter(Boolean)
  return parts.map((md, idx) => ({
    index: blocks[idx]?.index ?? idx,
    section: 'thinking' as const,
    kind: 'thinking' as const,
    markdown: md,
    speechSegments: blocks[idx]?.speechSegments ?? [],
    closed: blocks[idx]?.closed ?? true,
    playable: blocks[idx]?.playable ?? true,
  }))
}

function getContentBlocks(turn: StoredTurn): TurnBlock[] {
  return getBlocks(turn).filter(b => b.section === 'content')
}

function isQaTurn(turn: StoredTurn): boolean {
  const t = turn.user_text?.trim() || ''
  return /(?:^|\n)\[QA\](?:\s|$)/.test(t)
}

function openTurnQaPanel(sessionId: string) {
  window.dispatchEvent(new CustomEvent('agy:open-qa', { detail: { sessionId } }))
}

function isBlockActive(turn: StoredTurn, block: TurnBlock): boolean {
  return (
    store.currentPlayingTurnId === turn.id &&
    store.currentPlayingBlockIndex === block.index
  )
}

function handleBlockDoubleClick(event: MouseEvent, turn: StoredTurn, block: TurnBlock) {
  if (!store.ttsEnabled || !block.playable) return
  // 若双击在按钮或链接上则忽略
  const target = event.target as HTMLElement | null
  if (target?.closest('a, button')) return
  window.getSelection()?.removeAllRanges()
  store.playBlock(turn.session_id, turn.id, block.index)
}

let lastTapTime = 0
let lastTapKey = ''
let touchMoved = false
let touchStartX = 0
let touchStartY = 0

function handleBlockTouchStart(event: TouchEvent) {
  const t = event.touches[0]
  touchMoved = false
  if (t) {
    touchStartX = t.clientX
    touchStartY = t.clientY
  }
}

function handleBlockTouchEnd(event: TouchEvent, turn: StoredTurn, block: TurnBlock) {
  if (!store.ttsEnabled || !block.playable) return
  const t = event.changedTouches[0]
  if (t && (Math.abs(t.clientX - touchStartX) > 12 || Math.abs(t.clientY - touchStartY) > 12)) {
    touchMoved = true
  }
  if (touchMoved) return
  const now = Date.now()
  const key = `${turn.id}:${block.index}`
  if (lastTapKey === key && now - lastTapTime <= 340) {
    lastTapTime = 0
    lastTapKey = ''
    store.playBlock(turn.session_id, turn.id, block.index)
  } else {
    lastTapTime = now
    lastTapKey = key
  }
}

watch(() => feedTurns.value.map(turn => [turn.id, turn.thinking_text, turn.status]), () => {
  for (const turn of feedTurns.value) {
    if (isThinkingExpanded(turn.id)) void store.translateThinking(turn)
  }
}, { immediate: true })

function isThinkingExpanded(turnId: number): boolean {
  if (turnId in thinkingExpanded) return thinkingExpanded[turnId]
  return true
}

function toggleThinking(turnId: number) {
  thinkingExpanded[turnId] = !isThinkingExpanded(turnId)
  if (thinkingExpanded[turnId]) {
    const turn = feedTurns.value.find(item => item.id === turnId)
    if (turn) void store.translateThinking(turn)
  }
}

// 交互空闲检测：仅在开启「自动跟随定位」时，停止操作满 5 秒自动滚回播放位（空闲时滚到新消息）
let lastUserActivityAt = 0
let idleTimer: number | undefined
let pendingAutoScroll: (() => void) | null = null
let hasInitialScrolled = false
let programmaticScrollTimer: number | undefined

function clearProgrammaticScroll() {
  window.clearTimeout(programmaticScrollTimer)
  programmaticScrollTimer = undefined
}

function markProgrammaticScroll() {
  window.clearTimeout(programmaticScrollTimer)
  // 兼容未触发 scrollend 的情况
  programmaticScrollTimer = window.setTimeout(clearProgrammaticScroll, 1500)
}

function getScrollContainer(): HTMLElement | null {
  return feed.value?.parentElement ?? null
}

function clearIdleScroll() {
  window.clearTimeout(idleTimer)
  idleTimer = undefined
  pendingAutoScroll = null
}

const effectiveSession = computed(() =>
  effectiveSid.value ? store.sessions.find(s => s.session_id === effectiveSid.value) ?? null : null,
)
const sessionDisplayLabel = computed(() => {
  const s = effectiveSession.value
  if (!s) return '会话'
  const proj = s.cwd.split('/').filter(Boolean).pop() || ''
  return [proj, s.title].filter(Boolean).join(' · ') || s.session_id.slice(0, 8)
})
const hasRunningCard = computed(() =>
  feedTurns.value.some(t => t.status === 'running'),
)
const showEmptyWindowThinking = computed(() => {
  if (hasRunningCard.value) return false
  if (effectiveSid.value && store.isSessionSending(effectiveSid.value)) return true
  return (
    effectiveSession.value?.run_state === 'running' ||
    effectiveSession.value?.run_state === 'waiting_approval'
  )
})

function isTurnGenerating(turn: StoredTurn): boolean {
  return Boolean(turn.response_text || turn.thinking_text || (turn.tool_calls && turn.tool_calls.length))
}

function isCompactTurn(turn: StoredTurn): boolean {
  return turn.user_text.trim().startsWith('/compact')
}

function getRunningBadgeText(turn: StoredTurn): string {
  if (isCompactTurn(turn)) return '压缩中'
  return isTurnGenerating(turn) ? '生成中' : '思考中'
}

function getRunningHintText(turn: StoredTurn): string {
  if (isCompactTurn(turn)) return '正在压缩会话上下文…'
  return isTurnGenerating(turn)
    ? '生成中，正在组织完整回复…'
    : '思考中，等待模型响应…'
}

function isTurnVisible(turnId: number): boolean {
  return feedTurns.value.some(t => t.id === turnId)
}

async function scrollToBottom(behavior: ScrollBehavior = 'auto', force = false) {
  await nextTick()
  if (!force && behavior === 'smooth' && !store.settings.auto_jump_new_message) return
  const container = getScrollContainer()
  if (!container) return
  markProgrammaticScroll()
  container.scrollTo({ top: container.scrollHeight, behavior })
}

function markUserActivity() {
  lastUserActivityAt = Date.now()
  if (!store.settings.auto_jump_new_message) {
    clearIdleScroll()
    return
  }
  if (pendingAutoScroll && isAtBottom.value) {
    scheduleIdleScroll(pendingAutoScroll)
  } else if (!isAtBottom.value) {
    clearIdleScroll()
  }
}

const activityEvents = ['mousemove', 'wheel', 'touchmove'] as const

interface ParsedAskQuestionOption {
  index: string
  label: string
  rawLabel: string
  recommended: boolean
}

interface ParsedAskQuestion {
  prefixMarkdown: string
  question: string
  options: ParsedAskQuestionOption[]
  suffixMarkdown: string
}

function parseAskQuestionTurn(turn: StoredTurn): ParsedAskQuestion | null {
  const hasAskTool = (turn.tool_calls || []).some((tc) => {
    const name = (tc.name || '').toLowerCase()
    const title = (tc.title || '').toLowerCase()
    return name === 'ask_question' || title.includes('ask_question')
  })
  if (!hasAskTool) return null
  const text = (turn.response_text || '').trim()
  if (!text) return null

  const lines = text.split(/\r?\n/)
  const optionRe = /^\s*[-*]\s+\[(\d+)\]\s+(.+?)\s*$/
  let firstOptIdx = -1
  let lastOptIdx = -1
  const options: ParsedAskQuestionOption[] = []

  for (let i = 0; i < lines.length; i++) {
    const m = lines[i].match(optionRe)
    if (m) {
      if (firstOptIdx === -1) firstOptIdx = i
      lastOptIdx = i
      const rawLabel = m[2].trim()
      const recommended = /^\(recommended\)\s*/i.test(rawLabel)
      const label = rawLabel.replace(/^\(recommended\)\s*/i, '').trim() || rawLabel
      options.push({ index: m[1], label, rawLabel, recommended })
    } else if (firstOptIdx !== -1 && lines[i].trim() !== '') {
      break
    }
  }

  if (options.length < 2 || firstOptIdx <= 0) return null

  let qIdx = firstOptIdx - 1
  while (qIdx >= 0 && lines[qIdx].trim() === '') qIdx--
  if (qIdx < 0) return null

  const question = lines[qIdx].trim()
  const prefixMarkdown = lines.slice(0, qIdx).join('\n').trim()
  const suffixMarkdown = lines.slice(lastOptIdx + 1).join('\n').trim()
  return { prefixMarkdown, question, options, suffixMarkdown }
}

function canAnswerAskQuestion(turn: StoredTurn): boolean {
  const list = store.turnsForSession(turn.session_id)
  const isLatest = list.length > 0 && list[list.length - 1]?.id === turn.id
  if (!isLatest) return false
  const sess = store.sessions.find((s) => s.session_id === turn.session_id)
  return Boolean(sess && sess.run_state === 'idle' && !store.isServiceDraining)
}

async function answerAskQuestion(turn: StoredTurn, opt: ParsedAskQuestionOption) {
  if (!canAnswerAskQuestion(turn)) return
  await store.sendPrompt(turn.session_id, opt.label)
}

const expandedToolKeys = reactive<Record<string, boolean>>({})
const expandedSubagentKeys = reactive<Record<string, boolean>>({})

function toolCallKey(turn: StoredTurn, tc: ToolCallUpdate, idx: number): string {
  return `${turn.id}:${tc.toolCallId || tc.tool_call_id || idx}`
}

function toggleToolDetail(turn: StoredTurn, tc: ToolCallUpdate, idx: number) {
  if (!store.showToolDiffDetails) return
  const key = toolCallKey(turn, tc, idx)
  expandedToolKeys[key] = !expandedToolKeys[key]
}

function isToolDetailExpanded(turn: StoredTurn, tc: ToolCallUpdate, idx: number): boolean {
  if (!store.showToolDiffDetails) return false
  return Boolean(expandedToolKeys[toolCallKey(turn, tc, idx)])
}

function getToolRawOutput(tc: ToolCallUpdate): string {
  const raw = tc.rawOutput ?? tc.raw_output
  if (raw === undefined || raw === null) return ''
  if (typeof raw === 'string') return raw
  try {
    return JSON.stringify(raw, null, 2)
  } catch {
    return String(raw)
  }
}

interface ToolDiffPair {
  target: string
  replacement: string
}

function getToolDiffPairs(tc: ToolCallUpdate): ToolDiffPair[] {
  const args = tc.args
  if (!args || typeof args !== 'object') return []
  const pairs: ToolDiffPair[] = []
  if (Array.isArray(args.Edits)) {
    for (const item of args.Edits) {
      if (item && typeof item === 'object') {
        const rec = item as Record<string, unknown>
        if (typeof rec.Target === 'string' || typeof rec.Replacement === 'string') {
          pairs.push({
            target: typeof rec.Target === 'string' ? rec.Target : '',
            replacement: typeof rec.Replacement === 'string' ? rec.Replacement : '',
          })
        }
      }
    }
  } else if (typeof args.Target === 'string' || typeof args.Replacement === 'string') {
    pairs.push({
      target: typeof args.Target === 'string' ? args.Target : '',
      replacement: typeof args.Replacement === 'string' ? args.Replacement : '',
    })
  }
  return pairs
}

function formatToolArgs(tc: ToolCallUpdate): string {
  if (!tc.args || Object.keys(tc.args).length === 0) return ''
  try {
    return JSON.stringify(tc.args, null, 2)
  } catch {
    return String(tc.args)
  }
}

function getSubagentCalls(turn: StoredTurn): ToolCallUpdate[] {
  return (turn.tool_calls || []).filter((tc) => tc.name === 'invoke_subagent')
}

function subagentRole(tc: ToolCallUpdate): string {
  const role = tc.args?.Role ?? tc.args?.role
  const typeName = tc.args?.TypeName ?? tc.args?.type_name
  if (typeof role === 'string' && role.trim()) {
    return typeof typeName === 'string' && typeName.trim() ? `${role.trim()} (${typeName.trim()})` : role.trim()
  }
  return typeof typeName === 'string' && typeName.trim() ? typeName.trim() : '子代理任务'
}

function subagentPrompt(tc: ToolCallUpdate): string {
  const p = tc.args?.Prompt ?? tc.args?.prompt
  return typeof p === 'string' ? p.trim() : ''
}

function toggleSubagentCard(turn: StoredTurn, tc: ToolCallUpdate, idx: number) {
  const key = toolCallKey(turn, tc, idx)
  expandedSubagentKeys[key] = expandedSubagentKeys[key] === false
}

function isSubagentCardExpanded(turn: StoredTurn, tc: ToolCallUpdate, idx: number): boolean {
  return expandedSubagentKeys[toolCallKey(turn, tc, idx)] !== false
}

function formatCompactCount(n: number | undefined): string {
  if (typeof n !== 'number' || !Number.isFinite(n) || n <= 0) return ''
  if (n >= 1000) return `${(n / 1000).toFixed(1).replace(/\.0$/, '')}k`
  return String(n)
}

function getTurnDurationText(turn: StoredTurn): string {
  if (turn.status === 'running') return ''
  const start = Date.parse(turn.created_at)
  const end = Date.parse(turn.updated_at)
  if (!Number.isFinite(start) || !Number.isFinite(end) || end <= start) return ''
  const sec = (end - start) / 1000
  if (sec < 60) return `${sec.toFixed(1)}s`
  const min = Math.floor(sec / 60)
  const rem = Math.round(sec % 60)
  return `${min}m${rem}s`
}

function getTurnMetricTags(turn: StoredTurn): string[] {
  const tags: string[] = []
  const dur = getTurnDurationText(turn)
  if (dur) tags.push(`耗时 ${dur}`)
  const u = turn.usage
  if (u) {
    const inp = formatCompactCount(u.inputTokens)
    const out = formatCompactCount(u.outputTokens)
    const thought = formatCompactCount(u.thoughtTokens)
    const cached = formatCompactCount(u.cachedReadTokens)
    if (inp) tags.push(`输入 ${inp}`)
    if (out) tags.push(`输出 ${out}`)
    if (thought) tags.push(`思考 ${thought}`)
    if (cached) tags.push(`缓存 ${cached}`)
    const inputNum = typeof u.inputTokens === 'number' && u.inputTokens > 0 ? u.inputTokens : 0
    const cachedNum = typeof u.cachedReadTokens === 'number' && u.cachedReadTokens > 0 ? u.cachedReadTokens : 0
    if (cachedNum > 0 && inputNum + cachedNum > 0) {
      const hitPct = (cachedNum / (inputNum + cachedNum)) * 100
      tags.push(`命中 ${hitPct.toFixed(1)}%`)
    }
  }
  if (turn.stop_reason === 'max_tokens') {
    tags.push('已达最大输出截断')
  }
  return tags
}

async function loadEarlier() {
  const sid = effectiveSid.value
  const container = getScrollContainer()
  if (!container || !sid || !store.sessionHasMore[sid] || store.loadingMoreTurns) return
  markUserActivity()
  clearIdleScroll()
  const height = container.scrollHeight
  const top = container.scrollTop
  await store.loadOneMoreTurn(sid)
  await nextTick()
  if (effectiveSid.value === sid && container === getScrollContainer()) {
    container.scrollTop = top + container.scrollHeight - height
  }
}

function atTop() {
  return (getScrollContainer()?.scrollTop ?? Infinity) <= 16
}

function onWheel(event: WheelEvent) {
  if (event.deltaY < 0 && atTop()) void loadEarlier()
}

let lastTouchY = 0
let expandedDuringTouch = false
function onTouchStart(event: TouchEvent) {
  lastTouchY = event.touches[0]?.clientY ?? 0
  expandedDuringTouch = false
}

function onTouchMove(event: TouchEvent) {
  const y = event.touches[0]?.clientY
  if (y === undefined) return
  if (event.touches.length === 1 && y > lastTouchY && atTop() && !expandedDuringTouch) {
    expandedDuringTouch = true
    void loadEarlier()
  }
  lastTouchY = y
}

function updateBottomState() {
  const container = getScrollContainer()
  if (!container) return
  const dist = container.scrollHeight - container.scrollTop - container.clientHeight
  isAtBottom.value = dist <= 48
  if (isAtBottom.value) {
    hasUnseenNewMessage.value = false
  }
}

function jumpToLatest() {
  hasUnseenNewMessage.value = false
  isAtBottom.value = true
  void scrollToBottom('smooth', true)
}

function scheduleIdleScroll(action: () => void) {
  if (!store.settings.auto_jump_new_message) {
    clearIdleScroll()
    return
  }
  pendingAutoScroll = action
  window.clearTimeout(idleTimer)
  const elapsed = Date.now() - lastUserActivityAt
  const remaining = Math.max(0, IDLE_DELAY_MS - elapsed)
  if (remaining === 0) {
    pendingAutoScroll = null
    action()
    return
  }
  idleTimer = window.setTimeout(() => {
    const task = pendingAutoScroll
    pendingAutoScroll = null
    if (store.settings.auto_jump_new_message) {
      task?.()
    }
  }, remaining)
}

const activeSwarm = computed(() =>
  effectiveSid.value ? store.swarmStatuses[effectiveSid.value] ?? null : null,
)
const swarmExpanded = ref(false)
const swarmAnchorTurnId = computed<number | null>(() => {
  const swarm = activeSwarm.value
  const list = feedTurns.value
  if (!swarm || !list.length) return null
  const swarmTurns = list.filter(t => /^\/swarm(?:\s|$)/i.test((t.user_text || '').trim()))
  if (swarmTurns.length) return swarmTurns[swarmTurns.length - 1]!.id
  return list[list.length - 1]!.id
})
function swarmStateLabel(state: string): string {
  if (state === 'working') return '执行中'
  if (state === 'done') return '已完成'
  if (state === 'killed') return '已结束'
  return '待命中'
}

function handleContainerScroll() {
  updateBottomState()
  if (programmaticScrollTimer !== undefined) return
  markUserActivity()
}

let boundScrollContainer: HTMLElement | null = null

async function scrollToTurn(turnId: number, behavior: ScrollBehavior = 'smooth', force = false) {
  await nextTick()
  if (!force && !store.settings.auto_jump_new_message) return
  const container = getScrollContainer()
  const card = feed.value?.querySelector<HTMLElement>(`[data-turn-id="${turnId}"]`)
  if (!container || !card) return
  const containerRect = container.getBoundingClientRect()
  const elRect = card.getBoundingClientRect()
  const targetTop = container.scrollTop + (elRect.top - containerRect.top) - 16
  markProgrammaticScroll()
  container.scrollTo({ top: Math.max(0, targetTop), behavior })
}

function applyNavCursor(turnId: number) {
  navCursor.value = { turnId }
  void scrollToTurn(turnId, 'smooth', true)
}

function handleNavLineEvent(event: Event) {
  const detail = (event as CustomEvent<{ cid?: string | null; delta?: number }>).detail
  if (!detail || detail.cid !== effectiveSid.value) return
  const container = getScrollContainer()
  if (!container) return
  container.scrollBy({ top: (detail.delta ?? 1) * 80, behavior: 'smooth' })
}

function handleNavCardEvent(event: Event) {
  const detail = (event as CustomEvent<{ cid?: string | null; delta?: number }>).detail
  if (!detail || detail.cid !== effectiveSid.value) return
  const list = feedTurns.value
  if (!list.length) return
  const delta = detail.delta ?? 1
  const anchorId = navCursor.value?.turnId ?? null
  let idx = anchorId !== null ? list.findIndex(t => t.id === anchorId) : -1
  if (idx < 0) {
    idx = delta > 0 ? 0 : list.length - 1
  } else {
    idx = Math.max(0, Math.min(list.length - 1, idx + delta))
  }
  applyNavCursor(list[idx]!.id)
}

function handleNavEndEvent(event: Event) {
  const detail = (event as CustomEvent<{ cid?: string | null }>).detail
  if (!detail || detail.cid !== effectiveSid.value) return
  const list = feedTurns.value
  if (!list.length) return
  applyNavCursor(list[list.length - 1]!.id)
}

function handleNavSpaceEvent(event: Event) {
  const detail = (event as CustomEvent<{ cid?: string | null }>).detail
  if (!detail || detail.cid !== effectiveSid.value) return
  void store.togglePlayPause()
}

onMounted(() => {
  boundScrollContainer = getScrollContainer()
  for (const evt of activityEvents) {
    boundScrollContainer?.addEventListener(evt, markUserActivity, { passive: true })
  }
  boundScrollContainer?.addEventListener('wheel', onWheel, { passive: true })
  boundScrollContainer?.addEventListener('touchstart', onTouchStart, { passive: true })
  boundScrollContainer?.addEventListener('touchmove', onTouchMove, { passive: true })
  boundScrollContainer?.addEventListener('scroll', handleContainerScroll, { passive: true })
  boundScrollContainer?.addEventListener('scrollend', clearProgrammaticScroll)
  window.addEventListener('keydown', markUserActivity)
  window.addEventListener('agy:nav-line', handleNavLineEvent)
  window.addEventListener('agy:nav-card', handleNavCardEvent)
  window.addEventListener('agy:nav-end', handleNavEndEvent)
  window.addEventListener('agy:nav-space', handleNavSpaceEvent)
})

onBeforeUnmount(() => {
  clearIdleScroll()
  clearProgrammaticScroll()
  for (const evt of activityEvents) {
    boundScrollContainer?.removeEventListener(evt, markUserActivity)
  }
  boundScrollContainer?.removeEventListener('wheel', onWheel)
  boundScrollContainer?.removeEventListener('touchstart', onTouchStart)
  boundScrollContainer?.removeEventListener('touchmove', onTouchMove)
  boundScrollContainer?.removeEventListener('scroll', handleContainerScroll)
  boundScrollContainer?.removeEventListener('scrollend', clearProgrammaticScroll)
  window.removeEventListener('keydown', markUserActivity)
  window.removeEventListener('agy:nav-line', handleNavLineEvent)
  window.removeEventListener('agy:nav-card', handleNavCardEvent)
  window.removeEventListener('agy:nav-end', handleNavEndEvent)
  window.removeEventListener('agy:nav-space', handleNavSpaceEvent)
  boundScrollContainer = null
})

const localTime = new Intl.DateTimeFormat(undefined, { dateStyle: 'short', timeStyle: 'short' })

function isBtwInput(raw: string): boolean {
  return /^\/btw(?:\s|$)/i.test((raw || '').trim())
}

const UPLOAD_IMAGE_PATH_RE = /(?:~?\/(?:[^\s/"'<>]+\/)*)(?:agy-remote\/uploads|\.gemini\/antigravity(?:-cli)?\/brain)\/(?:[^\s/"'<>]+\/)*[^\s/"'<>]+?\.(?:png|jpe?g|gif|webp|avif|bmp)\b/gi

function extractUserImages(raw: string): { path: string; name: string }[] {
  if (!raw) return []
  const matches = raw.match(UPLOAD_IMAGE_PATH_RE) || []
  const seen = new Set<string>()
  const result: { path: string; name: string }[] = []
  for (const p of matches) {
    if (seen.has(p)) continue
    seen.add(p)
    const parts = p.split('/')
    result.push({ path: p, name: parts[parts.length - 1] || 'image' })
  }
  return result
}

function formatUserInput(raw: string): string {
  const withoutImages = raw
    .split(/\r?\n/)
    .reduce<string[]>((acc, line) => {
      const replaced = line
        .replace(UPLOAD_IMAGE_PATH_RE, '')
        .replace(/^\s*图片\d+\s*[:：]\s*$/, '')
      // 仅过滤掉原本包含上传图片路径且移除路径后变空的行，保留用户主动输入的空行
      if (replaced.trim().length > 0 || replaced === line) {
        acc.push(replaced)
      }
      return acc
    }, [])
    .join('\n')
    .trim()
  return isBtwInput(withoutImages) ? withoutImages.replace(/^\/btw\s*/i, '') || '/btw' : withoutImages
}

function openImageLightbox(path: string, name?: string) {
  const parts = path.split('/')
  const displayName = name || parts[parts.length - 1] || '图片预览'
  const url = api.imageUrl(path, effectiveSid.value)
  previewImage.value = {
    path,
    name: displayName,
    url,
    downloadUrl: url,
    error: false,
  }
}

function closeImageLightbox() {
  previewImage.value = null
}

function triggerImageDownload() {
  if (!previewImage.value) return
  const a = document.createElement('a')
  a.href = previewImage.value.downloadUrl
  a.download = previewImage.value.name
  a.rel = 'noopener'
  document.body.appendChild(a)
  a.click()
  a.remove()
}

function formatTime(value: string) {
  const date = new Date(value)
  return Number.isNaN(date.getTime()) ? value : localTime.format(date)
}

async function handleOpenArtifact(path: string) {
  loadingArtifactPath.value = path
  try {
    openArtifact.value = await api.readArtifact(path, effectiveSid.value)
  } catch (err) {
    store.reportError('artifacts.read', err instanceof Error ? err.message : '读取文档失败')
  } finally {
    loadingArtifactPath.value = ''
  }
}
void handleOpenArtifact

function restoreFeedPosition() {
  void scrollToBottom('auto')
}

// 页面首次加载完消息后，自动跳到末尾
watch(
  () => feedTurns.value.length,
  len => {
    if (hasInitialScrolled || len === 0) return
    hasInitialScrolled = true
    restoreFeedPosition()
  },
  { immediate: true },
)

// 切换会话后重置滚动状态
watch(
  () => effectiveSid.value,
  () => {
    clearIdleScroll()
    navCursor.value = null
    hasUnseenNewMessage.value = false
    isAtBottom.value = true
    hasInitialScrolled = feedTurns.value.length > 0
    restoreFeedPosition()
  },
)

watch(
  () => store.settings.auto_jump_new_message,
  enabled => {
    if (!enabled) clearIdleScroll()
  },
)

async function scrollToPlayingBlock(turnId: number, blockIndex: number, behavior: ScrollBehavior = 'smooth') {
  await nextTick()
  if (!store.settings.auto_jump_new_message) return
  const container = getScrollContainer()
  const el = feed.value?.querySelector<HTMLElement>(
    `[data-turn-id="${turnId}"] [data-block-index="${blockIndex}"]`,
  )
  if (!container || !el) return
  const containerRect = container.getBoundingClientRect()
  const elRect = el.getBoundingClientRect()
  // 有效可视高度：扣除底部悬浮输入框高度与安全间距，避免当前播放段被文本框遮挡
  const usableHeight = Math.max(160, container.clientHeight - props.bottomInset - 28)
  // 锚定在屏幕中央（50%）与可用底部（100%）的中间偏下区域（约 70%）
  const desiredBottomAnchor = usableHeight * 0.72
  let desiredOffsetTop = desiredBottomAnchor - elRect.height / 2
  // 若段落较高，优先保证不超出底部安全线且顶边不滚出视口上方
  if (desiredOffsetTop + elRect.height > usableHeight) {
    desiredOffsetTop = usableHeight - elRect.height
  }
  desiredOffsetTop = Math.max(24, desiredOffsetTop)
  const targetTop = container.scrollTop + (elRect.top - containerRect.top) - desiredOffsetTop
  markProgrammaticScroll()
  container.scrollTo({ top: Math.max(0, targetTop), behavior })
}

// 滚动跟随播放游标：游标指向内容靠近屏幕中央与底部的中间区域且不被文本框遮挡
watch(
  () => store.playCursor,
  cursor => {
    if (!cursor || cursor.sessionId !== effectiveSid.value) return
    if (!store.settings.auto_jump_new_message) return
    void scrollToPlayingBlock(cursor.turnId, cursor.blockIndex, 'smooth')
  },
)

// 贴底时收到新消息或流式增高：开关开启时保持实时贴底；未触底时不自动滚动，仅显示向下箭头提示
watch(
  () => store.latestArrivedTurn,
  (arrival, _, onCleanup) => {
    if (!arrival || arrival.sessionId !== effectiveSid.value || !isTurnVisible(arrival.turnId)) return
    let cancelled = false
    let timer: number | undefined
    onCleanup(() => {
      cancelled = true
      window.clearTimeout(timer)
      highlightedId.value = null
    })
    if (isAtBottom.value) {
      hasUnseenNewMessage.value = false
      if (!store.settings.auto_jump_new_message) return
      void nextTick().then(() => {
        if (cancelled || !isAtBottom.value) return
        highlightedId.value = arrival.turnId
        const container = getScrollContainer()
        if (container) {
          markProgrammaticScroll()
          container.scrollTo({ top: container.scrollHeight, behavior: 'smooth' })
        }
        timer = window.setTimeout(() => {
          highlightedId.value = null
        }, 1600)
      })
    } else {
      hasUnseenNewMessage.value = true
    }
  },
)
</script>

<template>
  <section
    ref="feed"
    aria-label="对话流"
    class="w-full space-y-2.5"
    :style="{ paddingBottom: `${Math.max(28, props.bottomInset + 28)}px` }"
  >
    <button
      v-if="effectiveSid && store.sessionHasMore[effectiveSid]"
      type="button" :disabled="store.loadingMoreTurns"
      data-testid="load-more-turn-btn"
      class="mx-auto block rounded-full bg-white px-3 py-1 text-xs text-slate-600 shadow-xs hover:text-indigo-700"
      @click="loadEarlier"
    >{{ store.loadingMoreTurns ? '加载中…' : '加载更早 1 条' }}</button>
    <p
      v-if="!feedTurns.length && !feedShellCards.length"
      class="border-y border-slate-200 bg-white p-6 text-center text-sm text-slate-500"
    >
      暂无消息，开始对话后会在这里实时显示。
    </p>

    <template v-for="turn in feedTurns" :key="turn.id">
    <article
      :data-turn-id="turn.id"
      data-turn-kind="chat"
      class="space-y-1.5 border-y px-1.5 py-2 shadow-xs transition"
      :class="[
        turn.status === 'error'
          ? 'border-red-300 bg-white'
          : 'border-slate-200/90 bg-white',
        turn.status === 'running' ? 'ring-2 ring-inset ring-emerald-400' : '',
        navCursor?.turnId === turn.id ? 'ring-2 ring-inset ring-emerald-400/70' : '',
      ]"
    >
      <!-- 卡片头：项目名-会话名、时间、运行态 -->
      <header class="flex items-center gap-1.5 border-b border-slate-100 pb-1.5">
        <div class="flex min-w-0 flex-1 flex-wrap items-center gap-1.5 p-0.5 text-left">
          <span class="min-w-0 break-words rounded-md bg-indigo-50 px-2 py-0.5 text-xs font-semibold text-indigo-700">
            {{ sessionDisplayLabel }}
          </span>
          <button
            v-if="isQaTurn(turn)"
            type="button"
            data-testid="turn-qa-badge"
            title="点击拉取最新数据并打开本会话 QA 面板"
            class="inline-flex min-w-12 items-center justify-center rounded-full bg-indigo-600 px-3.5 py-0.5 text-[11px] font-bold text-white shadow-xs transition hover:bg-indigo-700"
            @click.stop="openTurnQaPanel(turn.session_id)"
          >
            QA
          </button>
          <time :datetime="turn.created_at" class="text-xs text-slate-400">{{ formatTime(turn.created_at) }}</time>
          <span
            v-if="turn.status === 'running'"
            class="inline-flex items-center gap-1 rounded-full bg-indigo-50 px-2 py-0.5 text-[11px] font-medium text-indigo-600"
          >
            <span class="size-1.5 rounded-full bg-emerald-400 motion-safe:animate-pulse" />{{ getRunningBadgeText(turn) }}
          </span>
          <span
            v-else-if="turn.status === 'cancelled'"
            class="inline-flex items-center gap-1 rounded-full bg-slate-100 px-2 py-0.5 text-[11px] font-medium text-slate-600"
          >
            已停止
          </span>
          <span
            v-else-if="turn.status === 'error'"
            class="inline-flex items-center gap-1 rounded-full bg-red-50 px-2 py-0.5 text-[11px] font-medium text-red-600"
          >
            <AlertTriangle :size="11" />异常中止
          </span>
        </div>
      </header>

      <!-- 用户提问块 -->
      <div
        v-if="turn.user_text"
        class="flex items-start gap-2 rounded-xl px-2.5 py-2 shadow-2xs"
        :class="
          isBtwInput(turn.user_text)
            ? 'border border-violet-300/90 border-l-4 border-l-violet-600 bg-violet-50/90 text-violet-950'
            : 'user-prompt-box'
        "
      >
        <span
          class="mt-0.5 inline-flex shrink-0 items-center gap-1 rounded-md px-1.5 py-0.5 text-[10px] font-semibold tracking-wide"
          :class="isBtwInput(turn.user_text) ? 'bg-violet-600 text-white' : 'user-prompt-badge'"
        >
          <User :size="11" aria-hidden="true" />
          {{ isBtwInput(turn.user_text) ? 'BTW' : '我' }}
        </span>
        <div class="min-w-0 flex-1 space-y-1.5">
          <div
            v-if="extractUserImages(turn.user_text).length"
            class="flex flex-wrap items-center gap-1.5"
          >
            <button
              v-for="(img, imgIdx) in extractUserImages(turn.user_text)"
              :key="img.path"
              type="button"
              :title="`预览图片：${img.name}`"
              class="inline-flex max-w-[160px] items-center gap-1 rounded-lg border border-slate-300/70 bg-black/10 px-2 py-0.5 text-xs hover:bg-black/20"
              @click="openImageLightbox(img.path, img.name)"
            >
              <ImageIcon :size="12" class="shrink-0 opacity-80" aria-hidden="true" />
              <span class="truncate">图片 {{ imgIdx + 1 }}</span>
            </button>
          </div>
          <div
            v-if="formatUserInput(turn.user_text)"
            class="md-body min-w-0"
            v-html="renderMarkdown(formatUserInput(turn.user_text))"
          />
        </div>
      </div>

      <!-- Plan 步骤进度清单 -->
      <div
        v-if="turn.plan_steps && turn.plan_steps.length"
        class="rounded-lg border border-slate-200/80 bg-slate-50/60 px-1.5 py-1 text-xs"
      >
        <div class="mb-1 flex items-center justify-between text-slate-500">
          <span class="font-semibold text-slate-700">执行计划进度</span>
          <span class="tabular-nums">
            {{ turn.plan_steps.filter(s => s.status === 'completed' || s.status === 'done').length }}/{{ turn.plan_steps.length }} 步骤
          </span>
        </div>
        <ul class="space-y-0.5 border-l border-slate-300 pl-2">
          <li v-for="(step, sIdx) in turn.plan_steps" :key="sIdx" class="flex items-center gap-2">
            <Check v-if="step.status === 'completed' || step.status === 'done'" :size="13" class="shrink-0 text-emerald-600" />
            <CircleDot
              v-else-if="step.status === 'in_progress'"
              :size="13"
              class="shrink-0 text-amber-500 motion-safe:animate-pulse"
            />
            <AlertTriangle v-else-if="step.status === 'failed'" :size="13" class="shrink-0 text-red-500" />
            <Circle v-else :size="12" class="shrink-0 text-slate-400" />
            <span
              :class="
                step.status === 'completed' || step.status === 'done'
                  ? 'text-slate-400 line-through'
                  : step.status === 'in_progress'
                    ? 'font-medium text-amber-700'
                    : step.status === 'failed'
                      ? 'font-medium text-red-600'
                      : 'text-slate-600'
              "
            >
              {{ step.title }}
            </span>
          </li>
        </ul>
      </div>

      <!-- 工具执行状态行（开启本端 showToolDiffDetails 开关后支持点击展开参数、输出与红绿 Diff） -->
      <div v-if="turn.tool_calls && turn.tool_calls.length" class="space-y-1.5 text-[11px]">
        <div class="flex flex-wrap gap-1.5">
          <button
            v-for="(tc, tcIdx) in turn.tool_calls"
            :key="tc.toolCallId || tc.tool_call_id || tcIdx"
            type="button"
            class="inline-flex max-w-full items-center gap-1 rounded-md px-2 py-0.5 text-left transition"
            :class="[
              tc.status === 'failed' ? 'bg-red-50 text-red-700 ring-1 ring-red-200' : 'bg-slate-100 text-slate-600',
              store.showToolDiffDetails ? 'cursor-pointer hover:ring-1 hover:ring-indigo-300' : 'cursor-default',
            ]"
            :title="tc.title || tc.name"
            @click="toggleToolDetail(turn, tc, tcIdx)"
          >
            <Terminal :size="11" class="shrink-0" />
            <span class="min-w-0 break-all">{{ tc.title || tc.name }}</span>
            <ChevronUp v-if="store.showToolDiffDetails && isToolDetailExpanded(turn, tc, tcIdx)" :size="11" class="shrink-0 opacity-70" />
            <ChevronDown v-else-if="store.showToolDiffDetails" :size="11" class="shrink-0 opacity-70" />
          </button>
        </div>
        <template v-if="store.showToolDiffDetails">
          <div
            v-for="(tc, tcIdx) in turn.tool_calls"
            :key="`detail-${tc.toolCallId || tc.tool_call_id || tcIdx}`"
          >
            <div
              v-if="isToolDetailExpanded(turn, tc, tcIdx)"
              class="space-y-2 rounded-lg border border-slate-200 bg-slate-50/90 p-2 text-[11px]"
            >
              <div class="flex items-center justify-between gap-2 font-medium text-slate-700">
                <span class="truncate">{{ tc.title || tc.name }}</span>
                <span class="shrink-0 text-[10px] opacity-70">{{ tc.status }}</span>
              </div>
              <div v-if="getToolDiffPairs(tc).length" class="space-y-1.5">
                <div
                  v-for="(pair, pIdx) in getToolDiffPairs(tc)"
                  :key="pIdx"
                  class="overflow-x-auto rounded border border-slate-200 font-mono text-[10px] leading-relaxed"
                >
                  <pre v-if="pair.target" class="m-0 whitespace-pre-wrap break-all bg-red-50 px-2 py-1 text-red-800">- {{ pair.target }}</pre>
                  <pre v-if="pair.replacement" class="m-0 whitespace-pre-wrap break-all bg-emerald-50 px-2 py-1 text-emerald-800">+ {{ pair.replacement }}</pre>
                </div>
              </div>
              <pre
                v-else-if="formatToolArgs(tc)"
                class="m-0 max-h-48 overflow-auto whitespace-pre-wrap break-all rounded bg-white/80 p-1.5 font-mono text-[10px] text-slate-700"
              >{{ formatToolArgs(tc) }}</pre>
              <pre
                v-if="getToolRawOutput(tc)"
                class="m-0 max-h-48 overflow-auto whitespace-pre-wrap break-all rounded border-t border-slate-200/80 bg-white/80 p-1.5 font-mono text-[10px] text-slate-600"
              >{{ getToolRawOutput(tc) }}</pre>
            </div>
          </div>
        </template>
      </div>

      <!-- 普通子代理（invoke_subagent）默认折叠摘要卡片 -->
      <div v-if="getSubagentCalls(turn).length" class="space-y-1.5 text-xs">
        <div
          v-for="(sub, sIdx) in getSubagentCalls(turn)"
          :key="`sub-${sub.toolCallId || sub.tool_call_id || sIdx}`"
          class="rounded-lg border border-slate-200/90 bg-slate-50/70 px-2.5 py-1.5"
        >
          <button
            type="button"
            class="flex w-full items-center justify-between gap-2 text-left text-[11px] font-medium text-slate-700"
            @click="toggleSubagentCard(turn, sub, sIdx)"
          >
            <span class="flex min-w-0 items-center gap-1.5">
              <ChevronUp v-if="isSubagentCardExpanded(turn, sub, sIdx)" :size="12" class="shrink-0" />
              <ChevronDown v-else :size="12" class="shrink-0" />
              <span class="rounded bg-indigo-100 px-1.5 py-0.5 text-[10px] font-semibold text-indigo-700">子代理</span>
              <span class="truncate">{{ subagentRole(sub) }}</span>
            </span>
            <span class="shrink-0 text-[10px] text-slate-500">{{ sub.status }}</span>
          </button>
          <div v-if="isSubagentCardExpanded(turn, sub, sIdx)" class="mt-2 space-y-1.5 border-t border-slate-200/70 pt-1.5 text-[11px]">
            <div v-if="subagentPrompt(sub)">
              <p class="mb-0.5 text-[10px] font-semibold text-slate-500">任务目标</p>
              <p class="whitespace-pre-wrap break-words text-slate-700">{{ subagentPrompt(sub) }}</p>
            </div>
            <div v-if="getToolRawOutput(sub)">
              <p class="mb-0.5 text-[10px] font-semibold text-slate-500">返回结果</p>
              <pre class="m-0 max-h-48 overflow-auto whitespace-pre-wrap break-all rounded bg-white/80 p-1.5 font-mono text-[10px] text-slate-600">{{ getToolRawOutput(sub) }}</pre>
            </div>
          </div>
        </div>
      </div>

      <!-- 思考摘要折叠块（逐段渲染，支持鼠标悬停高亮与双击从本段起播） -->
      <div
        v-if="store.settings.include_thinking && turn.thinking_text"
        class="thinking-block rounded-lg px-2 py-1 text-xs"
      >
        <div class="mb-0.5 flex flex-wrap items-center gap-1.5">
          <button
            type="button"
            class="inline-flex items-center gap-1 text-[10px] font-medium"
            @click="toggleThinking(turn.id)"
          >
            <ChevronUp v-if="isThinkingExpanded(turn.id)" :size="12" />
            <ChevronDown v-else :size="12" />
            <span class="thinking-tag rounded px-1.5 py-0.5">思考摘要</span>
          </button>
          <span v-if="store.translatingTurnIds.has(turn.id)" class="text-[10px] text-slate-400" role="status">翻译中…</span>
          <button
            v-if="store.settings.translate_non_zh_summary && store.thinkingTranslations[turn.id]"
            type="button"
            class="text-[10px] text-indigo-600 hover:underline"
            @click="thinkingOriginal[turn.id] = !thinkingOriginal[turn.id]"
          >{{ thinkingOriginal[turn.id] ? '查看译文' : '查看原文' }}</button>
        </div>
        <div v-if="isThinkingExpanded(turn.id)" class="space-y-1">
          <div
            v-for="block in getThinkingBlocks(turn)"
            :key="`think-${block.index}`"
            :data-block-index="block.index"
            data-block-section="thinking"
            class="rounded-md border px-1.5 py-1 transition touch-manipulation select-text"
            :title="store.ttsEnabled && block.playable ? '双击从本段开始朗读' : undefined"
            :class="
              isBlockActive(turn, block)
                ? 'border-amber-300 border-l-4 border-l-amber-500 bg-amber-100/80 text-slate-900 shadow-2xs'
                : 'border-transparent hover:border-indigo-200/80 hover:bg-slate-50/80'
            "
            @dblclick="handleBlockDoubleClick($event, turn, block)"
            @touchstart.passive="handleBlockTouchStart($event)"
            @touchend="handleBlockTouchEnd($event, turn, block)"
          >
            <div v-if="isBlockActive(turn, block)" class="mb-0.5 flex items-center gap-1 text-[10px] font-medium">
              <span class="inline-flex items-center gap-1 rounded bg-amber-200/80 px-1.5 py-0.5 text-amber-900">
                <Volume2 :size="11" />{{ store.isPlaying ? '正在朗读' : '已暂停' }}
              </span>
            </div>
            <div class="md-body" v-html="renderMarkdown(block.markdown)" />
          </div>
        </div>
      </div>

      <!-- ask_question 卡片内提问卡片（识别失败时自动退化为下方普通正文渲染） -->
      <template v-if="parseAskQuestionTurn(turn)">
        <div
          v-if="parseAskQuestionTurn(turn)!.prefixMarkdown"
          class="md-body px-1.5 py-1"
          v-html="renderMarkdown(parseAskQuestionTurn(turn)!.prefixMarkdown)"
        />
        <div
          data-testid="ask-question-card"
          class="ask-question-card rounded-xl border p-3 shadow-2xs"
        >
          <div class="mb-2 flex items-center gap-1.5">
            <span class="rounded bg-indigo-100 px-1.5 py-0.5 text-[10px] font-semibold text-indigo-700">
              交互提问
            </span>
            <span class="text-xs font-semibold text-slate-800">
              {{ parseAskQuestionTurn(turn)!.question }}
            </span>
          </div>
          <div class="flex flex-col gap-1.5">
            <button
              v-for="opt in parseAskQuestionTurn(turn)!.options"
              :key="opt.index"
              type="button"
              :disabled="!canAnswerAskQuestion(turn)"
              class="ask-question-option flex w-full items-center justify-between gap-2 rounded-lg border px-3 py-2 text-left text-xs text-slate-800 transition disabled:cursor-default disabled:opacity-75"
              @click="answerAskQuestion(turn, opt)"
            >
              <span class="flex min-w-0 items-center gap-2">
                <span class="grid size-5 shrink-0 place-items-center rounded-md bg-indigo-100 text-[11px] font-semibold text-indigo-700 tabular-nums">
                  {{ opt.index }}
                </span>
                <span class="min-w-0 break-words font-medium">{{ opt.label }}</span>
              </span>
              <span
                v-if="opt.recommended"
                class="shrink-0 rounded bg-emerald-100 px-1.5 py-0.5 text-[10px] font-medium text-emerald-700"
              >
                推荐
              </span>
            </button>
          </div>
        </div>
        <div
          v-if="parseAskQuestionTurn(turn)!.suffixMarkdown"
          class="md-body px-1.5 py-1"
          v-html="renderMarkdown(parseAskQuestionTurn(turn)!.suffixMarkdown)"
        />
      </template>

      <!-- 正文分段渲染：保留原版段落概念、鼠标悬停高亮效果与双击起播 -->
      <div v-else-if="getContentBlocks(turn).length" class="space-y-1">
        <div
          v-for="block in getContentBlocks(turn)"
          :key="`content-${block.index}`"
          :data-block-index="block.index"
          data-block-section="content"
          class="rounded-lg transition touch-manipulation select-text"
          :title="store.ttsEnabled && block.playable ? '双击从本段开始朗读' : undefined"
          :class="
            block.kind === 'code'
              ? isBlockActive(turn, block)
                ? 'border border-amber-300 border-l-4 border-l-amber-500 bg-amber-100/80 p-1'
                : ''
              : 'border px-1.5 py-1 ' +
                (isBlockActive(turn, block)
                  ? 'border-amber-300 border-l-4 border-l-amber-500 bg-amber-100/85 text-slate-900 shadow-2xs'
                  : 'border-transparent hover:border-indigo-200/80 hover:bg-slate-50/80')
          "
          @dblclick="handleBlockDoubleClick($event, turn, block)"
          @touchstart.passive="handleBlockTouchStart($event)"
          @touchend="handleBlockTouchEnd($event, turn, block)"
        >
          <div v-if="isBlockActive(turn, block)" class="mb-0.5 flex items-center gap-1 text-[10px] font-medium">
            <span class="inline-flex items-center gap-1 rounded bg-amber-200/80 px-1.5 py-0.5 text-amber-900">
              <Volume2 :size="11" />{{ store.isPlaying ? '正在朗读' : '已暂停' }}
            </span>
          </div>
          <div class="md-body" v-html="renderMarkdown(block.markdown)" />
        </div>
      </div>

      <!-- 思考中 / 生成中动态等待提示条 -->
      <div
        v-if="turn.status === 'running'"
        role="status"
        class="status-generating-bar flex items-center gap-2 rounded-lg border px-2.5 py-1.5 text-xs"
      >
        <Loader2 :size="14" class="shrink-0 text-emerald-400 motion-safe:animate-spin" aria-hidden="true" />
        <span class="font-medium">{{ getRunningHintText(turn) }}</span>
      </div>

      <!-- 卡片底部小字体标签：单轮耗时与 Token 细项 -->
      <div
        v-if="getTurnMetricTags(turn).length"
        class="flex flex-wrap items-center gap-1 pt-0.5 text-[10px] text-slate-400 tabular-nums"
      >
        <span
          v-for="tag in getTurnMetricTags(turn)"
          :key="tag"
          class="rounded bg-slate-100/80 px-1.5 py-0.5 leading-none"
          :class="tag.includes('截断') ? 'bg-amber-100 text-amber-700' : ''"
        >
          {{ tag }}
        </span>
      </div>
    </article>

    <!-- 实时 Swarm Worker 与讨论板卡片（默认折叠，点击展开查看全部成员与讨论板帖子） -->
    <section
      v-if="activeSwarm && swarmAnchorTurnId === turn.id"
      aria-label="Swarm 实时状态"
      data-testid="swarm-status-card"
      class="mx-1.5 space-y-2 rounded-xl border border-indigo-200/90 bg-indigo-50/40 px-3 py-2 text-xs shadow-2xs"
    >
      <button
        type="button"
        class="flex w-full items-center justify-between gap-2 text-left"
        :aria-expanded="swarmExpanded"
        @click="swarmExpanded = !swarmExpanded"
      >
        <span class="flex min-w-0 items-center gap-1.5 font-semibold text-indigo-700">
          <ChevronUp v-if="swarmExpanded" :size="13" class="shrink-0" />
          <ChevronDown v-else :size="13" class="shrink-0" />
          <span
            class="size-2 shrink-0 rounded-full"
            :class="activeSwarm.active ? 'bg-indigo-500 motion-safe:animate-pulse' : activeSwarm.completed ? 'bg-emerald-500' : 'bg-slate-400'"
          />
          <span class="truncate">Swarm · {{ activeSwarm.title }}</span>
        </span>
        <span class="flex shrink-0 items-center gap-1.5 text-[11px] text-slate-500 tabular-nums">
          <span v-if="(activeSwarm.summary?.working ?? 0) > 0" class="rounded bg-indigo-100 px-1.5 py-0.5 font-medium text-indigo-700">
            {{ activeSwarm.summary?.working }} 工作中
          </span>
          <span v-if="(activeSwarm.summary?.total ?? 0) > 0" class="rounded bg-emerald-50 px-1.5 py-0.5 font-medium text-emerald-700">
            {{ activeSwarm.summary?.done }}/{{ activeSwarm.summary?.total }} 完成
          </span>
          <span>{{ activeSwarm.posts_count ?? 0 }} 帖</span>
        </span>
      </button>

      <div v-if="swarmExpanded" class="space-y-2 border-t border-indigo-200/60 pt-2">
        <div v-if="activeSwarm.threads?.length" class="flex flex-wrap gap-1.5">
          <span
            v-for="th in activeSwarm.threads"
            :key="th.id || th.title"
            class="inline-flex items-center gap-1 rounded-md border border-slate-200/80 bg-white/80 px-2 py-0.5 text-[11px]"
          >
            <span class="font-medium text-slate-700">{{ th.title }}</span>
            <span class="tabular-nums text-slate-500">{{ th.done_count }}/{{ th.total_count }}</span>
          </span>
        </div>

        <div class="space-y-1">
          <div class="text-[10px] font-semibold text-slate-500">成员列表（{{ activeSwarm.members.length }}）</div>
          <div
            v-for="m in activeSwarm.members"
            :key="m.name"
            class="flex items-start gap-2 rounded-lg border border-slate-200/70 bg-white/80 px-2 py-1 text-[11px]"
          >
            <span
              class="mt-1 size-2 shrink-0 rounded-full"
              :class="
                m.state === 'working'
                  ? 'bg-indigo-500 motion-safe:animate-pulse'
                  : m.state === 'done'
                    ? 'bg-emerald-500'
                    : m.state === 'killed'
                      ? 'bg-red-500'
                      : 'bg-slate-400'
              "
            />
            <div class="min-w-0 flex-1">
              <div class="flex flex-wrap items-center gap-1.5">
                <span class="font-mono font-semibold text-slate-800">{{ m.name }}</span>
                <span v-if="m.role" class="rounded bg-slate-100 px-1 py-0.2 text-[10px] text-slate-500">{{ m.role }}</span>
                <span
                  class="rounded px-1 py-0.2 text-[10px]"
                  :class="
                    m.state === 'working'
                      ? 'bg-indigo-100 text-indigo-700'
                      : m.state === 'done'
                        ? 'bg-emerald-50 text-emerald-700'
                        : m.state === 'killed'
                          ? 'bg-red-50 text-red-600'
                          : 'bg-slate-100 text-slate-500'
                  "
                >{{ swarmStateLabel(m.state) }}</span>
                <span v-if="m.model" class="font-mono text-[10px] text-slate-500">{{ m.model }}</span>
                <span v-if="m.workspace_mode && m.workspace_mode !== 'inherit'" class="rounded bg-amber-50 px-1 text-[10px] text-amber-700">
                  {{ m.workspace_mode }}
                </span>
              </div>
              <p v-if="m.task" class="mt-0.5 text-[11px] text-slate-600">{{ m.task }}</p>
            </div>
          </div>
        </div>

        <div v-if="activeSwarm.posts?.length" class="space-y-1">
          <div class="text-[10px] font-semibold text-slate-500">讨论板记录（{{ activeSwarm.posts.length }} / {{ activeSwarm.posts_count }}）</div>
          <div class="max-h-72 space-y-1.5 overflow-y-auto pr-0.5">
            <div
              v-for="post in activeSwarm.posts"
              :key="post.seq"
              class="rounded-lg border border-slate-200/70 bg-white/80 px-2.5 py-1.5 text-[11px]"
            >
              <div class="mb-0.5 flex flex-wrap items-center gap-1.5 text-[10px] text-slate-500">
                <span class="font-mono font-semibold text-indigo-700">#{{ post.seq }} {{ post.agent }}</span>
                <span v-if="post.kind === 'brief'" class="rounded bg-indigo-50 px-1 text-indigo-600">派发</span>
                <span v-if="post.time" class="ml-auto tabular-nums">{{ post.time }}</span>
              </div>
              <div class="whitespace-pre-wrap break-words text-slate-700 select-text">{{ post.text }}</div>
            </div>
          </div>
        </div>
      </div>
    </section>
    </template>

    <!-- 只读 !Shell 命令执行结果卡片列表（支持非 0 退出码同时展示 stdout / stderr） -->
    <article
      v-for="card in feedShellCards"
      :key="card.id"
      data-testid="shell-result-card"
      class="space-y-1.5 border-y px-1.5 py-2 shadow-xs"
      :class="card.exit_code !== 0 ? 'border-red-300 bg-red-50/35' : 'border-cyan-200/90 bg-slate-50/90'"
    >
      <header class="flex flex-wrap items-center gap-1.5 border-b border-slate-100 pb-1.5 text-xs">
        <Terminal :size="14" class="shrink-0 text-cyan-700" />
        <span class="rounded bg-cyan-700 px-1.5 py-0.5 font-mono text-[10px] font-semibold text-white">!Shell</span>
        <code class="min-w-0 flex-1 truncate font-mono text-slate-800">{{ card.command }}</code>
        <span
          data-testid="shell-exit-code"
          class="rounded px-1.5 py-0.5 font-mono text-[11px] font-semibold tabular-nums"
          :class="card.exit_code === 0 ? 'bg-emerald-50 text-emerald-700' : 'bg-red-100 text-red-700'"
        >
          exit {{ card.exit_code }}
        </span>
        <span class="text-[11px] text-slate-400 tabular-nums">{{ card.duration_ms }} ms</span>
      </header>
      <div v-if="card.stdout" class="space-y-0.5">
        <div class="text-[10px] font-semibold uppercase tracking-wide text-slate-400">stdout</div>
        <pre
          data-testid="shell-stdout"
          class="max-h-80 overflow-auto whitespace-pre-wrap break-words rounded-lg border border-slate-200 bg-white px-2.5 py-2 font-mono text-xs leading-relaxed text-slate-800 select-text"
        >{{ card.stdout }}</pre>
      </div>
      <div v-if="card.stderr" class="space-y-0.5">
        <div class="text-[10px] font-semibold uppercase tracking-wide text-red-500">stderr</div>
        <pre
          data-testid="shell-stderr"
          class="max-h-80 overflow-auto whitespace-pre-wrap break-words rounded-lg border border-red-200 bg-red-50/70 px-2.5 py-2 font-mono text-xs leading-relaxed text-red-900 select-text"
        >{{ card.stderr }}</pre>
      </div>
    </article>

    <!-- 发送消息后的等待间隙「思考中」兜底提示条 -->
    <div
      v-if="showEmptyWindowThinking"
      role="status"
      class="status-generating-bar mx-1.5 flex items-center gap-2 rounded-xl border px-3 py-2 text-xs shadow-2xs"
    >
      <span class="inline-flex items-center gap-1" aria-hidden="true">
        <span class="status-generating-dot size-1.5 rounded-full motion-safe:animate-bounce [animation-delay:-0.25s]" />
        <span class="status-generating-dot size-1.5 rounded-full motion-safe:animate-bounce [animation-delay:-0.12s]" />
        <span class="status-generating-dot size-1.5 rounded-full motion-safe:animate-bounce" />
      </span>
      <span class="font-medium">思考中，等待模型响应…</span>
    </div>

    <!-- 脱离底部且有新消息时：吸附在当前分屏底部正中央，与各自分屏会话独立绑定 -->
    <div
      v-if="hasUnseenNewMessage && !isAtBottom"
      class="pointer-events-none sticky z-30 flex justify-center"
      :style="{ bottom: `${Math.max(96, props.bottomInset + 14)}px` }"
    >
      <button
        type="button"
        aria-label="跳转到最新消息"
        class="pointer-events-auto inline-flex items-center gap-1.5 rounded-full bg-indigo-600 px-3.5 py-1.5 text-xs font-medium text-white shadow-lg ring-2 ring-indigo-300 transition hover:bg-indigo-700 motion-safe:animate-bounce"
        @click="jumpToLatest"
      >
        <ArrowDown :size="14" class="motion-safe:animate-pulse" />
        <span>有新消息</span>
      </button>
    </div>

    <!-- 图片全屏预览与可控下载灯箱 -->
    <div
      v-if="previewImage"
      class="fixed inset-0 z-50 flex flex-col bg-slate-950/88 p-3 backdrop-blur-xs"
      @click.self="closeImageLightbox"
    >
      <header class="flex shrink-0 items-center justify-between gap-2 pb-2 text-slate-100">
        <span class="min-w-0 flex-1 truncate text-xs font-medium opacity-90">{{ previewImage.name }}</span>
        <div class="flex shrink-0 items-center gap-2">
          <button
            type="button"
            class="inline-flex items-center gap-1.5 rounded-lg bg-indigo-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-indigo-700"
            @click="triggerImageDownload"
          >
            <Download :size="14" aria-hidden="true" />下载原图
          </button>
          <button
            type="button"
            aria-label="关闭图片预览"
            class="grid size-8 place-items-center rounded-lg bg-white/10 text-white hover:bg-white/20"
            @click="closeImageLightbox"
          >
            <X :size="16" aria-hidden="true" />
          </button>
        </div>
      </header>
      <div class="flex min-h-0 flex-1 items-center justify-center overflow-auto" @click.self="closeImageLightbox">
        <p v-if="previewImage.error" class="rounded-lg bg-white/10 px-4 py-2 text-xs text-slate-200">
          图片加载失败（文件可能已被清理或无访问权限）
        </p>
        <img
          v-else
          :src="previewImage.url"
          :alt="previewImage.name"
          class="max-h-full max-w-full rounded-lg object-contain shadow-2xl"
          @error="previewImage.error = true"
        />
      </div>
    </div>

    <!-- Artifact / Plan 文档阅读与朗读弹窗 -->
    <div
      v-if="openArtifact"
      class="fixed inset-0 z-50 grid place-items-center bg-slate-900/45 p-4"
      @click.self="openArtifact = null"
    >
      <div class="flex max-h-[85vh] w-full max-w-3xl flex-col overflow-hidden rounded-2xl bg-white shadow-2xl">
        <header class="flex items-center justify-between gap-3 border-b border-slate-200 px-5 py-3">
          <div class="flex items-center gap-2 font-semibold text-slate-900">
            <FileText :size="17" class="text-indigo-600" />
            <span>{{ openArtifact.name }}</span>
          </div>
          <div class="flex items-center gap-2">
            <button
              type="button"
              aria-label="关闭文档"
              class="grid size-8 place-items-center rounded-lg text-slate-500 hover:bg-slate-100"
              @click="openArtifact = null"
            >
              <X :size="17" />
            </button>
          </div>
        </header>
        <div class="md-body overflow-y-auto px-6 py-4 text-slate-800" v-html="renderMarkdown(openArtifact.markdown)" />
      </div>
    </div>
  </section>
</template>

<style>
@keyframes arrival {
  50% {
    --tw-ring-color: var(--color-indigo-200);
  }
}
</style>
