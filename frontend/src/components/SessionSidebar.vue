<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { Bell, BellOff, Check, ChevronDown, ChevronLeft, ChevronRight, Copy, FolderTree, Pencil, Pin, PinOff, Power, RefreshCw, Trash2, Volume2, X } from 'lucide-vue-next'
import { useRemoteStore } from '../stores/remoteStore'
import type { SessionRuntimeView } from '../types'

const AUTO_HIDE_MS = 10000

const props = withDefaults(defineProps<{ maxExtraSplits?: number; showTopbarTrigger?: boolean; projectManagerOpen?: boolean }>(), {
  maxExtraSplits: 0,
  showTopbarTrigger: false,
  projectManagerOpen: false,
})
const emit = defineEmits<{ 'reveal-topbar': []; 'toggle-project-manager': [] }>()
const store = useRemoteStore()
const editingCid = ref<string | null>(null)
const editingTitle = ref('')
const editInputRef = ref<HTMLInputElement | null>(null)
const confirmingDeleteCid = ref<string | null>(null)
const actionsVisible = ref(false)
const draggingCid = ref<string | null>(null)
const dragOverCid = ref<string | null>(null)
const copiedCid = ref<string | null>(null)
let hideTimer: number | undefined
let copiedTimer: number | undefined

async function copySessionId(cid: string) {
  let ok = false
  if (navigator.clipboard?.writeText) {
    try {
      await navigator.clipboard.writeText(cid)
      ok = true
    } catch {
      // 局域网 HTTP 非安全上下文回退 execCommand
    }
  }
  if (!ok) {
    const el = document.createElement('textarea')
    el.value = cid
    el.setAttribute('readonly', '')
    el.style.position = 'fixed'
    el.style.opacity = '0'
    document.body.appendChild(el)
    el.select()
    try {
      ok = document.execCommand('copy')
    } catch {
      ok = false
    } finally {
      document.body.removeChild(el)
    }
  }
  if (ok) {
    copiedCid.value = cid
    window.clearTimeout(copiedTimer)
    copiedTimer = window.setTimeout(() => {
      if (copiedCid.value === cid) copiedCid.value = null
    }, 1500)
  }
}

function onSessionDragStart(cid: string, event: DragEvent) {
  draggingCid.value = cid
  if (event.dataTransfer) {
    event.dataTransfer.effectAllowed = 'move'
    event.dataTransfer.setData('text/plain', cid)
  }
}

function onSessionDragOver(cid: string) {
  if (!draggingCid.value || draggingCid.value === cid) return
  dragOverCid.value = cid
}

function onSessionDrop(targetSid: string) {
  const srcSid = draggingCid.value
  draggingCid.value = null
  dragOverCid.value = null
  if (!srcSid || srcSid === targetSid) return
  const ids = orderedSessions.value.map(s => s.session_id)
  const fromIdx = ids.indexOf(srcSid)
  const toIdx = ids.indexOf(targetSid)
  if (fromIdx < 0 || toIdx < 0) return
  ids.splice(fromIdx, 1)
  ids.splice(toIdx, 0, srcSid)
  void store.reorderSessions(ids)
}

function onSessionDragLeave(cid: string) {
  if (dragOverCid.value === cid) dragOverCid.value = null
}

function onSessionDragEnd() {
  draggingCid.value = null
  dragOverCid.value = null
}
let isHoveringActions = false

const selectedSession = computed(() =>
  store.sessions.find(session => session.session_id === store.selectedSessionId),
)
const pendingIds = computed(() => new Set(store.pendingApprovals.map(item => item.session_id)))
const orderedSessions = computed(() => store.orderedSessions)
const activePill = 'border-indigo-200 bg-indigo-100 font-semibold text-indigo-700'
const inactivePill = 'border-transparent bg-slate-100/90 text-slate-700 hover:bg-slate-200/70'

function isSessionPlaying(_sid: string): boolean {
  return false
}

function clearHideTimer() {
  window.clearTimeout(hideTimer)
  hideTimer = undefined
}

