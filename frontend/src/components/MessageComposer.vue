<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, reactive, ref, watch, watchEffect } from 'vue'
import { AlertCircle, ArrowUp, Check, ChevronDown, CornerRightDown, ListTodo, Plus, RefreshCw, RotateCw, Square, Terminal, X } from 'lucide-vue-next'
import { useRemoteStore } from '../stores/remoteStore'
import { isMobileDevice } from '../utils/audioPlayer'
import { deleteDraftImages, loadDraftImages, saveDraftImages } from '../utils/draftImageStore'
import { emacsKeybindingsEnabled, handleEmacsTextareaKeydown } from '../utils/emacsKeymap'

const props = withDefaults(defineProps<{ conversationId?: string | null; compact?: boolean }>(), {
  conversationId: undefined,
  compact: false,
})
const emit = defineEmits<{ 'height-change': [height: number] }>()
const store = useRemoteStore()
const wrapper = ref<HTMLElement | null>(null)
const textarea = ref<HTMLTextAreaElement | null>(null)
const effectiveSid = computed(() =>
  props.conversationId !== undefined ? props.conversationId : store.selectedSessionId,
)
function openQaPanel() {
  if (!effectiveSid.value) return
  window.dispatchEvent(new CustomEvent('agy:open-qa', { detail: { sessionId: effectiveSid.value } }))
}
const session = computed(() =>
  effectiveSid.value ? store.sessions.find(s => s.session_id === effectiveSid.value) ?? null : null,
)
const starting = computed(() => session.value?.run_state === 'initializing')
const waitingApproval = computed(() => session.value?.run_state === 'waiting_approval')
const running = computed(() => session.value?.run_state === 'running' || waitingApproval.value)
const faulted = computed(() => session.value?.run_state === 'faulted')
const closing = computed(() => session.value?.run_state === 'closing')
const restarting = computed(() => Boolean(effectiveSid.value && store.isSessionRestarting(effectiveSid.value)))
const controlsDisabled = computed(() => !session.value || starting.value || faulted.value || closing.value || restarting.value || busy.value || store.isSessionUndoing(effectiveSid.value))
const modeOption = computed(() => session.value?.config_options?.find(o => o.id === 'mode') ?? null)
const modelOption = computed(() => session.value?.config_options?.find(o => o.id === 'model') ?? null)
const thoughtOption = computed(() => session.value?.config_options?.find(o => o.id === 'thought_level') ?? null)
const currentModel = computed(() => modelOption.value?.currentValue || modelOption.value?.current_value || session.value?.model_id || '')
const currentMode = computed(() => modeOption.value?.currentValue || modeOption.value?.current_value || session.value?.mode_id || '')
const currentThought = computed(() => thoughtOption.value?.currentValue || thoughtOption.value?.current_value || '')
const feedbackPanel = ref<HTMLElement | null>(null)
const restartMenuOpen = ref(false)
const restartSandbox = ref(false)
const restartSkipPerms = ref(false)
const reconnecting = ref(false)
const DRAFT_STORAGE_KEY = 'agy-remote:composer-drafts:v1'
function loadStoredDrafts(): Record<string, string> {
  try {
    const raw = window.localStorage.getItem(DRAFT_STORAGE_KEY)
    if (!raw) return {}
    const parsed = JSON.parse(raw)
    return parsed && typeof parsed === 'object' ? parsed : {}
  } catch {
    return {}
  }
}
const storedDrafts = loadStoredDrafts()
function persistDraftText(cid: string, text: string) {
  if (!cid) return
  try {
    const latest = loadStoredDrafts()
    if (text) {
      latest[cid] = text
      storedDrafts[cid] = text
    } else {
      delete latest[cid]
      delete storedDrafts[cid]
    }
    if (Object.keys(latest).length > 0) {
      window.localStorage.setItem(DRAFT_STORAGE_KEY, JSON.stringify(latest))
    } else {
      window.localStorage.removeItem(DRAFT_STORAGE_KEY)
    }
  } catch {
    // 忽略存储空间或隐私模式异常
  }
}
function newDraft(initialText = '') {
  return reactive({
    text: initialText, files: [] as File[], error: '', notice: '',
  })
}
const drafts = new Map<string, ReturnType<typeof newDraft>>()
const loadedImageDraftSids = new Set<string>()
watch(
  () => store.sessions.map(s => s.session_id),
  ids => {
    // 服务重启/断线期间冻结草稿，避免误删 localStorage 与 IndexedDB 中的未发送内容
    if (!ids.length || store.isServiceDraining || !store.wsConnected) return
    const active = new Set(ids)
    let changed = false
    for (const key of drafts.keys()) {
      if (key && !active.has(key)) {
        drafts.delete(key)
        loadedImageDraftSids.delete(key)
        void deleteDraftImages(key)
      }
    }
    for (const key of Object.keys(storedDrafts)) {
      if (key && !active.has(key)) {
        delete storedDrafts[key]
        changed = true
      }
    }
    if (changed) {
      try {
        if (Object.keys(storedDrafts).length > 0) {
          window.localStorage.setItem(DRAFT_STORAGE_KEY, JSON.stringify(storedDrafts))
        } else {
          window.localStorage.removeItem(DRAFT_STORAGE_KEY)
        }
      } catch {
        // ignore
      }
    }
  },
)
const composer = computed(() => {
  const sid = session.value?.session_id ?? ''
  let state = drafts.get(sid)
  if (!state) {
    state = newDraft(sid ? (storedDrafts[sid] ?? '') : '')
    drafts.set(sid, state)
  }
  if (sid && !loadedImageDraftSids.has(sid)) {
    loadedImageDraftSids.add(sid)
    void loadDraftImages(sid).then(files => {
      if (files.length && state && state.files.length === 0) {
        state.files = files
      }
    })
  }
  return state
})
watch(
  () => [session.value?.session_id ?? '', composer.value.text] as const,
  ([sid, text]) => {
    if (sid) persistDraftText(sid, text)
  },
)
watch(
  () => [session.value?.session_id ?? '', composer.value.files.length] as const,
  ([sid]) => {
    if (sid && loadedImageDraftSids.has(sid)) {
      void saveDraftImages(sid, [...composer.value.files])
    }
  },
)
// --- 备份文本框状态与持久化（按 session_id 隔离，文本存 localStorage，图片存 IndexedDB） ---
const BACKUP_DRAFT_STORAGE_KEY = 'agy-remote.backupDrafts.v1'
function loadStoredBackupDrafts(): Record<string, string> {
  try {
    const raw = localStorage.getItem(BACKUP_DRAFT_STORAGE_KEY)
    const parsed = raw ? JSON.parse(raw) : {}
    return parsed && typeof parsed === 'object' ? (parsed as Record<string, string>) : {}
  } catch {
    return {}
  }
}
const storedBackupDrafts: Record<string, string> = loadStoredBackupDrafts()
function persistBackupDraftText(sid: string, text: string) {
  if (!sid) return
  try {
    const latest = loadStoredBackupDrafts()
    if (text) {
      latest[sid] = text
      storedBackupDrafts[sid] = text
    } else {
      delete latest[sid]
      delete storedBackupDrafts[sid]
    }
    localStorage.setItem(BACKUP_DRAFT_STORAGE_KEY, JSON.stringify(latest))
  } catch {
    // ignore
  }
}
const backupOpen = ref(false)
const backupTextarea = ref<HTMLTextAreaElement | null>(null)
const backupFileInput = ref<HTMLInputElement | null>(null)
function resizeBackupTextarea() {
  const el = backupTextarea.value
  if (!el) return
  el.style.height = 'auto'
  el.style.height = `${Math.min(el.scrollHeight, 160)}px`
}
function onBackupKeydown(event: KeyboardEvent) {
  if (
    emacsKeybindingsEnabled.value &&
    backupTextarea.value &&
    handleEmacsTextareaKeydown(event, backupTextarea.value)
  ) {
    return
  }
}
const backupDrafts = reactive(new Map<string, ReturnType<typeof newDraft>>())
const loadedBackupImageSids = new Set<string>()
const backupComposer = computed(() => {
  const sid = session.value?.session_id ?? ''
  let state = backupDrafts.get(sid)
  if (!state) {
    state = newDraft(sid ? (storedBackupDrafts[sid] ?? '') : '')
    backupDrafts.set(sid, state)
  }
  if (sid && !loadedBackupImageSids.has(sid)) {
    loadedBackupImageSids.add(sid)
    void loadDraftImages(`backup:${sid}`).then(files => {
      if (files.length && state && state.files.length === 0) {
        state.files = files
      }
    })
  }
  return state
})
const hasBackupContent = computed(() =>
  Boolean(backupComposer.value.text.trim() || backupComposer.value.files.length),
)
watch(
  () => [session.value?.session_id ?? '', backupComposer.value.text] as const,
  ([sid, text]) => {
    if (sid) persistBackupDraftText(sid, text)
  },
)
watch(
  () => [session.value?.session_id ?? '', backupComposer.value.files.length] as const,
  ([sid]) => {
    if (sid && loadedBackupImageSids.has(sid)) {
      void saveDraftImages(`backup:${sid}`, [...backupComposer.value.files])
    }
  },
)
function addBackupFiles(list: FileList | File[]) {
  const incoming = Array.from(list).filter(f => f.type.startsWith('image/'))
  if (!incoming.length) return
  backupComposer.value.files = [...backupComposer.value.files, ...incoming]
}
function onBackupPaste(event: ClipboardEvent) {
  const items = event.clipboardData?.items
  if (!items) return
  const images: File[] = []
  for (const item of Array.from(items)) {
    if (item.kind === 'file' && item.type.startsWith('image/')) {
      const f = item.getAsFile()
      if (f) images.push(f)
    }
  }
  if (images.length) {
    addBackupFiles(images)
    event.preventDefault()
  }
}
function promoteBackupToMain() {
  if (hasContent.value) return
  const sid = session.value?.session_id ?? ''
  const bText = backupComposer.value.text
  const bFiles = [...backupComposer.value.files]
  if (!bText.trim() && !bFiles.length) return
  if (bText.trim()) {
    composer.value.text = bText
  }
  if (bFiles.length) {
    composer.value.files = [...bFiles]
    if (sid) {
      loadedImageDraftSids.add(sid)
      void saveDraftImages(sid, [...composer.value.files])
    }
  }
  backupComposer.value.text = ''
  backupComposer.value.files = []
  if (sid) {
    persistBackupDraftText(sid, '')
    void deleteDraftImages(`backup:${sid}`)
  }
  if (backupTextarea.value) backupTextarea.value.style.height = 'auto'
  textarea.value?.focus()
}

