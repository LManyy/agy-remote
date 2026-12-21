<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { X } from 'lucide-vue-next'
import ApprovalModal from './components/ApprovalModal.vue'
import ErrorLogModal from './components/ErrorLogModal.vue'
import MessageComposer from './components/MessageComposer.vue'
import MessageFeed from './components/MessageFeed.vue'
import SessionSidebar from './components/SessionSidebar.vue'
import SettingsModal from './components/SettingsModal.vue'
import TopBar from './components/TopBar.vue'
import QaModal from './components/QaModal.vue'
import ProjectManagerDrawer from './components/ProjectManagerDrawer.vue'
import ChatSearchBar from './components/ChatSearchBar.vue'
import { useRemoteStore } from './stores/remoteStore'

const MOBILE_BREAKPOINT = 1024
const SPLIT_2_BREAKPOINT = 1280
const SPLIT_3_BREAKPOINT = 1680
const AUTO_COLLAPSE_MS = 10000

const store = useRemoteStore()
const composerHeight = ref(88)
const splitComposerHeights = ref<Record<string, number>>({})
const settingsOpen = ref(false)
const errorLogOpen = ref(false)
const controlsModalOpen = computed(() => settingsOpen.value || errorLogOpen.value)
const viewportWidth = ref(typeof window !== 'undefined' ? window.innerWidth : 1280)
const isDesktop = computed(() => viewportWidth.value >= MOBILE_BREAKPOINT)
const maxExtraSplits = computed(() => {
  if (viewportWidth.value >= SPLIT_3_BREAKPOINT) return 2
  if (viewportWidth.value >= SPLIT_2_BREAKPOINT) return 1
  return 0
})
const activeSplitIds = computed(() => {
  if (!maxExtraSplits.value) return []
  const valid = new Set(store.sessions.map(s => s.session_id))
  return store.splitSessionIds.filter(id => valid.has(id)).slice(0, maxExtraSplits.value)
})
const activeFocusedCid = ref<string | null>(null)
const currentNavCid = computed(() => activeFocusedCid.value || store.selectedSessionId)
const mobileControlsExpanded = ref(isDesktop.value)
const mainPaneRefs = new Map<string, HTMLElement>()
let collapseTimer: number | undefined
let isHoveringTopBar = false

function setMainPaneRef(key: string, el: unknown) {
  if (el instanceof HTMLElement) mainPaneRefs.set(key, el)
  else mainPaneRefs.delete(key)
}

function clearCollapseTimer() {
  window.clearTimeout(collapseTimer)
  collapseTimer = undefined
}

function handleResize() {
  const wasDesktop = isDesktop.value
  viewportWidth.value = window.innerWidth
  if (isDesktop.value || wasDesktop) {
    clearCollapseTimer()
    mobileControlsExpanded.value = isDesktop.value
  }
}

function scheduleAutoCollapse() {
  clearCollapseTimer()
  if (isDesktop.value || isHoveringTopBar || controlsModalOpen.value) return
  collapseTimer = window.setTimeout(() => {
    if (!controlsModalOpen.value && !isHoveringTopBar) {
      mobileControlsExpanded.value = false
    }
  }, AUTO_COLLAPSE_MS)
}

function handleTopBarMouseEnter() {
  isHoveringTopBar = true
  clearCollapseTimer()
}

function handleTopBarMouseLeave() {
  isHoveringTopBar = false
  if (mobileControlsExpanded.value) scheduleAutoCollapse()
}

function handleToggleMobileControls() {
  mobileControlsExpanded.value = !mobileControlsExpanded.value
  if (mobileControlsExpanded.value) {
    scheduleAutoCollapse()
  } else {
    clearCollapseTimer()
  }
}

function handleControlsInteract() {
  if (isDesktop.value) return
  if (mobileControlsExpanded.value) {
    scheduleAutoCollapse()
  }
}

function isEditableElement(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false
  const tag = target.tagName
  return tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT' || target.isContentEditable
}

