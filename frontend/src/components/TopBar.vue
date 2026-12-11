<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import {
  AlertTriangle,
  Bell,
  BellOff,
  Check,
  ChevronDown,
  ChevronUp,
  Palette,
  Pause,
  Pin,
  PinOff,
  Play,
  Radio,
  RefreshCw,
  Settings,
  SkipBack,
  SkipForward,
  Volume2,
  VolumeX,
} from 'lucide-vue-next'
import { useRemoteStore } from '../stores/remoteStore'
import { currentTheme, setTheme, THEMES } from '../theme'

const voiceMenuOpen = ref(false)
const speedMenuOpen = ref(false)
function selectVoice(voice: string) {
  voiceMenuOpen.value = false
  void store.updateSettings({ voice })
}
function selectSpeed(speed: number) {
  speedMenuOpen.value = false
  void store.updateSettings({ speed })
}

const props = withDefaults(
  defineProps<{ mobileExpanded?: boolean; isDesktop?: boolean; desktopPinned?: boolean }>(),
  {
    mobileExpanded: false,
    desktopPinned: true,
  },
)
const emit = defineEmits<{
  'open-errors': []
  'open-settings': []
  'toggle-mobile-controls': []
  'controls-interact': []
  'toggle-desktop-pin': []
}>()
const store = useRemoteStore()
const speeds = Array.from({ length: 11 }, (_, index) => (10 + index) / 10)
const previousVolume = ref(store.volume || 1)
const volumeOpen = ref(false)
const volumeBoxRef = ref<HTMLElement | null>(null)
const themeOpen = ref(false)
const themeBoxRef = ref<HTMLElement | null>(null)
const androidExitMode = ref<string>(readAndroidExitMode())
const headerRef = ref<HTMLElement | null>(null)
const topRowRef = ref<HTMLElement | null>(null)
const leftGroupRef = ref<HTMLElement | null>(null)
const mobileActionsRef = ref<HTMLElement | null>(null)
const agyVersionRef = ref<HTMLElement | null>(null)
const showAgyVersion = ref(false)
let lastAgyBadgeWidth = 64
let headerResizeObserver: ResizeObserver | null = null

const agyVersionLabel = computed(() => {
  const raw = (store.agyVersion || '').trim()
  if (!raw) return ''
  return raw.startsWith('v') || raw.startsWith('V') ? raw : `v${raw}`
})

function updateAgyVersionVisibility() {
  if (!agyVersionLabel.value) {
    showAgyVersion.value = false
    return
  }
  const header = headerRef.value
  const topRow = topRowRef.value
  const leftGroup = leftGroupRef.value
  if (!header || !topRow || !leftGroup) return

  if (agyVersionRef.value && agyVersionRef.value.offsetWidth > 0) {
    lastAgyBadgeWidth = agyVersionRef.value.offsetWidth
  }
  const badgeReserve = lastAgyBadgeWidth + 10

  if (!props.isDesktop) {
    let leftBaseWidth = 0
    let leftCount = 0
    for (const child of Array.from(leftGroup.children) as HTMLElement[]) {
      if (child === agyVersionRef.value) continue
      leftBaseWidth += child.offsetWidth
      leftCount += 1
    }
    if (leftCount > 1) leftBaseWidth += (leftCount - 1) * 6
    const rightWidth = mobileActionsRef.value ? mobileActionsRef.value.offsetWidth + 8 : 0
    showAgyVersion.value = leftBaseWidth + badgeReserve + rightWidth <= topRow.clientWidth
    return
  }

  const cs = window.getComputedStyle(header)
  const padX = (parseFloat(cs.paddingLeft) || 0) + (parseFloat(cs.paddingRight) || 0)
  const available = header.clientWidth - padX
  const currentBadgeW = agyVersionRef.value ? agyVersionRef.value.offsetWidth + 6 : 0
  let totalChildrenWidth = 0
  let visibleChildren = 0
  for (const child of Array.from(header.children) as HTMLElement[]) {
    if (child.offsetWidth <= 0) continue
    totalChildrenWidth += child.offsetWidth
    visibleChildren += 1
  }
  if (visibleChildren > 1) totalChildrenWidth += (visibleChildren - 1) * 8
  const baseNeeded = totalChildrenWidth - currentBadgeW
  showAgyVersion.value = baseNeeded + badgeReserve <= available
}