const pending = ref(false)
const busy = computed(
  () =>
    pending.value ||
    Boolean(effectiveSid.value && store.isSessionSending(effectiveSid.value)) ||
    Boolean(effectiveSid.value && store.isSessionStopping(effectiveSid.value)) ||
    restarting.value,
)
const hasContent = computed(() => Boolean(composer.value.text.trim() || composer.value.files.length))
const isStopAction = computed(() => running.value && !hasContent.value)
const disabled = computed(
  () =>
    !session.value ||
    busy.value ||
    starting.value ||
    faulted.value ||
    closing.value ||
    (store.isServiceDraining && !isStopAction.value) ||
    (!running.value && !hasContent.value),
)
const actionTitle = computed(() => {
  if (store.isServiceDraining && !isStopAction.value) return '服务正在优雅退出，暂不可发起新任务'
  if (restarting.value) return '会话正在平滑重启…'
  if (faulted.value) return '会话连接已断开，请先重新连接'
  if (starting.value) return '会话启动加载中'
  if (!running.value) return '发送消息'
  return hasContent.value ? '发送消息' : '停止执行'
})

const fileInput = ref<HTMLInputElement | null>(null)
const menuOpen = ref(false)
const quotaOpen = ref(false)
const modelMenuOpen = ref(false)
const modeMenuOpen = ref(false)
const thoughtMenuOpen = ref(false)
const quotaBoxRef = ref<HTMLElement | null>(null)
const modelBoxRef = ref<HTMLElement | null>(null)
const modeBoxRef = ref<HTMLElement | null>(null)
const thoughtBoxRef = ref<HTMLElement | null>(null)
const restartBoxRef = ref<HTMLElement | null>(null)
const nowSec = ref(Math.floor(Date.now() / 1000))
const previewImage = ref<{ name: string; url: string } | null>(null)
const focused = ref(false)
const completionIndex = ref(0)
const isDesktop = !isMobileDevice()
const dragOffsetX = ref(0)
const maxHorizontalOffset = ref(0)
const isDraggingComposer = ref(false)
const canDragHorizontally = computed(() => isDesktop && !props.compact && maxHorizontalOffset.value > 8)
let dragStartClientX = 0
let dragStartOffsetX = 0
let lastWindowWidth = typeof window !== 'undefined' ? window.innerWidth : 0
let lastWindowHeight = typeof window !== 'undefined' ? window.innerHeight : 0

function updateHorizontalDragBounds() {
  const el = wrapper.value
  const parent = el?.parentElement
  if (!isDesktop || !el || !parent) {
    maxHorizontalOffset.value = 0
    dragOffsetX.value = 0
    return
  }
  const style = window.getComputedStyle(parent)
  const padX = (parseFloat(style.paddingLeft) || 0) + (parseFloat(style.paddingRight) || 0)
  const available = Math.max(0, parent.clientWidth - padX)
  const halfSlack = Math.max(0, Math.floor((available - el.offsetWidth) / 2))
  maxHorizontalOffset.value = halfSlack
  if (halfSlack <= 8) {
    dragOffsetX.value = 0
  } else if (Math.abs(dragOffsetX.value) > halfSlack) {
    dragOffsetX.value = Math.max(-halfSlack, Math.min(halfSlack, dragOffsetX.value))
  }
}

function handleWindowResize() {
  const w = window.innerWidth
  const h = window.innerHeight
  if (w !== lastWindowWidth || h !== lastWindowHeight) {
    lastWindowWidth = w
    lastWindowHeight = h
    dragOffsetX.value = 0
  }
  updateHorizontalDragBounds()
}

function onDragHandlePointerDown(event: PointerEvent) {
  if (!canDragHorizontally.value || event.button !== 0) return
  event.preventDefault()
  isDraggingComposer.value = true
  dragStartClientX = event.clientX
  dragStartOffsetX = dragOffsetX.value
  ;(event.currentTarget as HTMLElement | null)?.setPointerCapture?.(event.pointerId)
}

function onDragHandlePointerMove(event: PointerEvent) {
  if (!isDraggingComposer.value) return
  const limit = maxHorizontalOffset.value
  const next = dragStartOffsetX + (event.clientX - dragStartClientX)
  dragOffsetX.value = Math.max(-limit, Math.min(limit, Math.round(next)))
}

function onDragHandlePointerEnd(event: PointerEvent) {
  if (!isDraggingComposer.value) return
  isDraggingComposer.value = false
  ;(event.currentTarget as HTMLElement | null)?.releasePointerCapture?.(event.pointerId)
}

function resetComposerPosition() {
  dragOffsetX.value = 0
}

function quotaColor(pct: number | null | undefined): string {
  if (pct == null) return '#cbd5e1'
  if (pct >= 50) return '#10b981'
  if (pct >= 20) return '#f59e0b'
  return '#ef4444'
}

function ringDashOffset(pct: number | null | undefined, radius: number): number {
  const c = 2 * Math.PI * radius
  const v = pct == null ? 0 : Math.max(0, Math.min(100, pct))
  return c * (1 - v / 100)
}

function formatResetRemaining(resetAt?: number | null, fallback?: string): string {
  if (typeof resetAt === 'number' && Number.isFinite(resetAt)) {
    const secs = Math.max(0, resetAt - nowSec.value)
    if (secs < 60) return '<1m'
    const mins = Math.floor(secs / 60)
    const hours = Math.floor(mins / 60)
    const remMins = mins % 60
    const days = Math.floor(hours / 24)
    const remHours = hours % 24
    if (days > 0) return `${days}d${remHours}h`
    if (hours > 0) return `${hours}h${remMins}m`
    return `${remMins}m`
  }
  return fallback || '—'
}

const hasQuota = computed(() =>
  store.quota.five_hour_pct != null || store.quota.weekly_pct != null,
)
const outerRadius = 10.5
const innerRadius = 6.5
const outerCircumference = 2 * Math.PI * outerRadius
const innerCircumference = 2 * Math.PI * innerRadius

let restoreComposerFocusAfterPreview = false

function refocusComposerIfNeeded() {
  window.setTimeout(() => {
    textarea.value?.focus()
  }, 0)
}

function openImagePreview(file: File) {
  restoreComposerFocusAfterPreview = focused.value || document.activeElement === textarea.value
  if (previewImage.value?.url) {
    URL.revokeObjectURL(previewImage.value.url)
  }
  previewImage.value = { name: file.name, url: URL.createObjectURL(file) }
}

function closeImagePreview() {
  if (previewImage.value?.url) {
    URL.revokeObjectURL(previewImage.value.url)
  }
  previewImage.value = null
  if (restoreComposerFocusAfterPreview) {
    restoreComposerFocusAfterPreview = false
    refocusComposerIfNeeded()
  }
}

function removeFile(index: number) {
  const wasFocused = focused.value || document.activeElement === textarea.value
  const target = composer.value.files[index]
  if (target && previewImage.value?.name === target.name) {
    closeImagePreview()
  }
  composer.value.files.splice(index, 1)
  if (wasFocused) refocusComposerIfNeeded()
}
const availableCommands = computed(() => session.value?.available_commands ?? [])

function formatModelLabel(raw: string): string {
  const trimmed = raw.trim()
  if (!trimmed) return '模型'
  return trimmed.replace(/\s*\(([^)]+)\)\s*$/, ' · $1')
}
const completions = computed(() => {
  const text = composer.value.text
  if (!focused.value || busy.value || !session.value || !/^\/\S*$/.test(text)) return []
  const query = text.slice(1).toLowerCase()
  return availableCommands.value
    .filter(cmd => cmd.name.toLowerCase().startsWith(query))
    .map(cmd => `/${cmd.name}`)
})

const contextUsageLabel = computed(() => {
  const s = session.value
  if (!s || !s.usage_size) return ''
  const pct = Math.min(100, Math.round((s.usage_used / s.usage_size) * 100))
  return `${pct}% (${Math.round(s.usage_used / 1000)}k/${Math.round(s.usage_size / 1000)}k)`
})