function getPrimaryTabs() {
  const splits = new Set(activeSplitIds.value)
  return store.orderedSessions.filter(s => !splits.has(s.session_id))
}

function cyclePrimaryTab(step: 1 | -1) {
  // Ctrl-Tab / Ctrl-Shift-Tab 仅在已启动（非 faulted）的主标签会话内循环切换
  const list = getPrimaryTabs().filter(s => s.run_state !== 'faulted')
  if (list.length === 0) return
  const curIdx = list.findIndex(s => s.session_id === store.selectedSessionId)
  if (list.length === 1 && curIdx === 0) return
  const nextIdx = curIdx < 0 ? 0 : (curIdx + step + list.length) % list.length
  const target = list[nextIdx]
  if (target) {
    activeFocusedCid.value = target.session_id
    void store.selectSession(target.session_id)
  }
}

function selectPrimaryTabByNumber(num: number) {
  const list = getPrimaryTabs()
  const target = list[num - 1]
  if (!target) return
  activeFocusedCid.value = target.session_id
  void store.selectSession(target.session_id)
}

function focusPane(sid: string | null) {
  activeFocusedCid.value = sid
}

function cycleSplitPane(step: 1 | -1) {
  const panes = [store.selectedSessionId, ...activeSplitIds.value].filter(
    (id): id is string => Boolean(id),
  )
  if (panes.length < 2) return
  const curIdx = panes.indexOf(currentNavCid.value || '')
  const nextIdx = curIdx < 0 ? 0 : (curIdx + step + panes.length) % panes.length
  const nextCid = panes[nextIdx]
  if (!nextCid) return
  const wasEditing = isEditableElement(document.activeElement)
  focusPane(nextCid)
  if (wasEditing) {
    window.dispatchEvent(new CustomEvent('agy:focus-composer', { detail: { cid: nextCid } }))
  }
}

function scrollActivePane(deltaY: number) {
  const cid = currentNavCid.value
  const pane = (cid && mainPaneRefs.get(cid)) || mainPaneRefs.get('primary')
  pane?.scrollBy({ top: deltaY, behavior: 'auto' })
}

function handleCaptureShortcut(event: KeyboardEvent) {
  if (event.repeat) return
  const hasOnlyCtrl = event.ctrlKey && !event.altKey && !event.metaKey && !event.shiftKey
  const targetSid = currentNavCid.value || store.selectedSessionId

  // Ctrl-1 / Ctrl-2 / Ctrl-3：切换额度、+ 菜单、备份草稿（支持在文本框中使用）
  if (hasOnlyCtrl && (event.key === '1' || event.code === 'Digit1')) {
    event.preventDefault()
    event.stopPropagation()
    window.dispatchEvent(new CustomEvent('agy:composer-toggle', { detail: { cid: targetSid, target: 'quota' } }))
    return
  }
  if (hasOnlyCtrl && (event.key === '2' || event.code === 'Digit2')) {
    event.preventDefault()
    event.stopPropagation()
    window.dispatchEvent(new CustomEvent('agy:composer-toggle', { detail: { cid: targetSid, target: 'menu' } }))
    return
  }
  if (hasOnlyCtrl && (event.key === '3' || event.code === 'Digit3')) {
    event.preventDefault()
    event.stopPropagation()
    window.dispatchEvent(new CustomEvent('agy:composer-toggle', { detail: { cid: targetSid, target: 'backup' } }))
    return
  }
  // Ctrl-4：在任意焦点（含编辑器、中文输入法态）下切换当前会话的 QA 面板
  if (hasOnlyCtrl && (event.key === '4' || event.code === 'Digit4')) {
    event.preventDefault()
    event.stopPropagation()
    if (qaModalSessionId.value) {
      qaModalSessionId.value = null
    } else if (targetSid) {
      store.clearQaUnread(targetSid)
      qaModalSessionId.value = targetSid
    }
    return
  }
  // Ctrl-F（编辑器失焦态）：在捕获阶段唤出悬浮搜索栏，兼容中文输入法
  if (
    hasOnlyCtrl &&
    (event.key.toLowerCase() === 'f' || event.code === 'KeyF') &&
    !isEditableElement(event.target) &&
    !qaModalSessionId.value &&
    !controlsModalOpen.value &&
    !store.activeApproval
  ) {
    event.preventDefault()
    event.stopPropagation()
    const selectedText = window.getSelection()?.toString().trim() || ''
    chatSearchInitialQuery.value = selectedText.includes('\n') ? selectedText.split('\n')[0]!.trim() : selectedText
    chatSearchOpen.value = true
    chatSearchFocusSeq.value += 1
    return
  }
  // Tab（无修饰键）：除弹窗遮挡外，含主文本框聚焦态一律直接切换项目管理侧边面板
  if (!event.ctrlKey && !event.altKey && !event.metaKey && !event.shiftKey && event.key === 'Tab') {
    if (qaModalSessionId.value || controlsModalOpen.value || store.activeApproval) {
      return
    }
    event.preventDefault()
    event.stopPropagation()
    projectManagerOpen.value = !projectManagerOpen.value
  }
}

