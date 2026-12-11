<script setup lang="ts">
import { computed, ref, watchPostEffect } from 'vue'
import { Check, ChevronDown, ChevronRight, RotateCw, Volume2, X } from 'lucide-vue-next'
import { api } from '../api/client'
import { useRemoteStore } from '../stores/remoteStore'
import { currentTheme, setTheme, THEMES } from '../theme'
import { emacsKeybindingsEnabled, setEmacsKeybindingsEnabled } from '../utils/emacsKeymap'

const props = defineProps<{ open: boolean }>()
const emit = defineEmits<{ close: [] }>()
const store = useRemoteStore()
const dialog = ref<HTMLDialogElement | null>(null)
const notice = ref('')
const confirmingRestart = ref(false)
const restartingService = ref(false)
const permExpanded = ref(false)
const restartMessage = ref('')

const permLoading = ref(false)
const permError = ref('')
const sessionPermRules = ref<string[]>([])
const globalPermRules = ref<string[]>([])
const globalPermError = ref('')

async function loadPermissions() {
  permLoading.value = true
  permError.value = ''
  try {
    const res = await api.listPermissions(store.selectedSessionId)
    sessionPermRules.value = res.session_rules || []
    globalPermRules.value = res.global_rules || []
    globalPermError.value = res.global_error || ''
  } catch (err) {
    permError.value = err instanceof Error ? err.message : String(err)
  } finally {
    permLoading.value = false
  }
}

async function handleDeletePermission(scope: 'session' | 'global', rule: string) {
  permError.value = ''
  try {
    await api.deletePermission({
      scope,
      session_id: scope === 'session' ? store.selectedSessionId : undefined,
      rule,
    })
    await loadPermissions()
  } catch (err) {
    permError.value = err instanceof Error ? err.message : String(err)
  }
}

const busySessionCount = computed(() =>
  store.sessions.filter(
    s =>
      s.run_state === 'initializing' ||
      s.run_state === 'running' ||
      s.run_state === 'waiting_approval' ||
      (s.active_tasks ?? 0) > 0,
  ).length,
)

const canRestartService = computed(
  () => busySessionCount.value === 0 && !store.isServiceDraining && !restartingService.value,
)

const ttsReadingOptions = [
  { key: 'skip_code_blocks', label: '跳过代码块' },
  { key: 'skip_urls', label: '跳过纯链接（URL）' },
  { key: 'speak_link_text', label: '超链接仅朗读文字' },
  { key: 'path_filename_only', label: '文件路径仅朗读文件名' },
  { key: 'preempt_summary_by_content', label: '正文到达时跳过剩余思考摘要' },
] as const

const displayOptions = [
  { key: 'include_thinking', label: '显示模型思考摘要' },
  { key: 'translate_non_zh_summary', label: '非中文思考摘要自动翻译（本地翻译）' },
  { key: 'prewarm_translate_on_send', label: '发送消息时按需预热本地翻译模型' },
  { key: 'auto_jump_new_message', label: '会话内自动滚动（贴底跟随与游标定位）' },
  { key: 'auto_switch_session', label: '新消息与审批自动切换会话' },
  { key: 'auto_promote_new_message_tab', label: '有新消息的会话自动将标签前移至固定标签后' },
] as const

type ToggleKey =
  | (typeof ttsReadingOptions)[number]['key']
  | (typeof displayOptions)[number]['key']
  | 'approval_sound_enabled'

watchPostEffect(() => {
  if (props.open && dialog.value && !dialog.value.open) {
    notice.value = ''
    confirmingRestart.value = false
    restartMessage.value = ''
    dialog.value.showModal()
    void loadPermissions()
  } else if (!props.open && dialog.value?.open) {
    confirmingRestart.value = false
    dialog.value.close()
  }
})

async function handleConfirmRestart() {
  if (!canRestartService.value) return
  restartingService.value = true
  notice.value = ''
  restartMessage.value = ''
  try {
    await api.restartService()
    confirmingRestart.value = false
    restartMessage.value = '已提交服务重启指令，等待 systemd 拉起新进程并自动重连…'
  } catch (err) {
    confirmingRestart.value = false
    notice.value = err instanceof Error ? err.message : '重启服务失败'
  } finally {
    restartingService.value = false
  }
}