const modeBadge = computed(() => {
  const trimmed = composer.value.text.trimStart()
  if (trimmed.startsWith('!')) return { label: 'Shell !', cls: 'bg-amber-50 text-amber-700 ring-amber-200/80' }
  if (trimmed.startsWith('/')) return { label: '命令 /', cls: 'bg-indigo-50 text-indigo-700 ring-indigo-200/80' }
  return null
})

function resizeTextarea() {
  const el = textarea.value
  if (!el) return
  el.style.height = 'auto'
  el.style.height = `${el.scrollHeight}px`
}

watch(() => composer.value.text, () => {
  completionIndex.value = 0
  resizeTextarea()
}, { flush: 'post' })
const currentModelDisplay = computed(() => {
  const matched = modelOption.value?.options.find(m => m.value === currentModel.value)
  return formatModelLabel(matched?.name || currentModel.value)
})
const currentModeDisplay = computed(() => {
  const matched = modeOption.value?.options.find(m => m.value === currentMode.value)
  return matched?.name || currentMode.value || '模式'
})
const currentThoughtDisplay = computed(() => {
  const matched = thoughtOption.value?.options.find(m => m.value === currentThought.value)
  return matched?.name || currentThought.value || '思考深度'
})

function closeAllPopovers(except?: 'quota' | 'menu' | 'model' | 'mode' | 'thought' | 'restart') {
  if (except !== 'quota') quotaOpen.value = false
  if (except !== 'menu') menuOpen.value = false
  if (except !== 'model') modelMenuOpen.value = false
  if (except !== 'mode') modeMenuOpen.value = false
  if (except !== 'thought') thoughtMenuOpen.value = false
  if (except !== 'restart') restartMenuOpen.value = false
}

watch(
  () => effectiveSid.value,
  () => {
    closeAllPopovers()
  },
)

function handleFocusComposerEvent(event: Event) {
  const detail = (event as CustomEvent<{ cid?: string | null }>).detail
  if (!detail?.cid || detail.cid === effectiveSid.value) {
    textarea.value?.focus()
  }
}

function handleRestoreDraftEvent(event: Event) {
  const detail = (event as CustomEvent<{ cid?: string; text?: string }>).detail
  if (!detail?.cid || !detail.text) return
  if (detail.cid !== effectiveSid.value) return
  composer.value.text = detail.text
  textarea.value?.focus()
}

const menuPopupRef = ref<HTMLElement | null>(null)
const menuSelectedIndex = ref(0)

function getMenuButtons(): HTMLButtonElement[] {
  if (!menuPopupRef.value) return []
  return Array.from(menuPopupRef.value.querySelectorAll<HTMLButtonElement>('button:not(:disabled)'))
}

function applyMenuHighlight(nextIndex: number) {
  const buttons = getMenuButtons()
  if (!buttons.length) return
  const clamped = Math.max(0, Math.min(buttons.length - 1, nextIndex))
  menuSelectedIndex.value = clamped
  buttons.forEach((btn, idx) => {
    if (idx === clamped) {
      btn.classList.add('bg-indigo-50', 'text-indigo-700', 'ring-1', 'ring-indigo-300')
      btn.scrollIntoView({ block: 'nearest' })
    } else {
      btn.classList.remove('bg-indigo-50', 'text-indigo-700', 'ring-1', 'ring-indigo-300')
    }
  })
}

watch(menuOpen, open => {
  if (open) {
    menuSelectedIndex.value = 0
    window.setTimeout(() => applyMenuHighlight(0), 0)
  }
})

function handleMenuKeydownCapture(event: KeyboardEvent) {
  if (event.key === 'Escape') {
    const hasOpenPanel = Boolean(
      previewImage.value ||
      quotaOpen.value ||
      menuOpen.value ||
      modelMenuOpen.value ||
      modeMenuOpen.value ||
      thoughtMenuOpen.value ||
      restartMenuOpen.value ||
      backupOpen.value,
    )
    if (hasOpenPanel) {
      event.preventDefault()
      event.stopPropagation()
      if (previewImage.value) {
        closeImagePreview()
      } else {
        closeAllPopovers()
        backupOpen.value = false
      }
      return
    }
  }
  if (!menuOpen.value) return
  const key = event.key.toLowerCase()
  const ctrlOnly = event.ctrlKey && !event.altKey && !event.metaKey && !event.shiftKey
  const noMod = !event.ctrlKey && !event.altKey && !event.metaKey && !event.shiftKey

  if ((ctrlOnly && key === 'n') || (noMod && key === 'j') || event.key === 'ArrowDown') {
    event.preventDefault()
    event.stopPropagation()
    const total = getMenuButtons().length
    if (total > 0) applyMenuHighlight((menuSelectedIndex.value + 1) % total)
    return
  }
  if ((ctrlOnly && key === 'p') || (noMod && key === 'k') || event.key === 'ArrowUp') {
    event.preventDefault()
    event.stopPropagation()
    const total = getMenuButtons().length
    if (total > 0) applyMenuHighlight((menuSelectedIndex.value - 1 + total) % total)
    return
  }
  if (ctrlOnly && key === 'd') {
    event.preventDefault()
    event.stopPropagation()
    applyMenuHighlight(menuSelectedIndex.value + 5)
    return
  }
  if (ctrlOnly && key === 'u') {
    event.preventDefault()
    event.stopPropagation()
    applyMenuHighlight(menuSelectedIndex.value - 5)
    return
  }
  if (event.key === 'Enter') {
    event.preventDefault()
    event.stopPropagation()
    const buttons = getMenuButtons()
    buttons[menuSelectedIndex.value]?.click()
    return
  }
  if (event.key === 'Escape') {
    event.preventDefault()
    event.stopPropagation()
    menuOpen.value = false
  }
}

function handleComposerToggleEvent(event: Event) {
  const detail = (event as CustomEvent<{ cid?: string | null; target?: 'quota' | 'menu' | 'backup' }>).detail
  if (!detail || detail.cid !== effectiveSid.value) return
  if (detail.target === 'quota') {
    closeAllPopovers('quota')
    quotaOpen.value = !quotaOpen.value
  } else if (detail.target === 'menu') {
    if (!controlsDisabled.value) {
      closeAllPopovers('menu')
      menuOpen.value = !menuOpen.value
    }
  } else if (detail.target === 'backup') {
    if (session.value) {
      backupOpen.value = !backupOpen.value
    }
  }
}

function flushAllComposerDrafts() {
  for (const [cid, d] of drafts.entries()) {
    if (cid) persistDraftText(cid, d.text)
  }
  for (const [cid, d] of backupDrafts.entries()) {
    if (cid) persistBackupDraftText(cid, d.text)
  }
}

onMounted(() => {
  window.addEventListener('agy:focus-composer', handleFocusComposerEvent)
  window.addEventListener('agy:restore-composer-draft', handleRestoreDraftEvent)
  window.addEventListener('agy:flush-drafts', flushAllComposerDrafts)
  window.addEventListener('agy:composer-toggle', handleComposerToggleEvent)
  window.addEventListener('keydown', handleMenuKeydownCapture, true)
})
onBeforeUnmount(() => {
  window.removeEventListener('agy:focus-composer', handleFocusComposerEvent)
  window.removeEventListener('agy:restore-composer-draft', handleRestoreDraftEvent)
  window.removeEventListener('agy:flush-drafts', flushAllComposerDrafts)
  window.removeEventListener('agy:composer-toggle', handleComposerToggleEvent)
  window.removeEventListener('keydown', handleMenuKeydownCapture, true)
})

watchEffect(() => {
  store.setComposerFocused(focused.value)
  const interacting =
    focused.value ||
    Boolean(composer.value.text.trim()) ||
    composer.value.files.length > 0 ||
    menuOpen.value ||
    modelMenuOpen.value ||
    modeMenuOpen.value ||
    thoughtMenuOpen.value ||
    restartMenuOpen.value ||
    completions.value.length > 0 ||
    Boolean(composer.value.error)
  store.setComposerInteracting(interacting)
})

function dismissBanner() {
  composer.value.error = ''
  composer.value.notice = ''
}

function handleOutsidePointerDown(event: PointerEvent) {
  const target = event.target as Node | null
  if (quotaOpen.value && target && !quotaBoxRef.value?.contains(target)) {
    quotaOpen.value = false
  }
  if (modelMenuOpen.value && target && !modelBoxRef.value?.contains(target)) {
    modelMenuOpen.value = false
  }
  if (modeMenuOpen.value && target && !modeBoxRef.value?.contains(target)) {
    modeMenuOpen.value = false
  }
  if (thoughtMenuOpen.value && target && !thoughtBoxRef.value?.contains(target)) {
    thoughtMenuOpen.value = false
  }
  if (restartMenuOpen.value && target && !restartBoxRef.value?.contains(target)) {
    restartMenuOpen.value = false
  }
  if (!composer.value.error && !composer.value.notice) return
  if (!target) return
  if (feedbackPanel.value?.contains(target)) return
  if (wrapper.value?.contains(target)) return
  dismissBanner()
}