function handleGlobalKeydown(event: KeyboardEvent) {
  if (event.isComposing || event.defaultPrevented) return
  const key = event.key.toLowerCase()

  // Ctrl-Tab / Ctrl-Shift-Tab：分屏态切换分屏列，非分屏态切换主标签栏（PWA 独立窗口生效）
  if (event.ctrlKey && !event.altKey && !event.metaKey && key === 'tab') {
    event.preventDefault()
    const step = event.shiftKey ? -1 : 1
    if (activeSplitIds.value.length > 0) {
      cycleSplitPane(step)
    } else {
      cyclePrimaryTab(step)
    }
    return
  }

  if (controlsModalOpen.value || store.activeApproval) return

  // 以下为文本框失焦（普通浏览态）快捷键
  if (isEditableElement(event.target)) return
  if (event.metaKey || event.altKey) return

  // 失焦态按 Esc 直接停止当前运行中的会话（聚焦态按 Esc 先失焦，即双击 Esc 停止）
  if (event.key === 'Escape') {
    if (event.repeat) return
    const targetSid = currentNavCid.value
    const current = store.sessions.find(s => s.session_id === targetSid) ?? store.selectedSession
    if (!current || (current.run_state !== 'running' && current.run_state !== 'waiting_approval')) return
    event.preventDefault()
    void store.cancelSession(current.session_id)
    return
  }

  const noMod = !event.ctrlKey && !event.shiftKey
  const ctrlOnly = event.ctrlKey && !event.shiftKey
  const targetCid = currentNavCid.value

  // 分屏态下，文本框失焦时按数字 1-9 切换主标签栏第 1-9 个标签
  if (noMod && activeSplitIds.value.length > 0 && /^[1-9]$/.test(key)) {
    event.preventDefault()
    selectPrimaryTabByNumber(Number(key))
    return
  }

  if (noMod && key === 'i') {
    event.preventDefault()
    window.dispatchEvent(new CustomEvent('agy:focus-composer', { detail: { cid: targetCid } }))
    return
  }
  if (noMod && event.code === 'Space') {
    event.preventDefault()
    window.dispatchEvent(new CustomEvent('agy:nav-space', { detail: { cid: targetCid } }))
    return
  }
  if ((noMod && key === 'j') || (ctrlOnly && key === 'n')) {
    event.preventDefault()
    window.dispatchEvent(new CustomEvent('agy:nav-line', { detail: { cid: targetCid, delta: 1 } }))
    return
  }
  if ((noMod && key === 'k') || (ctrlOnly && key === 'p')) {
    event.preventDefault()
    window.dispatchEvent(new CustomEvent('agy:nav-line', { detail: { cid: targetCid, delta: -1 } }))
    return
  }
  if (ctrlOnly && key === 'e') {
    event.preventDefault()
    scrollActivePane(56)
    return
  }
  if (ctrlOnly && key === 'y') {
    event.preventDefault()
    scrollActivePane(-56)
    return
  }
  if ((noMod && key === 'l') || (ctrlOnly && key === 'd')) {
    event.preventDefault()
    window.dispatchEvent(new CustomEvent('agy:nav-card', { detail: { cid: targetCid, delta: 1 } }))
    return
  }
  if ((noMod && key === 'h') || (ctrlOnly && key === 'u')) {
    event.preventDefault()
    window.dispatchEvent(new CustomEvent('agy:nav-card', { detail: { cid: targetCid, delta: -1 } }))
    return
  }
  if (!event.ctrlKey && event.shiftKey && key === 'g') {
    event.preventDefault()
    window.dispatchEvent(new CustomEvent('agy:nav-end', { detail: { cid: targetCid } }))
    return
  }

  // 失焦态下屏蔽未使用的 Ctrl+* / Ctrl+Shift+* 快捷键（不交给浏览器），仅显式放行刷新、开发者工具、撤销与选区复制
  if (event.ctrlKey && key !== 'control' && key !== 'shift' && key !== 'alt' && key !== 'meta') {
    const hasSelection = Boolean(window.getSelection?.()?.toString())
    const allowBrowserKey =
      key === 'r' ||
      key === 'z' ||
      (event.shiftKey && (key === 'i' || key === 'j')) ||
      (key === 'c' && hasSelection)
    if (!allowBrowserKey) {
      event.preventDefault()
    }
  }
}