function readAndroidExitMode(): string {
  if (typeof window === 'undefined') return ''
  try {
    return window.AgyAndroidUI?.getExitMode?.() || ''
  } catch {
    return ''
  }
}

function handleAndroidUiModeEvent(event: Event) {
  const detail = (event as CustomEvent<{ mode?: string }>).detail
  androidExitMode.value = detail?.mode || readAndroidExitMode()
}

function exitAndroidMode() {
  try {
    window.AgyAndroidUI?.exitMode?.()
  } catch {
    // ignore
  }
}

const showPause = computed(() => store.isPlaying)

const statusLabel = computed(() => {
  if (!store.ttsEnabled) return '已关闭'
  if (store.isSynthesizing) return '合成中'
  if (store.isPlaying) return '播放中'
  return '待命'
})

const ctrlBtnClass =
  'grid size-7 shrink-0 place-items-center rounded-full text-slate-600 transition hover:bg-slate-100 hover:text-indigo-700 disabled:pointer-events-none disabled:opacity-45'

function openErrors() {
  emit('open-errors')
}

function changeVolume(value: number) {
  if (store.volume > 0) previousVolume.value = store.volume
  store.setVolume(value)
  emit('controls-interact')
}

function toggleMute() {
  changeVolume(store.volume ? 0 : previousVolume.value)
}

function formatTime(seconds: number) {
  const total = Number.isFinite(seconds) ? Math.max(0, Math.floor(seconds)) : 0
  return `${Math.floor(total / 60)}:${String(total % 60).padStart(2, '0')}`
}

function handleDocumentClick(event: MouseEvent) {
  const target = event.target as Node
  if (volumeOpen.value && volumeBoxRef.value && !volumeBoxRef.value.contains(target)) {
    volumeOpen.value = false
  }
  if (themeOpen.value && themeBoxRef.value && !themeBoxRef.value.contains(target)) {
    themeOpen.value = false
  }
}

onMounted(() => {
  document.addEventListener('click', handleDocumentClick)
  window.addEventListener('agy:android-ui-mode', handleAndroidUiModeEvent)
  androidExitMode.value = readAndroidExitMode()
  if (typeof ResizeObserver !== 'undefined' && headerRef.value) {
    headerResizeObserver = new ResizeObserver(() => {
      updateAgyVersionVisibility()
    })
    headerResizeObserver.observe(headerRef.value)
  }
  void nextTick(updateAgyVersionVisibility)
})
onBeforeUnmount(() => {
  document.removeEventListener('click', handleDocumentClick)
  window.removeEventListener('agy:android-ui-mode', handleAndroidUiModeEvent)
  headerResizeObserver?.disconnect()
  headerResizeObserver = null
})

watch(
  () => [props.isDesktop, props.mobileExpanded, agyVersionLabel.value, store.usingSystemTTS, androidExitMode.value],
  () => {
    void nextTick(updateAgyVersionVisibility)
  },
)
</script>