let observer: ResizeObserver | undefined
let quotaTick: number | undefined
onMounted(() => {
  window.addEventListener('pointerdown', handleOutsidePointerDown)
  window.addEventListener('resize', handleWindowResize)
  quotaTick = window.setInterval(() => {
    nowSec.value = Math.floor(Date.now() / 1000)
  }, 30000)
  const el = wrapper.value
  if (!el) return
  resizeTextarea()
  updateHorizontalDragBounds()
  let width = el.clientWidth
  observer = new ResizeObserver(() => {
    if (width !== el.clientWidth) {
      width = el.clientWidth
      resizeTextarea()
    }
    updateHorizontalDragBounds()
    emit('height-change', el.getBoundingClientRect().height)
  })
  observer.observe(el, { box: 'border-box' })
  if (el.parentElement) observer.observe(el.parentElement, { box: 'border-box' })
})
onBeforeUnmount(() => {
  window.removeEventListener('pointerdown', handleOutsidePointerDown)
  window.removeEventListener('resize', handleWindowResize)
  window.clearInterval(quotaTick)
  closeImagePreview()
  observer?.disconnect()
})

const pendingShellConfirm = ref(false)

const inputPrefixInfo = computed(() => {
  const raw = composer.value.text
  if (raw.startsWith('/')) {
    const cmd = raw.split(/\s+/)[0] || '/'
    return { kind: 'command' as const, token: cmd, hint: `斜杠命令模式：${cmd}` }
  }
  if (raw.startsWith('!')) {
    return { kind: 'shell' as const, token: '!', hint: '只读终端命令模式（需二次确认执行）' }
  }
  return null
})

watch(
  () => [composer.value.text, session.value?.session_id],
  () => {
    pendingShellConfirm.value = false
  },
)

function complete(command: string) {
  composer.value.text = command + ' '
  menuOpen.value = false
  textarea.value?.focus()
}

function onMenuFocusOut(event: FocusEvent) {
  if (!(event.currentTarget as HTMLElement).contains(event.relatedTarget as Node | null)) menuOpen.value = false
}

function selectFiles(event: Event) {
  const input = event.target as HTMLInputElement
  composer.value.files.push(...Array.from(input.files ?? []))
  input.value = ''
}

function onPaste(event: ClipboardEvent) {
  if (controlsDisabled.value) return
  const items = event.clipboardData?.items
  if (!items) return
  const pastedImages: File[] = []
  for (const item of Array.from(items)) {
    if (!item.type.startsWith('image/')) continue
    const rawFile = item.getAsFile()
    if (!rawFile) continue
    if (rawFile.name) {
      pastedImages.push(rawFile)
    } else {
      const ext = item.type.split('/')[1]?.replace(/[^a-z0-9]/gi, '') || 'png'
      pastedImages.push(new File([rawFile], `paste-${Date.now()}.${ext}`, { type: item.type }))
    }
  }
  if (pastedImages.length > 0) {
    event.preventDefault()
    composer.value.files.push(...pastedImages)
  }
}

const canUndoLastTurn = computed(() => {
  const sid = session.value?.session_id
  if (!sid || busy.value || running.value || faulted.value || starting.value || closing.value) return false
  return store.turnsForSession(sid).length > 1
})

async function handleUndo() {
  const sid = session.value?.session_id
  if (!sid) return false
  const state = composer.value
  menuOpen.value = false
  if (store.turnsForSession(sid).length <= 1) {
    state.error = '会话仅剩 1 个轮次，禁止执行回滚（/undo）'
    return false
  }
  if (!canUndoLastTurn.value) return false
  state.error = ''
  state.notice = '正在执行 TUI 回滚（/undo）并重建会话…'
  pending.value = true
  try {
    const restored = await store.undoLastTurn(sid)
    if (restored === null) {
      state.notice = ''
      state.error = store.errorMessage || '回滚失败'
      return false
    }
    state.notice = '已回滚上一轮对话'
    if (restored) {
      state.text = restored
      textarea.value?.focus()
    }
    return true
  } finally {
    pending.value = false
  }
}

async function send(command?: string) {
  const sid = session.value?.session_id
  if (!sid || busy.value || faulted.value || starting.value || closing.value) return false
  const state = composer.value
  const prevDraft = state.text
  const prevFiles = [...state.files]
  const rawText = command ?? prevDraft
  const effectiveText = rawText.trim()
  if (!prevFiles.length && rawText.startsWith('/') && (effectiveText === '/undo' || effectiveText === '/rewind')) {
    return await handleUndo()
  }
  if (!prevFiles.length && rawText.startsWith('/') && (effectiveText === '/test' || effectiveText.startsWith('/test '))) {
    const parts = effectiveText.split(/\s+/).filter(Boolean)
    const kind = parts[1]?.toLowerCase()
    const targetSid = parts[2] || sid
    if (kind !== 'error' && kind !== 'notification' && kind !== 'permission') {
      state.error = '用法：/test <error|notification|permission> [session_id]'
      return false
    }
    store.triggerLocalTest(kind, targetSid)
    state.text = ''
    persistDraftText(sid, '')
    state.error = ''
    state.notice = ''
    menuOpen.value = false
    return true
  }
  if (!prevFiles.length && rawText.startsWith('/') && (effectiveText === '/rename' || effectiveText.startsWith('/rename '))) {
    const nextTitle = effectiveText.slice('/rename'.length).trim()
    if (!nextTitle) {
      state.error = '用法：/rename <新标题>'
      return false
    }
    state.error = ''
    state.notice = '正在重命名会话…'
    menuOpen.value = false
    pending.value = true
    try {
      await store.renameSession(sid, nextTitle)
      state.text = ''
      persistDraftText(sid, '')
      state.notice = `已重命名为：${nextTitle}`
      return true
    } catch (err) {
      state.error = err instanceof Error ? err.message : (store.errorMessage || '重命名失败')
      state.notice = ''
      return false
    } finally {
      pending.value = false
    }
  }
  state.error = ''
  state.notice = ''
  menuOpen.value = false
  pending.value = true
  try {
    if (!command && !prevFiles.length && rawText.startsWith('!')) {
      const shellCmd = effectiveText.slice(1).trim()
      if (!shellCmd) {
        state.error = '请输入要执行的只读 Shell 命令'
        return false
      }
      if (!pendingShellConfirm.value) {
        pendingShellConfirm.value = true
        return false
      }
      pendingShellConfirm.value = false
      const res = await store.executeReadonlyShell(sid, shellCmd)
      if (!res) {
        state.text = prevDraft
        resizeTextarea()
        state.error = store.errorMessage || '只读 Shell 命令执行被拒绝或失败'
        return false
      }
      state.text = ''
      return true
    }

    const inputKind = effectiveText.startsWith('/')
      ? 'command'
      : effectiveText.startsWith('!')
        ? 'shell'
        : 'text'
    const ok = !command && prevFiles.length
      ? await store.uploadAndSendImages(sid, prevFiles, prevDraft)
      : await store.sendPrompt(sid, command ?? prevDraft, [], inputKind)

    if (!ok) {
      if (!command) {
        state.text = prevDraft
        state.files = prevFiles
        resizeTextarea()
      }
      state.error = store.errorMessage || '发送失败'
    } else if (!command) {
      state.text = ''
      state.files = []
      closeImagePreview()
    }
    return ok
  } catch (err) {
    if (!command) {
      state.text = prevDraft
      state.files = prevFiles
      resizeTextarea()
    }
    state.error = err instanceof Error ? err.message : '发送失败，内容已保留在文本框'
    return false
  } finally {
    pending.value = false
  }
}

async function selectConfig(configId: string | undefined, value: string) {
  closeAllPopovers()
  const current = session.value
  if (!current || !configId || !value) return
  const state = composer.value
  state.error = ''
  state.notice = ''
  const ok = await store.setSessionConfig(current.session_id, configId, value)
  if (!ok && store.errorMessage) {
    state.error = store.errorMessage
  }
}

function openRestartMenu() {
  if (!session.value || session.value.run_state !== 'idle' || restarting.value) return
  closeAllPopovers('restart')
  restartSandbox.value = Boolean(session.value.sandbox)
  restartSkipPerms.value = Boolean(session.value.skip_permissions)
  restartMenuOpen.value = !restartMenuOpen.value
}

async function confirmRestart() {
  const current = session.value
  if (!current || current.run_state !== 'idle' || restarting.value) return
  restartMenuOpen.value = false
  const state = composer.value
  state.error = ''
  state.notice = ''
  const ok = await store.restartSession(current.session_id, {
    sandbox: restartSandbox.value,
    dangerously_skip_permissions: restartSkipPerms.value,
  })
  if (ok) {
    state.notice = '会话已平滑重启并恢复上下文'
  } else {
    state.error = store.errorMessage || '平滑重启失败'
  }
}

async function handleReconnect() {
  const current = session.value
  if (!current || reconnecting.value) return
  reconnecting.value = true
  composer.value.error = ''
  try {
    const ok = await store.reconnectSession(current.session_id)
    if (!ok) {
      composer.value.error = store.errorMessage || '重新连接会话失败'
    }
  } finally {
    reconnecting.value = false
  }
}

async function submit() {
  const current = session.value
  if (!current || disabled.value) return
  if (store.isServiceDraining && !isStopAction.value) return
  const state = composer.value
  state.error = ''
  state.notice = ''
  if (hasContent.value) {
    await send()
    return
  }
  pending.value = true
  try {
    if (!await store.cancelSession(current.session_id)) {
      state.error = store.errorMessage || '停止失败'
    }
  } catch (error) {
    state.error = error instanceof Error ? error.message : String(error)
  } finally {
    pending.value = false
  }
}