async function saveToggle(key: ToggleKey, event: Event) {
  const input = event.currentTarget as HTMLInputElement
  const desired = input.checked
  notice.value = ''
  await store.updateSettings({ [key]: desired })
  if (store.settings[key] !== desired) {
    notice.value = '后端服务未保存该选项，请重启 agy-remote 服务后重试。'
  }
  input.checked = Boolean(store.settings[key])
}
</script>

<template>
  <dialog
    ref="dialog"
    aria-label="设置"
    class="fixed inset-0 m-0 h-dvh max-h-none w-full max-w-none bg-transparent p-4 text-slate-800 open:grid open:place-items-center backdrop:bg-slate-900/40"
    @cancel.prevent="emit('close')"
    @click.self="emit('close')"
  >
    <div class="flex max-h-full min-h-0 w-full max-w-md flex-col overflow-hidden rounded-2xl bg-white shadow-xl">
      <header class="flex items-center justify-between border-b border-slate-200 px-5 py-3">
        <h2 class="text-lg font-semibold">设置</h2>
        <button
          type="button"
          aria-label="关闭设置"
          autofocus
          class="grid size-9 place-items-center rounded-lg text-slate-500 hover:bg-slate-100"
          @click="emit('close')"
        >
          <X :size="18" />
        </button>
      </header>
      <div class="max-h-[72vh] space-y-5 overflow-y-auto px-5 py-4 text-sm [scrollbar-width:none] [&::-webkit-scrollbar]:hidden">
        <p v-if="notice" role="alert" class="rounded-lg border border-amber-300 bg-amber-50 px-3 py-2 text-xs text-amber-800">
          {{ notice }}
        </p>
        <fieldset>
          <legend class="mb-2 font-semibold text-slate-900">主题配色</legend>
          <div class="grid grid-cols-2 gap-2">
            <button
              v-for="item in THEMES"
              :key="item.id"
              type="button"
              class="flex items-center justify-between gap-2 rounded-xl border px-2.5 py-2 text-left text-xs transition"
              :class="
                currentTheme === item.id
                  ? 'border-indigo-400 bg-indigo-50 text-indigo-700 ring-1 ring-indigo-300'
                  : 'border-slate-200 bg-slate-50/70 text-slate-700 hover:border-indigo-200'
              "
              @click="setTheme(item.id)"
            >
              <span class="min-w-0">
                <span class="flex items-center gap-1.5 font-medium">
                  <span class="inline-flex items-center -space-x-1">
                    <span
                      v-for="(color, idx) in item.swatches"
                      :key="idx"
                      class="size-3 rounded-full ring-1 ring-black/15"
                      :style="{ backgroundColor: color }"
                    />
                  </span>
                  <span class="truncate">{{ item.name }}</span>
                </span>
                <span class="mt-0.5 block truncate text-[10px] text-slate-500">{{ item.description }}</span>
              </span>
              <Check v-if="currentTheme === item.id" :size="14" class="shrink-0 text-indigo-600" aria-hidden="true" />
            </button>
          </div>
        </fieldset>
        <fieldset v-if="store.ttsEnabled">
          <legend class="mb-0.5 font-semibold text-slate-900">语音朗读</legend>
          <p class="mb-1.5 text-xs text-slate-500">仅影响语音播报，不影响页面显示。</p>
          <label v-for="option in ttsReadingOptions" :key="option.key" class="flex items-center justify-between gap-4 py-1.5">
            {{ option.label }}
            <input
              type="checkbox"
              role="switch"
              class="size-4 accent-indigo-600"
              :checked="store.settings[option.key]"
              @change="saveToggle(option.key, $event)"
            />
          </label>
        </fieldset>
        <fieldset>
          <legend class="mb-1 font-semibold text-slate-900">界面与交互</legend>
          <label v-for="option in displayOptions" :key="option.key" class="flex items-center justify-between gap-4 py-1.5">
            {{ option.label }}
            <input
              type="checkbox"
              role="switch"
              class="size-4 accent-indigo-600"
              :checked="store.settings[option.key]"
              @change="saveToggle(option.key, $event)"
            />
          </label>
          <label class="flex items-center justify-between gap-4 py-1.5">
            <span>
              展开工具参数与代码 Diff（本端保存，默认关闭）
              <span class="block text-[11px] text-slate-400">开启后下一轮发送消息时请求后端下发工具参数与 Diff 载荷</span>
            </span>
            <input
              type="checkbox"
              role="switch"
              class="size-4 shrink-0 accent-indigo-600"
              :checked="store.showToolDiffDetails"
              @change="store.setShowToolDiffDetails(($event.target as HTMLInputElement).checked)"
            />
          </label>
          <label class="flex items-center justify-between gap-4 py-1.5">
            <span>
              服务重启重连后自动刷新页面
              <span class="block text-[11px] text-slate-400">检测到服务新版本重连成功时，先保存所有会话草稿与 QA 缓存再自动刷新</span>
            </span>
            <input
              type="checkbox"
              role="switch"
              class="size-4 shrink-0 accent-indigo-600"
              :checked="store.autoReloadOnServerUpdate"
              @change="store.setAutoReloadOnServerUpdate(($event.target as HTMLInputElement).checked)"
            />
          </label>
          <label class="flex items-center justify-between gap-4 py-1.5">
            <span>
              输入框 Emacs 快捷键
              <span class="block text-[11px] text-slate-400">Ctrl+A/E/B/F/P/N/K/U/W/D/H/Y、Alt+B/F/D/Backspace（PWA 独立窗口可解锁 Ctrl+N）</span>
            </span>
            <input
              type="checkbox"
              role="switch"
              class="size-4 shrink-0 accent-indigo-600"
              :checked="emacsKeybindingsEnabled"
              @change="setEmacsKeybindingsEnabled(($event.target as HTMLInputElement).checked)"
            />
          </label>
        </fieldset>
        <fieldset>
          <legend class="mb-1 font-semibold text-slate-900">审批提示音</legend>
          <div class="flex items-center gap-3 py-1.5">
            <label class="flex flex-1 items-center justify-between gap-2">
              全局开启审批提示音
              <input
                type="checkbox"
                role="switch"
                class="size-4 accent-indigo-600"
                :checked="store.settings.approval_sound_enabled"
                @change="saveToggle('approval_sound_enabled', $event)"
              />
            </label>
            <button
              type="button"
              class="inline-flex items-center gap-1 rounded-lg bg-indigo-50 px-2 py-1 text-indigo-700 hover:bg-indigo-100"
              @click="store.testApprovalSound()"
            >
              <Volume2 :size="15" />试听
            </button>
          </div>
        </fieldset>
        <fieldset class="border-t border-slate-100 pt-3">
          <div class="mb-1.5 flex items-center justify-between gap-2">
            <button
              type="button"
              class="inline-flex items-center gap-1.5 font-semibold text-slate-900 hover:opacity-80"
              @click="permExpanded = !permExpanded; if (permExpanded) loadPermissions()"
            >
              <ChevronDown v-if="permExpanded" :size="15" />
              <ChevronRight v-else :size="15" />
              <span>授权管理</span>
            </button>
            <button
              v-if="permExpanded"
              type="button"
              class="text-xs font-normal text-indigo-600 hover:underline"
              :disabled="permLoading"
              @click="loadPermissions"
            >
              {{ permLoading ? '刷新中…' : '刷新' }}
            </button>
          </div>
          <template v-if="permExpanded">
          <p v-if="permError" role="alert" class="mb-2 text-xs text-red-600">{{ permError }}</p>
          <div class="space-y-2.5 text-xs">
            <div class="space-y-1">
              <p class="font-medium text-slate-600">当前会话授权（随会话清理）</p>
              <p v-if="!sessionPermRules.length" class="text-slate-400">暂无当前会话授权条目</p>
              <ul v-else class="space-y-1">
                <li
                  v-for="rule in sessionPermRules"
                  :key="`sess-${rule}`"
                  class="flex items-center justify-between gap-2 rounded-lg border border-slate-200 px-2.5 py-1.5"
                >
                  <code class="min-w-0 flex-1 break-all text-[11px]">{{ rule }}</code>
                  <button
                    type="button"
                    class="shrink-0 rounded px-1.5 py-0.5 text-[11px] text-red-600 hover:bg-red-50"
                    @click="handleDeletePermission('session', rule)"
                  >
                    删除
                  </button>
                </li>
              </ul>
            </div>
            <div class="space-y-1">
              <p class="font-medium text-slate-600">全局授权（~/.gemini/antigravity-cli/settings.json）</p>
              <p v-if="globalPermError" role="alert" class="text-red-600">读取失败：{{ globalPermError }}</p>
              <p v-else-if="!globalPermRules.length" class="text-slate-400">暂无全局授权条目</p>
              <ul v-else class="space-y-1">
                <li
                  v-for="rule in globalPermRules"
                  :key="`glob-${rule}`"
                  class="flex items-center justify-between gap-2 rounded-lg border border-slate-200 px-2.5 py-1.5"
                >
                  <code class="min-w-0 flex-1 break-all text-[11px]">{{ rule }}</code>
                  <button
                    type="button"
                    class="shrink-0 rounded px-1.5 py-0.5 text-[11px] text-red-600 hover:bg-red-50"
                    @click="handleDeletePermission('global', rule)"
                  >
                    删除
                  </button>
                </li>
              </ul>
            </div>
          </div>
          </template>
        </fieldset>
        <fieldset class="border-t border-slate-100 pt-3">
          <legend class="mb-1.5 font-semibold text-slate-900">服务管理</legend>
          <div v-if="!confirmingRestart" class="flex items-center justify-between gap-3 py-1">
            <span class="text-xs text-slate-500">
              <template v-if="busySessionCount > 0">
                当前有 {{ busySessionCount }} 个活跃会话正在运行或等待审批，全部空闲后可重启
              </template>
              <template v-else-if="store.isServiceDraining">
                服务正在优雅退出中…
              </template>
              <template v-else>
                所有活跃会话已空闲，可通过 systemd 重启 agy-remote 服务
              </template>
            </span>
            <button
              type="button"
              data-testid="restart-service-btn"
              :disabled="!canRestartService"
              class="inline-flex shrink-0 items-center gap-1.5 rounded-lg border border-red-200 bg-red-50 px-2.5 py-1.5 text-xs font-medium text-red-700 transition hover:bg-red-100 disabled:cursor-not-allowed disabled:opacity-45"
              @click="confirmingRestart = true"
            >
              <RotateCw :size="13" :class="{ 'animate-spin': restartingService }" />重启服务
            </button>
          </div>
          <div
            v-else
            class="space-y-2 rounded-xl border border-red-200 bg-red-50/70 p-2.5 text-xs text-red-800"
          >
            <p class="font-medium">确认重启 agy-remote 服务？</p>
            <p class="text-[11px] text-red-700/90">
              服务将优雅关闭现有连接并由 systemd 自动重新拉起，前端会在新进程就绪后自动重连。
            </p>
            <div class="flex items-center justify-end gap-2">
              <button
                type="button"
                class="rounded-lg border border-slate-200 bg-white px-2.5 py-1 text-xs font-medium text-slate-600 hover:bg-slate-50"
                @click="confirmingRestart = false"
              >
                取消
              </button>
              <button
                type="button"
                data-testid="confirm-restart-service-btn"
                :disabled="!canRestartService"
                class="rounded-lg bg-red-600 px-2.5 py-1 text-xs font-medium text-white hover:bg-red-700 disabled:opacity-50"
                @click="handleConfirmRestart"
              >
                {{ restartingService ? '重启中…' : '确认重启' }}
              </button>
            </div>
          </div>
          <p v-if="restartMessage" role="status" class="mt-1.5 text-xs text-emerald-700">
            {{ restartMessage }}
          </p>
        </fieldset>
      </div>
    </div>
  </dialog>
</template>