function scheduleAutoHide() {
  clearHideTimer()
  if (isHoveringActions || editingCid.value !== null || confirmingDeleteCid.value !== null) return
  hideTimer = window.setTimeout(() => {
    if (!isHoveringActions && editingCid.value === null && confirmingDeleteCid.value === null) {
      actionsVisible.value = false
    }
  }, AUTO_HIDE_MS)
}

watch(actionsVisible, visible => {
  if (!visible) isHoveringActions = false
})

function handleSessionClick(sid: string) {
  if (pendingIds.value.has(sid)) {
    void store.reopenApprovalModal(sid)
    return
  }
  if (store.selectedSessionId === sid) {
    actionsVisible.value = !actionsVisible.value
    if (actionsVisible.value) scheduleAutoHide()
    else clearHideTimer()
    return
  }
  void store.selectSession(sid)
  actionsVisible.value = true
  scheduleAutoHide()
}

function handleActionsMouseEnter() {
  isHoveringActions = true
  clearHideTimer()
}

function handleActionsMouseLeave() {
  isHoveringActions = false
  if (actionsVisible.value) scheduleAutoHide()
}

watch(() => store.selectedSessionId, () => {
  cancelRename()
  confirmingDeleteCid.value = null
})

watch(selectedSession, session => {
  if (!session) {
    actionsVisible.value = false
    clearHideTimer()
  }
})

const scrollContainer = ref<HTMLDivElement | null>(null)
const pillRow = ref<HTMLDivElement | null>(null)
const moreLeft = ref(false)
const moreRight = ref(false)
let observer: ResizeObserver | undefined

function updateOverflow() {
  const el = scrollContainer.value
  if (!el) return
  moreLeft.value = el.scrollLeft > 1
  moreRight.value = el.scrollWidth - el.clientWidth - el.scrollLeft > 1
}

function scrollPills(direction: number) {
  const el = scrollContainer.value
  if (el) el.scrollBy({ left: direction * el.clientWidth * 0.8, behavior: 'smooth' })
}

watch(() => orderedSessions.value.filter(session => pendingIds.value.has(session.session_id))
  .map(session => session.session_id), (ids, previous) => {
  if (ids.some(id => !previous.includes(id)) && scrollContainer.value) {
    scrollContainer.value.scrollLeft = 0
  }
}, { flush: 'post' })

onMounted(() => {
  observer = new ResizeObserver(updateOverflow)
  if (scrollContainer.value) observer.observe(scrollContainer.value)
  if (pillRow.value) observer.observe(pillRow.value)
  updateOverflow()
})

onBeforeUnmount(() => {
  observer?.disconnect()
  clearHideTimer()
})

function onWheel(e: WheelEvent) {
  if (Math.abs(e.deltaY) > Math.abs(e.deltaX)) {
    const el = e.currentTarget as HTMLElement
    el.scrollLeft += e.deltaY
    e.preventDefault()
  }
}

function sessionProject(session: SessionRuntimeView): string {
  const matched = store.projects.find(item => item.cwd && item.cwd === session.cwd)
  return matched
    ? (matched.is_default || matched.id === '~' ? '~' : matched.name)
    : (session.cwd.split('/').filter(Boolean).pop() || '')
}

function sessionTitle(session: SessionRuntimeView): string {
  return session.title?.trim() || '新会话'
}

function sessionName(session: SessionRuntimeView) {
  const p = sessionProject(session)
  const t = sessionTitle(session)
  return p ? `${p} · ${t}` : t
}

async function startRename(session: SessionRuntimeView) {
  confirmingDeleteCid.value = null
  clearHideTimer()
  editingCid.value = session.session_id
  editingTitle.value = session.title || ''
  await nextTick()
  editInputRef.value?.focus()
  editInputRef.value?.select()
}

function cancelRename() {
  editingCid.value = null
  editingTitle.value = ''
  if (actionsVisible.value) scheduleAutoHide()
}