function onKeydown(event: KeyboardEvent) {
  if (event.isComposing || event.keyCode === 229) return
  if (event.key === 'Escape') {
    event.preventDefault()
    event.stopPropagation()
    if (pendingShellConfirm.value) {
      pendingShellConfirm.value = false
      return
    }
    if (menuOpen.value) {
      menuOpen.value = false
      return
    }
    if (completions.value.length) {
      focused.value = false
      return
    }
    // 聚焦文本框时按 Esc 仅失去焦点（再按一次 Esc 即在失焦态直接停止运行中会话）
    textarea.value?.blur()
    return
  }
  const matches = completions.value
  if (matches.length && emacsKeybindingsEnabled.value && event.ctrlKey && !event.altKey && !event.metaKey && !event.shiftKey) {
    const k = event.key.toLowerCase()
    if (k === 'p' || k === 'n') {
      event.preventDefault()
      completionIndex.value = (completionIndex.value + (k === 'n' ? 1 : -1) + matches.length) % matches.length
      return
    }
  }
  if (textarea.value && handleEmacsTextareaKeydown(event, textarea.value)) {
    return
  }
  if (event.shiftKey) return
  if (matches.length && ['ArrowDown', 'ArrowUp', 'Tab', 'Enter'].includes(event.key)) {
    event.preventDefault()
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      completionIndex.value = (completionIndex.value + (event.key === 'ArrowDown' ? 1 : -1) + matches.length) % matches.length
    } else if (!event.repeat) complete(matches[completionIndex.value]!)
  } else if (event.key === 'Enter' && isDesktop) {
    event.preventDefault()
    if (!event.repeat && hasContent.value) void send()
  }
}
</script>