function reloadPage() {
  store.flushDraftsAndReload()
}

const qaModalSessionId = ref<string | null>(null)
const projectManagerOpen = ref(false)
const chatSearchOpen = ref(false)
const chatSearchFocusSeq = ref(0)
const chatSearchInitialQuery = ref('')

function handleOpenQaEvent(event: Event) {
  const sid = (event as CustomEvent<{ sessionId?: string }>).detail?.sessionId
  if (sid) {
    store.clearQaUnread(sid)
    qaModalSessionId.value = sid
  }
}

function handleFocusPaneEvent(event: Event) {
  const cid = (event as CustomEvent<{ cid?: string }>).detail?.cid
  if (cid) activeFocusedCid.value = cid
}

onMounted(() => {
  window.addEventListener('resize', handleResize)
  window.addEventListener('keydown', handleCaptureShortcut, true)
  window.addEventListener('keydown', handleGlobalKeydown)
  window.addEventListener('agy:focus-pane', handleFocusPaneEvent)
  window.addEventListener('agy:open-qa', handleOpenQaEvent)
  document.addEventListener('pointerdown', handleDocumentPointerDown, true)
  return store.init()
})
onBeforeUnmount(() => {
  window.removeEventListener('resize', handleResize)
  window.removeEventListener('keydown', handleCaptureShortcut, true)
  window.removeEventListener('keydown', handleGlobalKeydown)
  window.removeEventListener('agy:focus-pane', handleFocusPaneEvent)
  window.removeEventListener('agy:open-qa', handleOpenQaEvent)
  document.removeEventListener('pointerdown', handleDocumentPointerDown, true)
  clearCollapseTimer()
  clearDesktopTopBarHideTimer()
})

const desktopTopBarPinKey = 'agy-remote.desktopTopBarPinned'
function readDesktopTopBarPinned(): boolean {
  try {
    const raw = localStorage.getItem(desktopTopBarPinKey)
    return raw === null ? true : raw === '1'
  } catch {
    return true
  }
}
const desktopTopBarPinned = ref<boolean>(readDesktopTopBarPinned())
const desktopTopBarRevealed = ref(false)
let desktopTopBarHideTimer: number | undefined
const topBarWrapRef = ref<HTMLElement | null>(null)
const DESKTOP_TOPBAR_AUTO_HIDE_MS = 5000