<template>
  <div class="shrink-0">
    <div
      v-if="store.isServiceDraining"
      role="status"
      class="flex w-full items-center justify-center gap-2 border-b border-amber-200 bg-amber-50 px-3 py-1.5 text-xs font-medium text-amber-900"
    >
      <AlertTriangle class="size-3.5 shrink-0 text-amber-600" />
      <span>服务正在优雅退出，等待活跃任务完成…（暂不可新建会话或发送新任务）</span>
    </div>
    <header
      ref="headerRef"
      class="app-topbar flex flex-col justify-center border-b border-slate-200/80 bg-white px-2.5 py-1.5 text-slate-700 sm:px-3.5 lg:flex-row lg:flex-nowrap lg:items-center lg:justify-between lg:gap-2"
      @pointerdown.passive="emit('controls-interact')"
    >
    <!-- 左：品牌、在线状态与移动端收起态快捷控件 -->
    <div ref="topRowRef" class="flex w-full shrink-0 items-center justify-between gap-2 lg:w-auto">
      <div ref="leftGroupRef" class="flex min-w-0 items-center gap-1.5">
        <div class="flex shrink-0 items-center gap-1.5">
          <button
            v-if="androidExitMode === 'fullscreen' || androidExitMode === 'bubble'"
            type="button"
            :aria-label="androidExitMode === 'bubble' ? '关闭气泡' : '退出全屏'"
            :title="androidExitMode === 'bubble' ? '关闭气泡' : '退出全屏'"
            class="grid size-8 shrink-0 place-items-center rounded-full bg-transparent text-current transition hover:bg-slate-100"
            @click="exitAndroidMode"
          >
            <svg viewBox="0 0 24 24" class="size-6" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
              <path d="M19 12H5" />
              <path d="M12 19l-7-7 7-7" />
            </svg>
          </button>
          <img
            v-else
            src="/logo-transparent.svg"
            alt="AgyRemote"
            class="size-7 shrink-0 object-contain"
          />
          <h1 class="text-sm font-semibold tracking-tight text-slate-900 sm:text-base">agy-remote</h1>
        </div>
        <button
          v-if="store.wsReconnectExhausted && !store.wsConnected"
          type="button"
          data-testid="ws-manual-reconnect-btn"
          title="连接已断开，点击重新连接"
          class="inline-flex shrink-0 items-center gap-1 rounded-full bg-amber-50 px-2 py-0.5 text-xs text-amber-700 ring-1 ring-amber-300 transition hover:bg-amber-100"
          @click="store.manualReconnectWs()"
        >
          <span class="size-1.5 rounded-full bg-amber-500" />
          重连
        </button>
        <span
          v-else
          :title="store.wsConnected ? 'WebSocket 在线' : 'WebSocket 离线，自动重连中'"
          class="inline-flex shrink-0 items-center gap-1 rounded-full bg-slate-50 px-2 py-0.5 text-xs"
        >
          <span class="size-1.5 rounded-full" :class="store.wsConnected ? 'bg-emerald-500' : 'bg-slate-400'" />
          WS
        </span>
        <div class="inline-flex shrink-0 items-center gap-1">
          <button
            type="button"
            :disabled="store.usingSystemTTS ? !store.ttsEnabled : !store.pcTtsSwitch"
            :title="
              store.usingSystemTTS
                ? '刷新手机系统 TTS 音色'
                : store.pcTtsConnState === 'connecting'
                  ? '正在连接本地 TTS 服务…'
                  : store.pcTtsConnState === 'connected'
                    ? '本地 TTS 已连接（点击刷新）'
                    : store.pcTtsConnState === 'error'
                      ? '本地 TTS 无法连接（5 秒未连通已自动关闭）'
                      : '本地 TTS 已关闭'
            "
            class="inline-flex shrink-0 items-center gap-1 rounded-full bg-slate-50 px-2 py-0.5 text-xs transition hover:bg-slate-100 disabled:cursor-not-allowed disabled:opacity-70 disabled:hover:bg-slate-50"
            @click="store.refreshTTS()"
          >
            <span
              class="size-1.5 rounded-full"
              :class="
                store.usingSystemTTS
                  ? (store.ttsEnabled && store.ttsStatus?.online ? 'bg-emerald-500' : 'bg-slate-400')
                  : store.pcTtsConnState === 'connected'
                    ? 'bg-emerald-500'
                    : store.pcTtsConnState === 'connecting'
                      ? 'bg-emerald-500 motion-safe:animate-pulse'
                      : store.pcTtsConnState === 'error'
                        ? 'bg-red-500'
                        : 'bg-slate-400'
              "
            />
            {{ store.usingSystemTTS ? '系统 TTS' : 'TTS' }}
            <RefreshCw :size="11" aria-hidden="true" />
          </button>
          <button
            v-if="!store.usingSystemTTS"
            type="button"
            role="switch"
            :aria-checked="store.pcTtsSwitch"
            :title="store.pcTtsSwitch ? '关闭本地 TTS' : '开启本地 TTS（5 秒内未连上自动关闭）'"
            class="relative inline-flex h-4 w-7 shrink-0 items-center rounded-full transition-colors"
            :class="store.pcTtsSwitch ? 'bg-emerald-500' : 'bg-slate-300'"
            @click="store.togglePcTts()"
          >
            <span
              class="inline-block size-3 transform rounded-full bg-white shadow-xs transition-transform"
              :class="store.pcTtsSwitch ? 'translate-x-3.5' : 'translate-x-0.5'"
            />
          </button>
        </div>
        <span
          v-if="agyVersionLabel && showAgyVersion"
          ref="agyVersionRef"
          :title="`本机 agy CLI 版本：${agyVersionLabel}`"
          class="inline-flex shrink-0 items-center whitespace-nowrap rounded-full bg-slate-50 px-2 py-0.5 font-mono text-[11px] text-slate-500"
        >
          {{ agyVersionLabel }}
        </span>
      </div>

      <!-- 手机/中屏快捷播放 + 控制栏展开/收起按钮 -->
      <div v-if="!props.isDesktop" ref="mobileActionsRef" class="flex shrink-0 items-center gap-1 lg:hidden">
        <button
          v-if="!props.mobileExpanded"
          type="button"
          :disabled="!store.ttsEnabled"
          :aria-label="showPause ? '暂停' : '播放'"
          :title="!store.ttsEnabled ? '请先开启 TTS' : showPause ? '暂停' : '播放'"
          class="grid size-7 place-items-center rounded-full bg-indigo-600 text-white hover:bg-indigo-700 disabled:cursor-not-allowed disabled:bg-slate-300"
          @click="store.togglePlayPause()"
        >
          <component :is="showPause ? Pause : Play" :size="13" fill="currentColor" />
        </button>
        <button
          type="button"
          :aria-expanded="props.mobileExpanded"
          :aria-label="props.mobileExpanded ? '收起控制栏' : '展开控制栏'"
          :title="props.mobileExpanded ? '收起控制栏' : '展开控制栏'"
          class="inline-flex h-7 items-center gap-0.5 rounded-full border border-slate-200/80 bg-slate-50 px-2 text-xs text-slate-600 hover:bg-slate-100"
          @click="emit('toggle-mobile-controls')"
        >
          <component :is="props.mobileExpanded ? ChevronUp : ChevronDown" :size="14" aria-hidden="true" />
        </button>
      </div>
    </div>

    <!-- 中 + 右：手机端分两行铺满、中屏单行自适应、桌面端三栏单行平铺 -->
    <div
      :class="
        props.isDesktop
          ? 'contents'
          : props.mobileExpanded
            ? 'flex w-full flex-col gap-1.5 pt-1.5 md:flex-row md:items-center md:justify-between md:gap-2'
            : 'hidden'
      "
    >
      <!-- 中：单行集成式播控（未启用 TTS 时置灰禁用） -->
      <div
        aria-label="全局播控栏"
        :aria-disabled="!store.ttsEnabled"
        class="flex min-w-0 w-full flex-nowrap items-center gap-1 rounded-full border border-slate-200/80 bg-slate-50/80 px-2 py-1 sm:gap-1.5 md:flex-1 lg:max-w-md lg:flex-1"
        :class="{ 'opacity-50 grayscale': !store.ttsEnabled }"
      >
        <span
          role="status"
          class="inline-flex shrink-0 items-center gap-1 rounded-full px-1.5 py-0.5 text-xs font-medium sm:px-2"
          :class="
            !store.ttsEnabled
              ? 'bg-slate-100 text-slate-400'
              : store.isPlaying
                ? 'bg-indigo-100 text-indigo-700'
                : store.isPaused
                  ? 'bg-amber-100 text-amber-700'
                  : 'bg-white text-slate-600'
          "
        >
          <span
            class="size-1.5 rounded-full"
            :class="
              !store.ttsEnabled
                ? 'bg-slate-300'
                : store.isPlaying
                  ? 'bg-indigo-600'
                  : store.isPaused
                    ? 'bg-amber-500'
                    : 'bg-slate-400'
            "
          />
          <span class="whitespace-nowrap">{{ statusLabel }}</span>
        </span>

        <div class="flex shrink-0 items-center gap-0.5">
          <button
            type="button"
            role="switch"
            :disabled="!store.ttsEnabled"
            :aria-checked="store.ttsEnabled && store.localAutoPlay"
            :aria-label="store.localAutoPlay ? '关闭自动播放' : '开启自动播放'"
            :title="!store.ttsEnabled ? '请先开启 TTS' : store.localAutoPlay ? '自动播放已开启（点击切换手动播放）' : '手动播放模式（点击开启自动播放）'"
            class="inline-flex h-7 shrink-0 items-center gap-1 rounded-full px-1.5 text-xs font-medium transition sm:px-2 disabled:cursor-not-allowed"
            :class="
              store.ttsEnabled && store.localAutoPlay
                ? 'bg-indigo-100 text-indigo-700 hover:bg-indigo-200/80'
                : 'bg-slate-200/70 text-slate-500 hover:bg-slate-200 disabled:hover:bg-slate-200/70'
            "
            @click="store.toggleGlobalAutoPlay()"
          >
            <Radio :size="13" aria-hidden="true" />
            <span class="whitespace-nowrap">{{ store.ttsEnabled && store.localAutoPlay ? '自动' : '手动' }}</span>
          </button>
          <button
            type="button"
            :disabled="!store.canPlayPrev"
            aria-label="上一条"
            :title="store.ttsEnabled ? '上一条' : '请先开启 TTS'"
            :class="ctrlBtnClass"
            @click="store.playPrev()"
          >
            <SkipBack :size="14" />
          </button>
          <button
            type="button"
            :disabled="!store.ttsEnabled"
            :aria-label="showPause ? '暂停' : '播放'"
            :title="!store.ttsEnabled ? '请先开启 TTS' : showPause ? '暂停' : '播放'"
            class="grid size-7 shrink-0 place-items-center rounded-full bg-indigo-600 text-white hover:bg-indigo-700 disabled:cursor-not-allowed disabled:bg-slate-300"
            @click="store.togglePlayPause()"
          >
            <component :is="showPause ? Pause : Play" :size="14" fill="currentColor" />
          </button>
          <button
            type="button"
            :disabled="!store.canPlayNext"
            aria-label="下一条"
            :title="store.canPlayNext ? '下一条' : '已在末尾'"
            :class="ctrlBtnClass"
            @click="store.playNext()"
          >
            <SkipForward :size="14" />
          </button>
        </div>

        <div class="flex min-w-0 flex-1 items-center gap-1 text-[11px] text-slate-500 tabular-nums">
          <span class="hidden shrink-0 sm:inline">{{ formatTime(store.progress.currentTime) }}</span>
          <progress
            aria-label="当前段落进度"
            class="h-1.5 min-w-4 flex-1 overflow-hidden rounded-full accent-indigo-600"
            :max="store.progress.duration || 1"
            :value="store.ttsEnabled && store.progress.duration > 0 ? store.progress.currentTime : 0"
          />
          <span class="hidden shrink-0 sm:inline">{{ formatTime(store.progress.duration) }}</span>
        </div>

        <!-- 可展开音量滑块图标 -->
        <div ref="volumeBoxRef" class="relative shrink-0">
          <button
            type="button"
            :disabled="!store.ttsEnabled"
            aria-label="调节音量"
            :title="store.ttsEnabled ? '调节音量' : '请先开启 TTS'"
            :aria-expanded="volumeOpen"
            :class="ctrlBtnClass"
            @click.stop="if (store.ttsEnabled) { volumeOpen = !volumeOpen; emit('controls-interact') }"
          >
            <component :is="store.volume ? Volume2 : VolumeX" :size="15" />
          </button>
          <div
            v-if="store.ttsEnabled && volumeOpen"
            class="absolute right-0 top-full z-40 mt-2 flex items-center gap-2 rounded-xl border border-slate-200 bg-white px-3 py-2 shadow-lg"
            @click.stop
          >
            <button
              type="button"
              :aria-label="store.volume ? '静音' : '恢复音量'"
              :title="store.volume ? '静音' : '恢复音量'"
              class="grid size-7 shrink-0 place-items-center rounded-full text-slate-600 hover:bg-slate-100"
              @click="toggleMute"
            >
              <component :is="store.volume ? Volume2 : VolumeX" :size="15" />
            </button>
            <input
              type="range"
              min="0"
              max="1"
              step="0.01"
              aria-label="音量滑块"
              class="h-1.5 w-24 accent-indigo-600"
              :value="store.volume"
              @input="changeVolume(($event.target as HTMLInputElement).valueAsNumber)"
            />
            <span class="w-8 text-right text-xs text-slate-500 tabular-nums">{{ Math.round(store.volume * 100) }}%</span>
          </div>
        </div>

        <span
          v-if="store.errorMessage"
          role="alert"
          class="hidden max-w-28 truncate text-xs text-red-600 xl:inline"
          :title="store.errorMessage"
        >
          {{ store.errorMessage }}
        </span>
      </div>

      <!-- 右：音色、语速（未启用 TTS 时置灰禁用）、审批提示音、日志、设置 -->
      <div class="flex min-w-0 w-full flex-nowrap items-center justify-end gap-1 text-xs sm:gap-1.5 md:w-auto md:shrink-0">
        <div
          class="relative min-w-0 flex-1 md:flex-none"
          @keydown.esc.prevent="voiceMenuOpen = false"
          @focusout="(e: FocusEvent) => { if (!(e.currentTarget as HTMLElement).contains(e.relatedTarget as Node | null)) voiceMenuOpen = false }"
        >
          <button
            type="button"
            aria-label="音色"
            :aria-expanded="voiceMenuOpen"
            :disabled="!store.ttsEnabled"
            :title="store.ttsEnabled ? '选择播报音色' : '请先开启 TTS'"
            class="flex h-7 min-w-0 w-full items-center gap-1 rounded-full border border-slate-200/80 px-2.5 text-slate-500 transition hover:bg-slate-50 disabled:cursor-not-allowed disabled:opacity-50 md:w-auto"
            @click="speedMenuOpen = false; voiceMenuOpen = !voiceMenuOpen"
          >
            <span class="hidden shrink-0 xl:inline">音色</span>
            <span class="min-w-0 flex-1 truncate font-medium text-slate-800 md:max-w-24">{{ store.settings.voice || '系统默认' }}</span>
            <ChevronDown :size="12" class="shrink-0 opacity-70" aria-hidden="true" />
          </button>
          <div
            v-if="voiceMenuOpen && store.ttsEnabled"
            class="popup top-full right-0 mt-1.5 max-h-64 min-w-44 max-w-[70vw] overflow-y-auto z-50 !p-1.5"
          >
            <button
              type="button"
              class="flex w-full items-center justify-between gap-2 rounded-xl px-2.5 py-1.5 text-left text-xs transition hover:bg-slate-100"
              :class="!store.settings.voice ? 'bg-indigo-50/80 font-medium text-indigo-700' : 'text-slate-700'"
              @click="selectVoice('')"
            >
              <span class="truncate">系统默认</span>
              <Check v-if="!store.settings.voice" :size="12" class="shrink-0" />
            </button>
            <button
              v-for="voice in store.voices"
              :key="voice.name"
              type="button"
              class="flex w-full items-center justify-between gap-2 rounded-xl px-2.5 py-1.5 text-left text-xs transition hover:bg-slate-100"
              :class="store.settings.voice === voice.name ? 'bg-indigo-50/80 font-medium text-indigo-700' : 'text-slate-700'"
              @click="selectVoice(voice.name)"
            >
              <span class="truncate">{{ voice.name }}</span>
              <Check v-if="store.settings.voice === voice.name" :size="12" class="shrink-0" />
            </button>
          </div>
        </div>
        <div
          class="relative shrink-0"
          @keydown.esc.prevent="speedMenuOpen = false"
          @focusout="(e: FocusEvent) => { if (!(e.currentTarget as HTMLElement).contains(e.relatedTarget as Node | null)) speedMenuOpen = false }"
        >
          <button
            type="button"
            aria-label="语速"
            :aria-expanded="speedMenuOpen"
            :disabled="!store.ttsEnabled"
            :title="store.ttsEnabled ? '选择播报语速' : '请先开启 TTS'"
            class="flex h-7 items-center gap-1 rounded-full border border-slate-200/80 px-2.5 text-slate-500 transition hover:bg-slate-50 disabled:cursor-not-allowed disabled:opacity-50"
            @click="voiceMenuOpen = false; speedMenuOpen = !speedMenuOpen"
          >
            <span class="hidden xl:inline">语速</span>
            <span class="font-medium text-slate-800 tabular-nums">{{ store.settings.speed.toFixed(1) }}×</span>
            <ChevronDown :size="12" class="shrink-0 opacity-70" aria-hidden="true" />
          </button>
          <div
            v-if="speedMenuOpen && store.ttsEnabled"
            class="popup top-full right-0 mt-1.5 max-h-64 min-w-24 overflow-y-auto z-50 !p-1.5"
          >
            <button
              v-for="speed in speeds"
              :key="speed"
              type="button"
              class="flex w-full items-center justify-between gap-2 rounded-xl px-2.5 py-1.5 text-left text-xs tabular-nums transition hover:bg-slate-100"
              :class="store.settings.speed === speed ? 'bg-indigo-50/80 font-medium text-indigo-700' : 'text-slate-700'"
              @click="selectSpeed(speed)"
            >
              <span>{{ speed.toFixed(1) }}×</span>
              <Check v-if="store.settings.speed === speed" :size="12" class="shrink-0" />
            </button>
          </div>
        </div>
        <div class="inline-flex shrink-0 items-center rounded-lg border border-slate-200/80">
          <button
            type="button"
            class="inline-flex h-7 items-center gap-1 rounded-l-lg px-1.5 font-medium sm:px-2"
            :class="store.settings.approval_sound_enabled ? 'bg-indigo-50 text-indigo-700' : 'hover:bg-slate-50'"
            :aria-pressed="store.settings.approval_sound_enabled"
            @click="store.updateSettings({ approval_sound_enabled: !store.settings.approval_sound_enabled })"
          >
            <component :is="store.settings.approval_sound_enabled ? Bell : BellOff" :size="14" aria-hidden="true" />
            <span class="whitespace-nowrap xl:hidden">提示音</span>
            <span class="hidden whitespace-nowrap xl:inline">审批提示音</span>
          </button>
          <button
            type="button"
            title="试听审批提示音"
            aria-label="试听审批提示音"
            class="grid size-7 place-items-center rounded-r-lg border-l border-slate-200/80 hover:bg-slate-50"
            @click="store.testApprovalSound()"
          >
            <Volume2 :size="14" aria-hidden="true" />
          </button>
        </div>
        <button
          type="button"
          :title="store.unreadErrorCount > 0 ? '有新错误日志，点击查看' : '暂无错误日志'"
          :aria-label="store.unreadErrorCount > 0 ? '查看错误日志，未读 ' + store.unreadErrorCount + ' 条' : '查看错误日志'"
          aria-haspopup="dialog"
          class="relative grid size-7 shrink-0 place-items-center rounded-lg sm:size-8"
          :class="store.unreadErrorCount > 0 ? 'text-red-600 bg-red-50 motion-safe:animate-pulse' : 'text-slate-300 hover:text-slate-500'"
          @click="openErrors"
        >
          <AlertTriangle :size="16" aria-hidden="true" />
          <span
            v-if="store.unreadErrorCount > 0"
            aria-hidden="true"
            class="absolute -right-1 -top-1 rounded-full bg-red-600 px-1 text-[10px] leading-3 text-white tabular-nums"
          >{{ store.unreadErrorCount }}</span>
        </button>
        <button
          v-if="props.isDesktop"
          type="button"
          data-testid="topbar-pin-btn"
          :aria-pressed="props.desktopPinned"
          :aria-label="props.desktopPinned ? '取消固定工具栏（开启自动收起）' : '固定工具栏'"
          :title="props.desktopPinned ? '取消固定工具栏（鼠标移到顶部自动唤出）' : '固定工具栏'"
          class="grid size-7 shrink-0 place-items-center rounded-lg transition sm:size-8"
          :class="
            props.desktopPinned
              ? 'bg-indigo-50 text-indigo-600 hover:bg-indigo-100'
              : 'text-slate-400 hover:bg-slate-100 hover:text-slate-600'
          "
          @click="emit('toggle-desktop-pin')"
        >
          <component :is="props.desktopPinned ? Pin : PinOff" :size="15" aria-hidden="true" />
        </button>
        <div ref="themeBoxRef" class="relative shrink-0" @keydown.esc="themeOpen = false">
          <button
            type="button"
            title="切换主题配色"
            aria-label="切换主题配色"
            :aria-expanded="themeOpen"
            class="grid size-7 shrink-0 place-items-center rounded-lg border border-slate-200/80 text-slate-600 hover:bg-slate-50 hover:text-indigo-600 sm:size-8 sm:border-transparent"
            @click.stop="themeOpen = !themeOpen; emit('controls-interact')"
          >
            <Palette :size="16" aria-hidden="true" />
          </button>
          <div
            v-if="themeOpen"
            class="absolute right-0 top-full z-40 mt-2 w-48 rounded-xl border border-slate-200 bg-white p-1.5 shadow-xl"
            @click.stop
          >
            <div class="px-2 py-1 text-[11px] font-semibold text-slate-500">主题配色</div>
            <button
              v-for="item in THEMES"
              :key="item.id"
              type="button"
              class="flex w-full items-center justify-between gap-2 rounded-lg px-2 py-1.5 text-left text-xs transition hover:bg-indigo-50"
              :class="currentTheme === item.id ? 'bg-indigo-50 font-semibold text-indigo-700' : 'text-slate-700'"
              @click="setTheme(item.id); themeOpen = false"
            >
              <span class="inline-flex items-center gap-2">
                <span class="inline-flex items-center -space-x-1">
                  <span
                    v-for="(color, idx) in item.swatches"
                    :key="idx"
                    class="size-3 rounded-full ring-1 ring-black/10"
                    :style="{ backgroundColor: color }"
                  />
                </span>
                <span class="whitespace-nowrap">{{ item.name }}</span>
              </span>
              <Check v-if="currentTheme === item.id" :size="13" class="shrink-0 text-indigo-600" aria-hidden="true" />
            </button>
          </div>
        </div>
        <button
          type="button"
          title="设置"
          aria-label="设置"
          class="grid size-7 shrink-0 place-items-center rounded-lg border border-slate-200/80 text-slate-600 hover:bg-slate-50 hover:text-indigo-600 sm:size-8 sm:border-transparent"
          @click="emit('open-settings')"
        >
          <Settings :size="16" aria-hidden="true" />
        </button>
      </div>
    </div>
  </header>
  </div>
</template>