<template>
  <div
    ref="wrapper"
    class="mx-auto w-full space-y-1.5"
    :class="props.compact ? 'max-w-none' : 'max-w-3xl'"
    :style="dragOffsetX ? { transform: `translate3d(${dragOffsetX}px, 0, 0)` } : undefined"
  >
    <!-- 会话故障重连横幅 -->
    <div
      v-if="faulted && session"
      role="alert"
      data-testid="faulted-banner"
      class="flex items-center justify-between gap-2 rounded-2xl border border-red-200 bg-red-50/95 px-3.5 py-2.5 text-xs text-red-800 shadow-sm"
    >
      <div class="flex min-w-0 items-center gap-2">
        <AlertCircle class="size-4 shrink-0 text-red-600" aria-hidden="true" />
        <span class="truncate font-medium">当前会话未连接，点击右侧按钮恢复上下文并重新连接。</span>
      </div>
      <button
        type="button"
        data-testid="reconnect-session-btn"
        :disabled="reconnecting"
        class="inline-flex shrink-0 items-center gap-1 rounded-lg bg-red-600 px-3 py-1 font-medium text-white hover:bg-red-700 disabled:opacity-50"
        @click="handleReconnect"
      >
        <RefreshCw class="size-3.5" :class="{ 'animate-spin': reconnecting }" />
        {{ reconnecting ? '重连中…' : '重新连接会话' }}
      </button>
    </div>

    <!-- 发送错误 / 提示横幅 -->
    <div
      v-if="composer.error || composer.notice"
      ref="feedbackPanel"
      role="status"
      class="rounded-2xl border px-3 py-2.5 text-xs shadow-sm backdrop-blur-md"
      :class="
        composer.error
          ? 'border-red-200/90 bg-red-50/95 text-red-800'
          : 'border-slate-200/90 bg-white/95 text-slate-700'
      "
    >
      <div class="flex items-start gap-2">
        <AlertCircle
          v-if="composer.error"
          class="mt-0.5 size-3.5 shrink-0 text-red-500"
          aria-hidden="true"
        />
        <Terminal v-else class="mt-0.5 size-3.5 shrink-0 text-slate-400" aria-hidden="true" />
        <div class="min-w-0 flex-1 space-y-2">
          <p class="whitespace-pre-wrap break-words leading-relaxed select-text">
            {{ composer.error || composer.notice }}
          </p>
        </div>
        <button
          type="button"
          aria-label="关闭提示"
          class="grid size-5 shrink-0 place-items-center rounded-full opacity-70 transition hover:bg-black/5 hover:opacity-100"
          @click="dismissBanner"
        >
          <X class="size-3.5" aria-hidden="true" />
        </button>
      </div>
    </div>

    <!-- 备份文本框（与主文本框同款胶囊风格 + 1px 红色/主色边框，Esc 收起，回车仅换行，主框有内容时置灰上屏） -->
    <div
      v-if="backupOpen && session"
      data-testid="backup-composer"
      class="rounded-[26px] border border-indigo-300/90 bg-white/95 px-4 pt-2.5 pb-2.5 shadow-[0_6px_28px_-6px_rgba(15,23,42,0.14)] backdrop-blur-xl transition-all duration-150"
      @keydown.esc.prevent="backupOpen = false"
    >
      <div class="mb-1.5 flex items-center justify-between gap-2">
        <div class="flex min-w-0 flex-1 flex-wrap items-center gap-1.5">
          <span class="shrink-0 text-[11px] font-medium text-slate-400">备份草稿</span>
          <div
            v-for="(file, idx) in backupComposer.files"
            :key="`${file.name}-${idx}`"
            class="inline-flex max-w-full items-center gap-1 rounded-full bg-indigo-50 py-0.5 pl-2.5 pr-1 text-xs text-indigo-800 ring-1 ring-indigo-200/80"
          >
            <button
              type="button"
              class="max-w-44 truncate text-left hover:underline"
              title="点击预览图片"
              @mousedown.prevent
            @click="openImagePreview(file)"
            >
              [图片] {{ file.name || `图片 ${idx + 1}` }}
            </button>
            <button
              type="button"
              aria-label="移除备份图片"
              class="grid size-4 place-items-center rounded-full hover:bg-indigo-200/70"
              @click="backupComposer.files = backupComposer.files.filter((_, i) => i !== idx)"
            >
              <X class="size-3" />
            </button>
          </div>
        </div>
        <button
          type="button"
          title="收起备份文本框（Esc）"
          aria-label="收起备份文本框"
          class="grid size-5 shrink-0 place-items-center rounded-full text-slate-400 hover:bg-slate-100 hover:text-slate-700"
          @click="backupOpen = false"
        >
          <X class="size-3.5" aria-hidden="true" />
        </button>
      </div>
      <textarea
        ref="backupTextarea"
        v-model="backupComposer.text"
        rows="1"
        placeholder="提前构思下一条内容，支持粘贴图片与快捷键，Esc 收起…"
        class="max-h-40 min-h-[28px] w-full resize-none bg-transparent text-sm leading-6 text-slate-900 placeholder:text-slate-400 focus:outline-none"
        @input="resizeBackupTextarea"
        @keydown="onBackupKeydown"
        @keydown.esc.prevent="backupOpen = false"
        @paste="onBackupPaste"
      />
      <div class="mt-1.5 flex items-center justify-between gap-2">
        <div class="flex items-center gap-1">
          <input
            ref="backupFileInput"
            type="file"
            accept="image/*"
            multiple
            class="hidden"
            @change="(e) => { const input = e.target as HTMLInputElement; if (input.files) addBackupFiles(input.files); input.value = '' }"
          />
          <button
            type="button"
            title="添加图片到备份草稿"
            aria-label="添加图片到备份草稿"
            class="grid size-8 place-items-center rounded-full text-slate-600 transition hover:bg-slate-100 hover:text-indigo-600"
            @click="backupFileInput?.click()"
          >
            <Plus class="size-4" aria-hidden="true" />
          </button>
          <button
            type="button"
            :disabled="!hasBackupContent || hasContent"
            :title="hasContent ? '主文本框已有内容，清空后可上屏' : '上屏到主文本框'"
            aria-label="上屏到主文本框"
            class="grid size-8 place-items-center rounded-full bg-indigo-600 text-white shadow-xs transition hover:bg-indigo-700 disabled:cursor-not-allowed disabled:opacity-40"
            @click="promoteBackupToMain"
          >
            <CornerRightDown class="size-4" aria-hidden="true" />
          </button>
        </div>
      </div>
    </div>

    <!-- Gemini 风格悬浮胶囊输入卡片 -->
    <div
      class="rounded-[26px] border px-4 pb-2.5 shadow-[0_6px_28px_-6px_rgba(15,23,42,0.14)] backdrop-blur-xl transition-all duration-150"
      :class="[
        canDragHorizontally ? 'pt-1.5' : 'pt-3',
        !session || starting || faulted || closing || restarting
          ? 'border-slate-200 bg-slate-100/95 text-slate-400'
          : 'border-slate-200/80 bg-white/95 focus-within:border-indigo-300/90 focus-within:shadow-[0_10px_32px_-8px_rgba(79,70,229,0.18)]',
      ]"
    >
      <div
        v-if="canDragHorizontally"
        role="separator"
        aria-orientation="horizontal"
        aria-label="左右拖动输入框位置，双击恢复居中"
        title="左右拖动移动输入框（双击居中）"
        class="mb-1 flex select-none items-center justify-center py-0.5 touch-none"
        :class="isDraggingComposer ? 'cursor-grabbing' : 'cursor-grab'"
        @pointerdown="onDragHandlePointerDown"
        @pointermove="onDragHandlePointerMove"
        @pointerup="onDragHandlePointerEnd"
        @pointercancel="onDragHandlePointerEnd"
        @dblclick="resetComposerPosition"
      >
        <span
          class="h-1 w-14 rounded-full transition-colors"
          :class="isDraggingComposer ? 'bg-indigo-500' : 'bg-slate-300 hover:bg-indigo-400'"
        />
      </div>
      <div v-if="composer.files.length" class="mb-1.5 flex flex-wrap gap-1.5">
        <div
          v-for="(file, index) in composer.files"
          :key="index"
          class="inline-flex max-w-full items-center gap-1 rounded-full bg-indigo-50 py-0.5 pl-2.5 pr-1 text-xs text-indigo-800 ring-1 ring-indigo-200/80"
        >
          <button
            type="button"
            class="max-w-44 truncate text-left hover:underline"
            title="点击预览图片"
            @mousedown.prevent
            @click="openImagePreview(file)"
          >
            [图片] {{ file.name }}
          </button>
          <button
            type="button"
            :disabled="busy"
            :aria-label="`移除 ${file.name}`"
            title="移除图片"
            class="grid size-5 shrink-0 place-items-center rounded-full bg-red-500 text-white transition hover:bg-red-600 disabled:opacity-40"
            @mousedown.prevent
            @click.stop="removeFile(index)"
          >
            <X class="size-3.5 stroke-[2.5]" />
          </button>
        </div>
      </div>
      <div
        v-if="inputPrefixInfo"
        data-testid="input-prefix-banner"
        class="mb-1.5 flex items-center justify-between gap-2 rounded-lg px-2.5 py-1 text-xs"
        :class="
          inputPrefixInfo.kind === 'shell'
            ? (pendingShellConfirm ? 'bg-amber-100 text-amber-900 ring-1 ring-amber-400' : 'bg-amber-50 text-amber-800')
            : 'bg-indigo-50 text-indigo-800'
        "
      >
        <span class="flex items-center gap-1.5 truncate">
          <span
            class="rounded px-1.5 py-0.5 font-mono text-[11px] font-semibold"
            :class="inputPrefixInfo.kind === 'shell' ? 'bg-amber-200/80 text-amber-900' : 'bg-indigo-200/80 text-indigo-900'"
          >{{ inputPrefixInfo.token }}</span>
          <span class="truncate">
            {{
              inputPrefixInfo.kind === 'shell' && pendingShellConfirm
                ? '待确认发送：再次按回车或点击发送执行，按 Esc 或修改文本取消'
                : inputPrefixInfo.hint
            }}
          </span>
        </span>
        <button
          v-if="pendingShellConfirm"
          type="button"
          class="shrink-0 rounded px-1.5 py-0.5 text-[11px] font-medium hover:bg-amber-200/70"
          @click="pendingShellConfirm = false"
        >取消</button>
      </div>
      <div class="relative">
        <div v-if="completions.length" class="popup bottom-full mb-1 min-w-32">
          <button v-for="(command, index) in completions" :key="command" type="button"
            :class="{ 'bg-indigo-50 text-indigo-800': index === completionIndex }"
            @mousedown.prevent @click="complete(command)">{{ command }}</button>
        </div>
        <textarea ref="textarea" v-model="composer.text" rows="1" aria-label="消息内容"
          :disabled="!session || starting || faulted || closing || restarting" :readonly="busy"
          :placeholder="!session ? '请先打开或选择一个会话' : !store.wsConnected ? (store.wsReconnectExhausted ? '连接已断开，请点击上方重新连接' : '连接已断开，正在重连…') : restarting ? '会话正在平滑重启…' : closing ? '会话正在关闭…' : faulted ? '会话连接已断开，请点击上方重新连接' : starting ? '会话正在启动加载配置，请稍候…' : '问点什么，或输入 /命令、!只读Shell，支持粘贴图片…'"
          class="block max-h-[5lh] w-full resize-none overflow-y-auto rounded-lg bg-transparent text-[14px] leading-6 text-slate-800 placeholder:text-slate-400 focus:outline-none disabled:cursor-not-allowed disabled:text-slate-400"
          @focus="focused = true" @blur="focused = false" @keydown="onKeydown" @paste="onPaste"
        />
      </div>

      <div class="mt-1.5 flex items-center justify-between gap-1.5">
        <div class="flex min-w-0 flex-1 flex-wrap items-center gap-1 text-[11px]" :class="{ 'opacity-55': !session || starting || faulted || closing || restarting }">
          <!-- 双环额度图标（外圈 5h，内圈周额度） -->
          <div ref="quotaBoxRef" class="relative shrink-0" @keydown.esc.prevent="quotaOpen = false">
            <button
              type="button"
              :title="hasQuota ? `5h 剩余 ${store.quota.five_hour_pct ?? '—'}% · 周剩余 ${store.quota.weekly_pct ?? '—'}%` : '暂无额度信息'"
              aria-label="查看额度与重置时间"
              class="grid size-8 place-items-center rounded-full hover:bg-slate-100"
              @mousedown.prevent
              @click="closeAllPopovers('quota'); quotaOpen = !quotaOpen"
            >
              <svg viewBox="0 0 28 28" class="size-6 -rotate-90" aria-hidden="true">
                <circle cx="14" cy="14" :r="outerRadius" fill="none" stroke="#e2e8f0" stroke-width="2.6" />
                <circle
                  cx="14" cy="14" :r="outerRadius" fill="none"
                  :stroke="quotaColor(store.quota.five_hour_pct)"
                  stroke-width="2.6" stroke-linecap="round"
                  :stroke-dasharray="outerCircumference"
                  :stroke-dashoffset="ringDashOffset(store.quota.five_hour_pct, outerRadius)"
                />
                <circle cx="14" cy="14" :r="innerRadius" fill="none" stroke="#e2e8f0" stroke-width="2.4" />
                <circle
                  cx="14" cy="14" :r="innerRadius" fill="none"
                  :stroke="quotaColor(store.quota.weekly_pct)"
                  stroke-width="2.4" stroke-linecap="round"
                  :stroke-dasharray="innerCircumference"
                  :stroke-dashoffset="ringDashOffset(store.quota.weekly_pct, innerRadius)"
                />
              </svg>
            </button>
            <div
              v-if="quotaOpen"
              class="absolute bottom-full left-0 z-30 mb-1.5 w-52 rounded-xl border border-slate-200 bg-white p-2.5 text-xs text-slate-700 shadow-xl"
            >
              <div class="mb-1.5 flex items-center justify-between gap-2">
                <span class="font-semibold text-slate-900">额度与重置时间</span>
                <button
                  type="button"
                  data-testid="quota-refresh-btn"
                  aria-label="刷新额度"
                  title="立即刷新额度"
                  :disabled="store.refreshingQuota"
                  class="grid size-6 place-items-center rounded-md text-slate-500 transition hover:bg-slate-100 hover:text-indigo-600 disabled:opacity-45"
                  @click="store.refreshQuota(true)"
                >
                  <RotateCw class="size-3.5" :class="{ 'animate-spin': store.refreshingQuota }" />
                </button>
              </div>
              <div v-if="hasQuota" class="space-y-1.5">
                <div class="flex items-center justify-between gap-2">
                  <span class="inline-flex items-center gap-1.5 text-slate-600">
                    <span class="size-2 rounded-full" :style="{ backgroundColor: quotaColor(store.quota.five_hour_pct) }" />
                    5h 额度（外圈）
                  </span>
                  <span class="font-semibold tabular-nums">{{ store.quota.five_hour_pct ?? '—' }}%</span>
                </div>
                <div class="flex items-center justify-between text-[11px] text-slate-500">
                  <span>5h 重置</span>
                  <span class="tabular-nums">{{ formatResetRemaining(store.quota.five_hour_reset_at, store.quota.five_hour_reset) }}</span>
                </div>
                <div class="my-1 border-t border-slate-100" />
                <div class="flex items-center justify-between gap-2">
                  <span class="inline-flex items-center gap-1.5 text-slate-600">
                    <span class="size-2 rounded-full" :style="{ backgroundColor: quotaColor(store.quota.weekly_pct) }" />
                    周额度（内圈）
                  </span>
                  <span class="font-semibold tabular-nums">{{ store.quota.weekly_pct ?? '—' }}%</span>
                </div>
                <div class="flex items-center justify-between text-[11px] text-slate-500">
                  <span>7d 重置</span>
                  <span class="tabular-nums">{{ formatResetRemaining(store.quota.weekly_reset_at, store.quota.weekly_reset) }}</span>
                </div>
              </div>
              <p v-else class="text-[11px] text-slate-400">暂无额度数据（点击右上角刷新或等待自动同步）</p>
            </div>
          </div>

          <div class="relative shrink-0" @focusout="onMenuFocusOut"
            @keydown.esc.prevent="menuOpen = false">
            <button type="button" title="更多操作" aria-label="更多操作" :aria-expanded="menuOpen"
              :disabled="controlsDisabled" class="grid size-8 place-items-center rounded-full hover:bg-slate-100 disabled:cursor-not-allowed disabled:opacity-40"
              @mousedown.prevent
              @click="closeAllPopovers('menu'); menuOpen = !menuOpen"><Plus class="size-4" /></button>
            <div
              v-if="menuOpen && session && !starting && !faulted && !busy"
              ref="menuPopupRef"
              class="popup bottom-full mb-1.5 max-h-80 w-80 max-w-[90vw] gap-0.5 overflow-x-hidden overflow-y-auto !p-2 !text-sm"
            >
              <div class="px-2.5 pt-0.5 pb-1 text-[11px] font-semibold tracking-wide text-slate-400">常用提示词</div>
              <button type="button" class="flex w-full min-w-0 items-center justify-between gap-4 whitespace-nowrap !px-3 !py-2" @click="send('1')">
                <span class="whitespace-nowrap font-medium">1</span>
                <span class="whitespace-nowrap text-xs text-slate-400">认可确认</span>
              </button>
              <button type="button" class="flex w-full min-w-0 items-center justify-between gap-4 whitespace-nowrap !px-3 !py-2" @click="send('继续')">
                <span class="whitespace-nowrap font-medium">继续</span>
                <span class="whitespace-nowrap text-xs text-slate-400">快捷发送</span>
              </button>
              <button type="button" class="flex w-full min-w-0 items-center justify-between gap-4 whitespace-nowrap !px-3 !py-2" @click="send('总结进度')">
                <span class="whitespace-nowrap font-medium">总结进度</span>
                <span class="whitespace-nowrap text-xs text-slate-400">快捷发送</span>
              </button>

              <div class="my-1 border-t border-slate-200/80" />
              <div class="px-2.5 pt-0.5 pb-1 text-[11px] font-semibold tracking-wide text-slate-400">附件与动态命令</div>
              <button type="button" class="flex w-full min-w-0 items-center justify-between gap-4 whitespace-nowrap !px-3 !py-2" @click="menuOpen = false; fileInput?.click()">
                <span class="whitespace-nowrap font-medium">选择图片</span>
                <span class="whitespace-nowrap font-mono text-xs text-slate-400">上传/粘贴</span>
              </button>
              <button
                type="button"
                :disabled="!canUndoLastTurn"
                :title="canUndoLastTurn ? '回滚上一轮对话并将提问回填到输入框' : '会话仅剩 1 个轮次或正在运行，禁止回滚'"
                class="flex w-full min-w-0 items-center justify-between gap-4 whitespace-nowrap !px-3 !py-2 disabled:cursor-not-allowed disabled:opacity-45"
                @click="handleUndo()"
              >
                <span class="whitespace-nowrap font-mono text-xs font-medium">/undo</span>
                <span class="whitespace-nowrap text-xs text-slate-400">回滚上一轮</span>
              </button>
              <button
                v-for="cmd in availableCommands"
                :key="cmd.name"
                type="button"
                :title="cmd.description || cmd.name"
                class="flex w-full min-w-0 items-center justify-between gap-3 !px-3 !py-2"
                @click="complete('/' + cmd.name)"
              >
                <span class="shrink-0 font-mono text-xs font-medium">/{{ cmd.name }}</span>
                <span class="min-w-0 flex-1 truncate text-right text-xs text-slate-400">{{ cmd.description || '' }}</span>
              </button>
              <p v-if="!availableCommands.length" class="px-3 py-1.5 text-xs text-slate-400">当前会话暂无可用斜杠命令</p>
            </div>
            <input ref="fileInput" type="file" multiple accept="image/*" hidden @change="selectFiles" />
          </div>
          <!-- 备份文本框开关按钮（位于 + 右侧，Ctrl+3，有待上屏内容时显示红点/主色点） -->
          <button
            type="button"
            data-testid="toggle-backup-composer-btn"
            :title="backupOpen ? '收起备份文本框 (Ctrl+3)' : '展开备份文本框 (Ctrl+3)'"
            aria-label="备份文本框"
            :aria-expanded="backupOpen"
            :disabled="!session"
            class="relative grid size-8 shrink-0 place-items-center rounded-full transition hover:bg-slate-100 disabled:cursor-not-allowed disabled:opacity-40"
            :class="backupOpen ? 'bg-indigo-50 text-indigo-600' : 'text-slate-600'"
            @mousedown.prevent
            @click="backupOpen = !backupOpen"
          >
            <ListTodo class="size-4" aria-hidden="true" />
            <span
              v-if="hasBackupContent"
              aria-hidden="true"
              class="absolute right-1.5 top-1.5 size-1.5 rounded-full bg-indigo-500"
            />
          </button>
          <!-- QA 链式问答面板开关按钮（位于草稿键右侧，同款按钮风格，Ctrl+4；有新 QA 到达时开启呼吸灯） -->
          <button
            type="button"
            data-testid="open-qa-panel-btn"
            :title="effectiveSid && store.qaUnreadBySession[effectiveSid] ? '有新的 QA 回复，点击打开面板 (Ctrl+4)' : '打开当前会话 QA 面板 (Ctrl+4)'"
            aria-label="打开 QA 面板"
            :disabled="!session"
            class="relative grid size-8 shrink-0 place-items-center rounded-full font-mono text-[11px] font-bold transition hover:bg-slate-100 disabled:cursor-not-allowed disabled:opacity-40"
            :class="
              effectiveSid && store.qaUnreadBySession[effectiveSid]
                ? 'bg-indigo-600 text-white shadow-[0_0_12px_rgba(99,102,241,0.65)] motion-safe:animate-pulse'
                : 'text-slate-600'
            "
            @click="openQaPanel"
          >
            QA
          </button>

          <!-- 自定义模型选择器（基于 ACP config_options 动态渲染） -->
          <div v-if="modelOption" ref="modelBoxRef" class="relative min-w-0 max-w-36 sm:max-w-48" @keydown.esc.prevent="modelMenuOpen = false">
            <button
              type="button"
              aria-label="选择模型"
              data-testid="config-model-btn"
              :aria-expanded="modelMenuOpen"
              :disabled="controlsDisabled"
              :title="currentModelDisplay"
              class="inline-flex max-w-full items-center gap-1 rounded-lg bg-slate-50 px-2 py-1 text-slate-700 hover:bg-slate-100 disabled:cursor-not-allowed disabled:bg-slate-200/60 disabled:text-slate-400"
              @click="closeAllPopovers('model'); modelMenuOpen = !modelMenuOpen"
            >
              <span class="truncate">{{ currentModelDisplay }}</span>
              <ChevronDown class="size-3 shrink-0 text-slate-400" aria-hidden="true" />
            </button>
            <div
              v-if="modelMenuOpen && !controlsDisabled"
              class="popup bottom-full mb-1 max-h-60 min-w-52 max-w-[80vw] overflow-y-auto z-30"
            >
              <button
                v-for="opt in modelOption.options"
                :key="opt.value"
                type="button"
                class="flex items-center justify-between gap-3 whitespace-nowrap"
                :class="opt.value === currentModel ? 'bg-indigo-50/80 font-medium text-indigo-700' : 'text-slate-700'"
                @click="selectConfig(modelOption.id, opt.value)"
              >
                <span class="truncate">{{ formatModelLabel(opt.name) }}</span>
                <Check v-if="opt.value === currentModel" class="size-3.5 shrink-0 text-indigo-600" aria-hidden="true" />
              </button>
            </div>
          </div>
          <button
            v-else-if="session && !starting && !faulted && !restarting"
            type="button"
            data-testid="model-missing-retry-btn"
            :disabled="session.run_state !== 'idle' || store.isServiceDraining"
            title="未获取到远端可用模型列表（可能因网络或代理超时），点击平滑重启重试"
            class="inline-flex shrink-0 items-center gap-1 rounded-lg border border-amber-300/80 bg-amber-50/90 px-2 py-1 text-[11px] font-medium text-amber-800 hover:bg-amber-100 disabled:cursor-not-allowed disabled:opacity-50"
            @click="store.restartSession(session.session_id, { sandbox: session.sandbox, dangerously_skip_permissions: session.skip_permissions })"
          >
            <RotateCw class="size-3 shrink-0" aria-hidden="true" />
            <span>模型未加载 · 重试</span>
          </button>

          <!-- 思考深度选择器（与当前模型联动） -->
          <div v-if="thoughtOption" ref="thoughtBoxRef" class="relative shrink-0" @keydown.esc.prevent="thoughtMenuOpen = false">
            <button
              type="button"
              aria-label="选择思考深度"
              data-testid="config-thought-btn"
              :aria-expanded="thoughtMenuOpen"
              :disabled="controlsDisabled"
              class="inline-flex items-center gap-1 rounded-lg bg-slate-50 px-2 py-1 text-slate-700 hover:bg-slate-100 disabled:cursor-not-allowed disabled:bg-slate-200/60 disabled:text-slate-400"
              @click="closeAllPopovers('thought'); thoughtMenuOpen = !thoughtMenuOpen"
            >
              <span class="whitespace-nowrap">{{ currentThoughtDisplay }}</span>
              <ChevronDown class="size-3 shrink-0 text-slate-400" aria-hidden="true" />
            </button>
            <div v-if="thoughtMenuOpen && !controlsDisabled" class="popup bottom-full mb-1 min-w-36 z-30">
              <button
                v-for="opt in thoughtOption.options"
                :key="opt.value"
                type="button"
                class="flex items-center justify-between gap-3 whitespace-nowrap"
                :class="opt.value === currentThought ? 'bg-indigo-50/80 font-medium text-indigo-700' : 'text-slate-700'"
                @click="selectConfig(thoughtOption.id, opt.value)"
              >
                <span class="whitespace-nowrap">{{ opt.name }}</span>
                <Check v-if="opt.value === currentThought" class="size-3.5 shrink-0 text-indigo-600" aria-hidden="true" />
              </button>
            </div>
          </div>

          <!-- 自定义模式选择器 -->
          <div v-if="modeOption" ref="modeBoxRef" class="relative shrink-0" @keydown.esc.prevent="modeMenuOpen = false">
            <button
              type="button"
              aria-label="选择模式"
              data-testid="config-mode-btn"
              :aria-expanded="modeMenuOpen"
              :disabled="controlsDisabled"
              class="inline-flex items-center gap-1 rounded-lg bg-slate-50 px-2 py-1 text-slate-700 hover:bg-slate-100 disabled:cursor-not-allowed disabled:bg-slate-200/60 disabled:text-slate-400"
              @click="closeAllPopovers('mode'); modeMenuOpen = !modeMenuOpen"
            >
              <span class="whitespace-nowrap">{{ currentModeDisplay }}</span>
              <ChevronDown class="size-3 shrink-0 text-slate-400" aria-hidden="true" />
            </button>
            <div
              v-if="modeMenuOpen && !controlsDisabled"
              class="popup bottom-full mb-1 min-w-36 z-30"
            >
              <button
                v-for="opt in modeOption.options"
                :key="opt.value"
                type="button"
                class="flex items-center justify-between gap-3 whitespace-nowrap"
                :class="opt.value === currentMode ? 'bg-indigo-50/80 font-medium text-indigo-700' : 'text-slate-700'"
                @click="selectConfig(modeOption.id, opt.value)"
              >
                <span class="whitespace-nowrap">{{ opt.name }}</span>
                <Check v-if="opt.value === currentMode" class="size-3.5 shrink-0 text-indigo-600" aria-hidden="true" />
              </button>
            </div>
          </div>

          <!-- 平滑重启按钮（仅 idle 态可用） -->
          <div v-if="session && session.run_state === 'idle'" ref="restartBoxRef" class="relative shrink-0" @keydown.esc.prevent="restartMenuOpen = false">
            <button
              type="button"
              aria-label="平滑重启会话"
              data-testid="restart-session-btn"
              :disabled="restarting || busy || store.isServiceDraining"
              title="平滑重启会话（可切换沙箱与权限参数）"
              class="inline-flex items-center gap-1 rounded-lg bg-slate-50 px-2 py-1 text-slate-600 hover:bg-slate-100 disabled:cursor-not-allowed disabled:opacity-45"
              @click="openRestartMenu"
            >
              <RotateCw class="size-3" :class="{ 'animate-spin': restarting }" />
              <span class="hidden sm:inline">{{ restarting ? '重启中…' : '重启' }}</span>
            </button>
            <div
              v-if="restartMenuOpen"
              class="absolute bottom-full left-0 z-30 mb-1.5 w-64 space-y-2 rounded-xl border border-slate-200 bg-white p-3 text-xs text-slate-700 shadow-xl"
            >
              <div class="font-semibold text-slate-900">平滑重启会话参数</div>
              <label class="flex items-center justify-between gap-2">
                <span>沙箱隔离（--sandbox）</span>
                <input v-model="restartSandbox" type="checkbox" data-testid="restart-sandbox-toggle" class="size-3.5 accent-indigo-600" />
              </label>
              <label class="flex items-center justify-between gap-2">
                <span>跳过权限（--dangerously-skip-permissions）</span>
                <input v-model="restartSkipPerms" type="checkbox" data-testid="restart-skip-perms-toggle" class="size-3.5 accent-red-600" />
              </label>
              <div class="flex justify-end gap-1.5 pt-1">
                <button type="button" class="rounded-md px-2 py-1 text-slate-500 hover:bg-slate-100" @click="restartMenuOpen = false">取消</button>
                <button type="button" data-testid="confirm-restart-btn" class="rounded-md bg-indigo-600 px-2.5 py-1 font-medium text-white hover:bg-indigo-700" @click="confirmRestart">确认重启</button>
              </div>
            </div>
          </div>

          <span
            v-if="session?.sandbox"
            data-testid="composer-sandbox-badge"
            title="当前会话运行在沙箱隔离模式（--sandbox）"
            class="inline-flex shrink-0 items-center rounded-full bg-sky-50 px-2 py-0.5 font-medium text-sky-700 ring-1 ring-sky-200"
          >
            沙盒
          </span>
          <span
            v-if="session?.skip_permissions"
            data-testid="composer-skip-perms-badge"
            title="当前会话已跳过权限审批（--dangerously-skip-permissions）"
            class="inline-flex shrink-0 items-center rounded-full bg-red-50 px-2 py-0.5 font-medium text-red-700 ring-1 ring-red-200"
          >
            无审批
          </span>
          <span
            v-if="contextUsageLabel"
            class="inline-flex shrink-0 items-center rounded-full bg-slate-100 px-2 py-0.5 text-[10px] font-medium text-slate-600 tabular-nums"
            title="上下文窗口用量"
          >
            {{ contextUsageLabel }}
          </span>
          <span
            v-if="modeBadge"
            class="inline-flex shrink-0 items-center rounded-full px-2 py-0.5 font-medium ring-1"
            :class="modeBadge.cls"
          >
            {{ modeBadge.label }}
          </span>
          <span
            v-if="session"
            class="inline-flex shrink-0 items-center gap-1 text-slate-500"
            :title="!store.wsConnected ? 'WebSocket 连接断开，重连中…' : restarting ? '平滑重启中…' : starting ? '会话启动中…' : closing ? '关闭中…' : faulted ? '未连接' : waitingApproval ? '等待权限审批…' : running ? '执行中…' : 'ACP 已就绪'"
          >
            <span
              class="size-2 shrink-0 rounded-full"
              :class="!store.wsConnected ? 'bg-slate-400' : restarting || starting || waitingApproval || closing ? 'bg-amber-500 motion-safe:animate-pulse' : faulted ? 'bg-red-500' : running ? 'bg-indigo-500 motion-safe:animate-pulse' : 'bg-emerald-500'"
            />
            <span class="whitespace-nowrap sm:hidden">{{ !store.wsConnected ? '离线' : restarting ? '重启中' : starting ? '启动中' : closing ? '关闭中' : faulted ? '未连接' : waitingApproval ? '待审批' : running ? '执行中' : '就绪' }}</span>
            <span class="hidden truncate sm:inline">{{ !store.wsConnected ? '离线重连中…' : restarting ? '重启中…' : starting ? '启动中…' : closing ? '关闭中…' : faulted ? '连接已断开' : waitingApproval ? '待审批…' : running ? '执行中…' : 'ACP 已就绪' }}</span>
          </span>
        </div>

        <button
          type="button"
          :disabled="disabled"
          :title="actionTitle"
          :aria-label="actionTitle"
          data-testid="composer-submit-btn"
          class="relative grid size-8 shrink-0 place-items-center rounded-full bg-slate-900 text-white transition hover:bg-indigo-600 disabled:cursor-not-allowed disabled:opacity-40"
          @click="submit"
        >
          <span v-if="running && hasContent" aria-hidden="true"
            class="absolute -inset-1 animate-spin rounded-full border-2 border-indigo-200 border-t-indigo-600" />
          <Square v-if="running && !hasContent" class="size-3.5 fill-current" />
          <ArrowUp v-else class="size-4 stroke-[2.25]" />
        </button>
      </div>
    </div>

    <!-- 待发送图片大图预览弹窗 -->
    <Teleport to="body">
      <div
        v-if="previewImage"
        class="fixed inset-0 z-50 grid place-items-center bg-slate-950/70 p-4"
        @click.self="closeImagePreview"
      >
        <div class="relative flex max-h-[90vh] max-w-[92vw] flex-col overflow-hidden rounded-2xl bg-white shadow-2xl">
          <header class="flex items-center justify-between gap-3 border-b border-slate-200 px-4 py-2.5 text-xs font-medium text-slate-700">
            <span class="truncate">{{ previewImage.name }}</span>
            <button
              type="button"
              aria-label="关闭预览"
              class="grid size-6 shrink-0 place-items-center rounded-full text-slate-500 hover:bg-slate-100"
              @click="closeImagePreview"
            >
              <X class="size-4" />
            </button>
          </header>
          <div class="overflow-auto bg-slate-100 p-3">
            <img :src="previewImage.url" :alt="previewImage.name" class="max-h-[75vh] max-w-full rounded-lg object-contain" />
          </div>
        </div>
      </div>
    </Teleport>
  </div>
</template>

<style scoped>
@reference "tailwindcss";
.popup {
  @apply absolute left-0 z-10 grid rounded-xl border p-1 text-xs shadow-lg;
  background-color: var(--theme-surface);
  border-color: var(--theme-border);
  color: var(--theme-text);
}
.popup button {
  @apply rounded-lg px-2 py-1.5 text-left transition-colors;
  color: var(--theme-text);
}
.popup button:hover {
  background-color: var(--theme-surface-soft);
}
</style>