function clearDesktopTopBarHideTimer() {
  if (desktopTopBarHideTimer !== undefined) {
    window.clearTimeout(desktopTopBarHideTimer)
    desktopTopBarHideTimer = undefined
  }
}

function revealDesktopTopBar(autoHide = true) {
  clearDesktopTopBarHideTimer()
  desktopTopBarRevealed.value = true
  if (autoHide) {
    scheduleDesktopTopBarHide()
  }
}

function scheduleDesktopTopBarHide() {
  clearDesktopTopBarHideTimer()
  if (desktopTopBarPinned.value || controlsModalOpen.value || store.isServiceDraining) return
  desktopTopBarHideTimer = window.setTimeout(() => {
    if (!desktopTopBarPinned.value && !controlsModalOpen.value && !store.isServiceDraining) {
      desktopTopBarRevealed.value = false
    }
  }, DESKTOP_TOPBAR_AUTO_HIDE_MS)
}

function handleDocumentPointerDown(event: PointerEvent) {
  if (!isDesktop.value || desktopTopBarPinned.value || !desktopTopBarRevealed.value) return
  if (controlsModalOpen.value || store.isServiceDraining) return
  const target = event.target as Node | null
  if (target && topBarWrapRef.value?.contains(target)) return
  clearDesktopTopBarHideTimer()
  desktopTopBarRevealed.value = false
}

function toggleDesktopTopBarPin() {
  desktopTopBarPinned.value = !desktopTopBarPinned.value
  try {
    localStorage.setItem(desktopTopBarPinKey, desktopTopBarPinned.value ? '1' : '0')
  } catch {
    // ignore
  }
  if (desktopTopBarPinned.value) {
    clearDesktopTopBarHideTimer()
    desktopTopBarRevealed.value = false
  } else {
    desktopTopBarRevealed.value = true
    scheduleDesktopTopBarHide()
  }
}

watch(maxExtraSplits, (count) => {
  store.setMaxExtraSplits(count)
}, { immediate: true })

watch(controlsModalOpen, (open) => {
  store.setModalInteracting(open)
  if (open) clearCollapseTimer()
  else if (mobileControlsExpanded.value) scheduleAutoCollapse()
}, { immediate: true })

watch(() => store.approvalOpenTrigger, () => {
  settingsOpen.value = false
  errorLogOpen.value = false
})

watch(() => store.selectedSessionId, (cid) => {
  if (cid) activeFocusedCid.value = cid
})
</script>