async function submitRename(sid: string) {
  const nextTitle = editingTitle.value.trim()
  editingCid.value = null
  editingTitle.value = ''
  if (nextTitle) {
    await store.renameSession(sid, nextTitle)
  }
  if (actionsVisible.value) scheduleAutoHide()
}

function requestDelete(sid: string) {
  cancelRename()
  confirmingDeleteCid.value = confirmingDeleteCid.value === sid ? null : sid
  if (confirmingDeleteCid.value !== null) clearHideTimer()
  else if (actionsVisible.value) scheduleAutoHide()
}

async function confirmDelete(sid: string) {
  confirmingDeleteCid.value = null
  actionsVisible.value = false
  clearHideTimer()
  await store.closeSession(sid)
}
const visibleSessions = computed(() => {
  if (!props.maxExtraSplits || !store.splitSessionIds.length) return orderedSessions.value
  const activeSplits = new Set(store.splitSessionIds.slice(0, props.maxExtraSplits))
  return orderedSessions.value.filter(s => !activeSplits.has(s.session_id))
})
const actionSessionId = ref<string | null>(null)
const actionSession = computed(() => {
  const sid = actionSessionId.value ?? store.selectedSessionId
  return sid ? orderedSessions.value.find(s => s.session_id === sid) ?? selectedSession.value : selectedSession.value
})
const isActionSessionSplit = computed(() =>
  Boolean(actionSession.value && store.activeSplitIds.includes(actionSession.value.session_id)),
)
function handleSplitSessionClick(sid: string) {
  if (actionsVisible.value && actionSessionId.value === sid) {
    actionsVisible.value = false
    clearHideTimer()
    return
  }
  actionSessionId.value = sid
  actionsVisible.value = true
  scheduleAutoHide()
}
const splitSessions = computed(() => {
  if (!props.maxExtraSplits || !store.splitSessionIds.length) return []
  const byId = new Map(orderedSessions.value.map(s => [s.session_id, s]))
  return store.splitSessionIds
    .slice(0, props.maxExtraSplits)
    .map(id => byId.get(id))
    .filter((s): s is SessionRuntimeView => Boolean(s))
})
const canPinSelectedToSplit = computed(() => {
  if (!props.maxExtraSplits || !selectedSession.value) return false
  const activeSplits = store.splitSessionIds.slice(0, props.maxExtraSplits)
  if (activeSplits.length >= props.maxExtraSplits) return false
  if (activeSplits.includes(selectedSession.value.session_id)) return false
  return visibleSessions.value.length > 1
})
</script>

<template>
  <section aria-label="会话导航" class="border-b border-slate-200/80 bg-white/95">
    <div class="flex items-center gap-1 pl-2 pr-2">
      <button
        type="button"
        data-testid="toggle-project-manager-btn"
        title="项目管理"
        aria-label="项目管理"
        :aria-expanded="props.projectManagerOpen"
        class="grid size-7 shrink-0 place-items-center rounded-full border transition"
        :class="
          props.projectManagerOpen
            ? 'border-indigo-400 bg-indigo-50 text-indigo-700'
            : 'border-slate-200/80 text-slate-600 hover:bg-slate-100 hover:text-indigo-600'
        "
        @click="emit('toggle-project-manager')"
      >
        <FolderTree :size="14" aria-hidden="true" />
      </button>
      <div class="relative min-w-0 flex-1">
        <div ref="scrollContainer" class="session-pills overflow-x-auto" @scroll.passive="updateOverflow" @wheel="onWheel">
          <div ref="pillRow" class="flex w-max items-center gap-1.5 px-2 py-1 sm:px-3">
            <button
              v-for="session in visibleSessions"
              :key="session.session_id"
              type="button"
              draggable="true"
              class="flex shrink-0 cursor-grab items-center gap-1.5 whitespace-nowrap rounded-full border px-2.5 py-0.5 text-xs transition active:cursor-grabbing"
              :class="[
                pendingIds.has(session.session_id)
                  ? ['ring-2 ring-amber-400 border-amber-400 bg-amber-50 text-amber-900', { 'font-bold underline': store.selectedSessionId === session.session_id }]
                  : store.selectedSessionId === session.session_id ? activePill : inactivePill,
                draggingCid === session.session_id ? 'opacity-45' : '',
                dragOverCid === session.session_id ? 'ring-2 ring-indigo-500' : '',
              ]"
              :aria-current="store.selectedSessionId === session.session_id"
              :title="sessionName(session)"
              @click="actionSessionId = session.session_id; handleSessionClick(session.session_id)"
              @contextmenu.prevent="actionSessionId = session.session_id; handleSessionClick(session.session_id)"
              @dragstart="onSessionDragStart(session.session_id, $event)"
              @dragover.prevent="onSessionDragOver(session.session_id)"
              @dragleave="onSessionDragLeave(session.session_id)"
              @drop.prevent="onSessionDrop(session.session_id)"
              @dragend="onSessionDragEnd"
            >
              <span v-if="pendingIds.has(session.session_id)" role="img" aria-label="待审批" title="待审批"
                class="size-2 shrink-0 rounded-full bg-amber-600 motion-safe:animate-pulse" />
              <Pin v-if="session.pinned" :size="11" aria-label="已固定" title="已固定" class="shrink-0 text-indigo-500" />
              <span
                class="size-1.5 shrink-0 rounded-full"
                :title="
                  session.run_state === 'running'
                    ? '运行中'
                    : session.run_state === 'waiting_approval'
                      ? '等待权限审批'
                      : session.run_state === 'faulted'
                        ? '未连接'
                        : session.run_state === 'initializing' || session.run_state === 'closing'
                          ? '状态切换中'
                          : '就绪'
                "
                :class="
                  session.run_state === 'running'
                    ? 'bg-blue-500 motion-safe:animate-pulse'
                    : session.run_state === 'waiting_approval'
                      ? 'bg-amber-500 motion-safe:animate-pulse'
                      : session.run_state === 'faulted'
                        ? 'bg-red-500'
                        : session.run_state === 'initializing' || session.run_state === 'closing'
                          ? 'bg-amber-500 motion-safe:animate-pulse'
                          : 'bg-emerald-500'
                "
              />
              <span
                v-if="sessionProject(session)"
                class="max-w-24 shrink-0 truncate rounded bg-slate-500/15 px-1.5 py-0.5 text-[10px] font-medium leading-none opacity-85"
              >{{ sessionProject(session) }}</span>
              <span class="max-w-48 truncate">{{ sessionTitle(session) }}</span>
              <span
                v-if="session.sandbox"
                data-testid="session-sandbox-badge"
                title="沙箱隔离模式（--sandbox）"
                class="rounded bg-sky-100 px-1 py-0.5 text-[10px] font-medium leading-none text-sky-700"
              >沙盒</span>
              <span
                v-if="session.skip_permissions"
                data-testid="session-skip-perms-badge"
                title="跳过权限审批模式（--dangerously-skip-permissions）"
                class="rounded bg-red-100 px-1 py-0.5 text-[10px] font-medium leading-none text-red-700"
              >无审批</span>
              <Volume2
                v-if="isSessionPlaying(session.session_id)"
                :size="13"
                aria-label="正在播放"
                class="shrink-0"
                :class="store.isPaused ? 'text-amber-600' : 'text-indigo-600 motion-safe:animate-pulse'"
              />
              <span
                v-if="store.turnsForSession(session.session_id).length"
                class="rounded-full bg-white/80 px-1.5 text-[11px] tabular-nums"
                :aria-label="`${store.turnsForSession(session.session_id).length} 条轮次`"
              >
                {{ store.turnsForSession(session.session_id).length }}
              </span>
            </button>
            <span v-if="!store.sessions.length" class="px-1 text-xs text-slate-500">暂无会话</span>
          </div>
        </div>
        <div v-if="moreLeft" class="pointer-events-none absolute inset-y-0 left-0 flex w-10 items-center bg-linear-to-r from-white via-white/90 to-transparent">
          <button type="button" aria-label="向左查看更多会话" class="pointer-events-auto grid size-6 place-items-center rounded-full bg-white text-indigo-700 shadow" @click="scrollPills(-1)">
            <ChevronLeft :size="16" />
          </button>
        </div>
        <div v-if="moreRight" class="pointer-events-none absolute inset-y-0 right-0 flex w-10 items-center justify-end bg-linear-to-l from-white via-white/90 to-transparent">
          <button type="button" aria-label="向右查看更多会话" class="pointer-events-auto grid size-6 place-items-center rounded-full bg-white text-indigo-700 shadow" @click="scrollPills(1)">
            <ChevronRight :size="16" />
          </button>
        </div>
      </div>
      <!-- 右侧分屏标签区：左侧带竖线分隔，与普通标签风格和功能完全一致 -->
      <div
        v-if="splitSessions.length"
        aria-label="分屏会话"
        class="flex shrink-0 items-center gap-1.5 border-l border-slate-200/90 pl-2 py-1"
      >
        <button
          v-for="session in splitSessions"
          :key="session.session_id"
          type="button"
          class="flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded-full border px-2.5 py-0.5 text-xs transition"
          :class="
            pendingIds.has(session.session_id)
              ? 'ring-2 ring-amber-400 border-amber-400 bg-amber-50 text-amber-900'
              : actionsVisible && actionSession?.session_id === session.session_id
                ? activePill
                : inactivePill
          "
          :title="sessionName(session)"
          @click="handleSplitSessionClick(session.session_id)"
          @contextmenu.prevent="handleSplitSessionClick(session.session_id)"
        >
          <span
            v-if="pendingIds.has(session.session_id)"
            role="img"
            aria-label="待审批"
            title="待审批"
            class="size-2 shrink-0 rounded-full bg-amber-600 motion-safe:animate-pulse"
          />
          <span
            class="size-1.5 shrink-0 rounded-full"
            :class="
              session.run_state === 'running'
                ? 'bg-blue-500 motion-safe:animate-pulse'
                : session.run_state === 'waiting_approval'
                  ? 'bg-amber-500 motion-safe:animate-pulse'
                  : session.run_state === 'faulted'
                    ? 'bg-red-500'
                    : 'bg-emerald-500'
            "
          />
          <span
            v-if="sessionProject(session)"
            class="max-w-24 shrink-0 truncate rounded bg-slate-500/15 px-1.5 py-0.5 text-[10px] font-medium leading-none opacity-85"
          >{{ sessionProject(session) }}</span>
          <span class="max-w-40 truncate">{{ sessionTitle(session) }}</span>
          <span
            v-if="store.turnsForSession(session.session_id).length"
            class="rounded-full bg-white/80 px-1.5 text-[11px] tabular-nums"
          >
            {{ store.turnsForSession(session.session_id).length }}
          </span>
        </button>
      </div>
      <button
        v-if="props.showTopbarTrigger"
        type="button"
        title="唤出顶部工具栏"
        aria-label="唤出顶部工具栏"
        class="grid size-6 shrink-0 place-items-center rounded-full bg-slate-100 text-slate-600 transition hover:bg-indigo-100 hover:text-indigo-700"
        @click="emit('reveal-topbar')"
      >
        <ChevronDown :size="15" :stroke-width="2.25" aria-hidden="true" />
      </button>
    </div>

    <div
      v-if="actionsVisible && actionSession"
      class="flex flex-wrap items-center gap-2 border-t border-slate-100 bg-slate-50/90 px-2.5 py-1 text-xs text-slate-600 transition-opacity sm:px-3"
      :class="
        store.isSessionUndoing(actionSession.session_id) || store.isSessionRestarting(actionSession.session_id)
          ? 'pointer-events-none opacity-45'
          : ''
      "
      @mouseenter="handleActionsMouseEnter"
      @mouseleave="handleActionsMouseLeave"
      @pointerdown.passive="scheduleAutoHide()"
    >
      <label v-if="store.ttsEnabled" class="inline-flex cursor-pointer items-center gap-1">
        <input
          type="checkbox"
          class="size-3.5 accent-indigo-600"
          :checked="store.getSessionAutoPlay(actionSession.session_id)"
          @change="store.toggleSessionAutoPlay(actionSession.session_id, ($event.target as HTMLInputElement).checked)"
        />
        自动播放
      </label>
      <button
        type="button"
        class="inline-flex items-center gap-1 rounded-md px-1.5 py-0.5 font-medium"
        :class="actionSession.approval_sound ? 'bg-indigo-100 text-indigo-700' : 'bg-slate-100 text-slate-600'"
        :aria-pressed="actionSession.approval_sound"
        @click="store.toggleSessionApprovalSound(actionSession.session_id, !actionSession.approval_sound)"
      >
        <component :is="actionSession.approval_sound ? Bell : BellOff" :size="12" aria-hidden="true" />
        审批提示音
      </button>
      <button
        type="button"
        :disabled="isActionSessionSplit"
        :title="isActionSessionSplit ? '分屏会话不可固定标签' : undefined"
        class="inline-flex items-center gap-1 rounded-md px-1.5 py-0.5 font-medium disabled:cursor-not-allowed disabled:opacity-45"
        :class="actionSession.pinned && !isActionSessionSplit ? 'bg-indigo-100 text-indigo-700' : 'bg-slate-100 text-slate-600'"
        :aria-pressed="Boolean(actionSession.pinned)"
        @click="!isActionSessionSplit && store.toggleSessionPin(actionSession.session_id, !actionSession.pinned)"
      >
        <component :is="actionSession.pinned ? PinOff : Pin" :size="12" aria-hidden="true" />
        {{ actionSession.pinned ? '取消固定' : '固定标签' }}
      </button>
      <button
        type="button"
        data-testid="copy-session-id-btn"
        class="inline-flex items-center gap-1 rounded-md px-1.5 py-0.5 font-medium transition"
        :class="copiedCid === actionSession.session_id ? 'bg-emerald-100 text-emerald-700' : 'bg-slate-100 text-slate-600 hover:bg-indigo-100 hover:text-indigo-700'"
        :title="`复制会话 ID：${actionSession.session_id}`"
        aria-label="复制会话 ID"
        @click="copySessionId(actionSession.session_id)"
      >
        <component :is="copiedCid === actionSession.session_id ? Check : Copy" :size="12" aria-hidden="true" />
        {{ copiedCid === actionSession.session_id ? '已复制' : '复制 ID' }}
      </button>
      <button
        v-if="isActionSessionSplit"
        type="button"
        class="inline-flex items-center gap-1 rounded-md bg-slate-100 px-1.5 py-0.5 font-medium text-slate-600 hover:bg-indigo-100 hover:text-indigo-700"
        @click="store.unpinFromSplit(actionSession.session_id); actionsVisible = false"
      >
        移出分屏
      </button>
      <button
        v-else-if="canPinSelectedToSplit"
        type="button"
        class="inline-flex items-center gap-1 rounded-md px-1.5 py-0.5 font-medium text-slate-600 hover:bg-indigo-100 hover:text-indigo-700"
        title="将此会话移入右侧并排分屏固定显示"
        @click="store.pinToSplit(actionSession.session_id, props.maxExtraSplits)"
      >
        移入分屏
      </button>
      <div v-if="editingCid === actionSession.session_id" class="flex items-center gap-1">
        <input
          ref="editInputRef"
          v-model="editingTitle"
          type="text"
          maxlength="80"
          aria-label="输入新的会话名称"
          placeholder="输入会话名称"
          class="min-w-0 flex-1 rounded-md border border-indigo-300 bg-white px-2 py-0.5 text-xs text-slate-800 focus:border-indigo-500 focus:outline-none"
          @keydown.enter="($event as KeyboardEvent).isComposing || ($event.preventDefault(), submitRename(actionSession.session_id))"
          @keydown.esc.prevent="cancelRename()"
        />
        <button
          type="button"
          title="保存名称"
          aria-label="保存名称"
          class="grid size-6 shrink-0 place-items-center rounded-md bg-indigo-600 text-white hover:bg-indigo-700"
          @click="submitRename(actionSession.session_id)"
        >
          <Check :size="13" aria-hidden="true" />
        </button>
        <button
          type="button"
          title="取消重命名"
          aria-label="取消重命名"
          class="grid size-6 shrink-0 place-items-center rounded-md text-slate-500 hover:bg-slate-100"
          @click="cancelRename()"
        >
          <X :size="13" aria-hidden="true" />
        </button>
      </div>
      <div v-else class="flex shrink-0 items-center gap-0.5">
        <button
          type="button"
          :disabled="actionSession.run_state === 'faulted' || actionSession.run_state === 'closing' || store.isSessionUndoing(actionSession.session_id)"
          :title="actionSession.run_state === 'faulted' ? '会话未连接' : '停止会话（释放进程并保留标签）'"
          aria-label="停止会话"
          class="grid size-6 place-items-center rounded-md text-slate-500 hover:bg-amber-50 hover:text-amber-600 disabled:cursor-not-allowed disabled:opacity-40"
          @click="store.stopSession(actionSession.session_id)"
        >
          <Power :size="12" aria-hidden="true" />
        </button>
        <button
          type="button"
          :disabled="actionSession.run_state === 'faulted' || actionSession.run_state === 'closing' || store.isSessionUndoing(actionSession.session_id)"
          :title="actionSession.run_state === 'faulted' ? '会话未连接，暂不可重命名' : '重命名会话'"
          aria-label="重命名会话"
          class="grid size-6 place-items-center rounded-md text-slate-500 hover:bg-slate-100 hover:text-indigo-600 disabled:cursor-not-allowed disabled:opacity-40"
          @click="startRename(actionSession)"
        >
          <Pencil :size="12" aria-hidden="true" />
        </button>
        <button
          type="button"
          :disabled="actionSession.run_state === 'faulted' || actionSession.run_state === 'closing' || store.isSessionUndoing(actionSession.session_id)"
          :title="actionSession.run_state === 'faulted' ? '会话未连接，暂不可刷新' : '刷新会话状态'"
          aria-label="刷新会话状态"
          class="grid size-6 place-items-center rounded-md text-slate-500 hover:bg-slate-100 hover:text-indigo-600 disabled:cursor-not-allowed disabled:opacity-40"
          @click="store.refreshSessions()"
        >
          <RefreshCw :size="12" aria-hidden="true" />
        </button>
        <button
          type="button"
          title="关闭会话"
          aria-label="关闭会话"
          class="grid size-6 place-items-center rounded-md text-slate-500 hover:bg-red-50 hover:text-red-600"
          @click="requestDelete(actionSession.session_id)"
        >
          <Trash2 :size="12" aria-hidden="true" />
        </button>
      </div>
      <div
        v-if="confirmingDeleteCid === actionSession.session_id"
        class="flex items-center justify-between gap-2 rounded-lg border border-red-200 bg-red-50 px-2 py-1 text-xs text-red-700"
      >
        <span>关闭会话并从列表移除？</span>
        <div class="flex items-center gap-1">
          <button
            type="button"
            class="rounded px-1.5 py-0.5 text-slate-600 hover:bg-white"
            @click="confirmingDeleteCid = null; scheduleAutoHide()"
          >
            取消
          </button>
          <button
            type="button"
            class="rounded bg-red-600 px-2 py-0.5 font-medium text-white hover:bg-red-700"
            @click="confirmDelete(actionSession.session_id)"
          >
            关闭
          </button>
        </div>
      </div>
    </div>
  </section>
</template>

<style scoped>
.session-pills {
  scrollbar-width: none;
}

.session-pills::-webkit-scrollbar {
  display: none;
}
</style>