<template>
  <div class="flex h-screen supports-[height:100dvh]:h-dvh flex-col overflow-hidden bg-slate-50 text-slate-800">
    <div
      ref="topBarWrapRef"
      :class="
        isDesktop && !desktopTopBarPinned
          ? [
              'fixed inset-x-0 top-0 z-40 transition-transform duration-200',
              desktopTopBarRevealed || controlsModalOpen || store.isServiceDraining
                ? 'translate-y-0 shadow-md'
                : '-translate-y-full pointer-events-none',
            ]
          : 'shrink-0'
      "
    >
      <TopBar
        :is-desktop="isDesktop"
        :desktop-pinned="desktopTopBarPinned"
        :mobile-expanded="mobileControlsExpanded"
        @mouseenter="handleTopBarMouseEnter(); if (isDesktop && !desktopTopBarPinned) revealDesktopTopBar(false)"
        @mouseleave="handleTopBarMouseLeave(); if (isDesktop && !desktopTopBarPinned) scheduleDesktopTopBarHide()"
        @open-errors="errorLogOpen = true"
        @open-settings="settingsOpen = true"
        @toggle-mobile-controls="handleToggleMobileControls"
        @controls-interact="handleControlsInteract"
        @toggle-desktop-pin="toggleDesktopTopBarPin"
      />
    </div>

    <SessionSidebar
      class="shrink-0"
      :max-extra-splits="maxExtraSplits"
      :show-topbar-trigger="isDesktop && !desktopTopBarPinned"
      :project-manager-open="projectManagerOpen"
      @reveal-topbar="revealDesktopTopBar(true)"
      @toggle-project-manager="projectManagerOpen = !projectManagerOpen"
    />

    <div
      v-if="!store.wsConnected && store.wsReconnectExhausted && !store.isServiceDraining"
      role="status"
      class="flex shrink-0 items-center justify-between gap-2 border-b border-indigo-200 bg-indigo-50 px-3 py-1.5 text-xs text-indigo-900"
    >
      <span>与服务端的连接已断开，自动重连已停止。</span>
      <button
        type="button"
        class="rounded-md bg-indigo-600 px-2.5 py-1 font-medium text-white hover:bg-indigo-700"
        @click="store.manualReconnectWs()"
      >
        重新连接
      </button>
    </div>
    <div
      v-else-if="store.serverUpdated"
      role="status"
      class="flex shrink-0 items-center justify-between gap-2 border-b border-indigo-200 bg-indigo-50 px-3 py-1.5 text-xs text-indigo-900"
    >
      <span>后端服务已重启更新，建议刷新页面以加载最新界面。</span>
      <button
        type="button"
        class="rounded-md bg-indigo-600 px-2.5 py-1 font-medium text-white hover:bg-indigo-700"
        @click="reloadPage"
      >
        刷新页面
      </button>
    </div>

    <div
      class="relative grid min-h-0 flex-1 grid-rows-[minmax(0,1fr)] overflow-hidden divide-x divide-slate-200/80"
      :class="
        activeSplitIds.length === 2
          ? 'grid-cols-3'
          : activeSplitIds.length === 1
            ? 'grid-cols-2'
            : 'grid-cols-1'
      "
    >
      <ProjectManagerDrawer :open="projectManagerOpen" @close="projectManagerOpen = false" />
      <!-- 第一列：主控会话（管理剩余标签） -->
      <div
        class="relative flex h-full min-h-0 min-w-0 flex-col overflow-hidden"
        :class="activeSplitIds.length > 0 && currentNavCid === store.selectedSessionId ? 'border-t-2 border-t-emerald-400' : ''"
        @pointerdown.capture="focusPane(store.selectedSessionId)"
      >
        <main
          :ref="(el) => setMainPaneRef('primary', el)"
          class="theme-canvas min-h-0 flex-1 overflow-y-auto px-0 py-2"
        >
          <MessageFeed :bottom-inset="composerHeight + 8" :conversation-id="store.selectedSessionId" />
        </main>
        <div class="pointer-events-none absolute inset-x-0 bottom-0 z-20 px-2 pb-2">
          <MessageComposer
            class="pointer-events-auto"
            :conversation-id="store.selectedSessionId"
            :compact="activeSplitIds.length > 0"
            @height-change="composerHeight = $event"
          />
        </div>
      </div>

      <!-- 第 2 / 3 列：已移入分屏的固定会话 -->
      <div
        v-for="splitCid in activeSplitIds"
        :key="splitCid"
        class="relative flex h-full min-h-0 min-w-0 flex-col overflow-hidden"
        :class="currentNavCid === splitCid ? 'border-t-2 border-t-emerald-400' : ''"
        @pointerdown.capture="focusPane(splitCid)"
      >
        <main
          :ref="(el) => setMainPaneRef(splitCid, el)"
          class="theme-canvas min-h-0 flex-1 overflow-y-auto px-0 py-2"
        >
          <MessageFeed
            :bottom-inset="(splitComposerHeights[splitCid] ?? 88) + 8"
            :conversation-id="splitCid"
          />
        </main>
        <div class="pointer-events-none absolute inset-x-0 bottom-0 z-20 px-2 pb-2">
          <MessageComposer
            class="pointer-events-auto"
            :conversation-id="splitCid"
            :compact="true"
            @height-change="splitComposerHeights[splitCid] = $event"
          />
        </div>
      </div>
    </div>

    <ApprovalModal />
    <ErrorLogModal :open="errorLogOpen" @close="errorLogOpen = false" />
    <SettingsModal :open="settingsOpen" @close="settingsOpen = false" />

    <div role="status" aria-atomic="true" class="pointer-events-none fixed inset-x-4 top-4 z-40 space-y-2.5 sm:left-auto sm:w-96">
      <div
        v-for="item in store.notifications"
        :key="item.id"
        class="pointer-events-auto relative flex cursor-pointer items-start gap-2.5 overflow-hidden rounded-2xl border py-3 pl-4 pr-3 text-sm shadow-2xl backdrop-blur-xl transition hover:-translate-y-0.5"
        style="background: color-mix(in srgb, var(--theme-surface) 94%, transparent); border-color: var(--theme-border); color: var(--theme-text);"
        @click="store.openNotification(item.id)"
      >
        <span
          aria-hidden="true"
          class="pointer-events-none absolute inset-y-0 left-0 w-[3px]"
          :style="
            item.kind === 'error'
              ? 'background: #ef4444;'
              : item.kind === 'approval'
                ? 'background: #f59e0b;'
                : 'background: #10b981;'
          "
        />
        <span
          aria-hidden="true"
          class="mt-0.5 grid size-5 shrink-0 place-items-center rounded-full text-[11px] font-bold"
          :style="
            item.kind === 'error'
              ? 'background: rgba(239, 68, 68, 0.16); color: #ef4444;'
              : item.kind === 'approval'
                ? 'background: rgba(245, 158, 11, 0.16); color: #f59e0b;'
                : 'background: rgba(16, 185, 129, 0.16); color: #10b981;'
          "
        >
          {{ item.kind === 'error' ? '✕' : item.kind === 'approval' ? '!' : '✓' }}
        </span>
        <div class="min-w-0 flex-1 space-y-0.5 wrap-anywhere">
          <p class="truncate text-xs font-semibold" style="color: var(--theme-text);">{{ item.title }}</p>
          <p class="line-clamp-2 text-xs leading-relaxed" style="color: var(--theme-text-muted);">{{ item.body }}</p>
        </div>
        <button
          type="button"
          aria-label="关闭通知"
          class="grid size-6 shrink-0 place-items-center rounded-full opacity-60 transition hover:opacity-100"
          style="color: var(--theme-text-muted);"
          @click.stop="store.dismissNotification(item.id)"
        >
          <X :size="14" aria-hidden="true" />
        </button>
      </div>
    </div>

    <!-- 服务优雅退出/重启期间全局冻结蒙板（/undo 仅冻结当前会话与标签操作，不全局冻结） -->
    <div
      v-if="store.isServiceDraining"
      role="alertdialog"
      aria-modal="true"
      aria-label="服务正在重启"
      class="fixed inset-0 z-[60] flex items-center justify-center bg-slate-950/45 px-4 backdrop-blur-[2px]"
      @click.stop.prevent
      @mousedown.stop.prevent
      @touchstart.stop.prevent
    >
      <div class="flex max-w-sm items-center gap-3 rounded-2xl border border-amber-300/80 bg-white/95 px-5 py-4 text-sm text-slate-800 shadow-2xl">
        <span class="inline-block size-4 shrink-0 animate-spin rounded-full border-2 border-amber-500 border-t-transparent" />
        <div class="min-w-0">
          <p class="font-semibold text-slate-900">服务正在重启 / 优雅退出</p>
          <p class="mt-0.5 text-xs text-slate-600">当前界面已临时冻结，服务恢复后将自动重连…</p>
        </div>
      </div>
    </div>

    <!-- 会话级 QA 链式问答面板 -->
    <QaModal :session-id="qaModalSessionId" @close="qaModalSessionId = null" />
    <!-- 失焦态 Ctrl-F 悬浮搜索栏 -->
    <ChatSearchBar
      :open="chatSearchOpen"
      :focus-trigger="chatSearchFocusSeq"
      :initial-query="chatSearchInitialQuery"
      @close="chatSearchOpen = false"
    />
  </div>
</template>
