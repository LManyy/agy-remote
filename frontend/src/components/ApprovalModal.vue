<script setup lang="ts">
import { computed, ref, watch, watchPostEffect } from 'vue'
import { ShieldCheck } from 'lucide-vue-next'
import { useRemoteStore } from '../stores/remoteStore'

const store = useRemoteStore()
const dialog = ref<HTMLDialogElement>()
const selected = ref(0)
const submitting = ref(false)
const error = ref('')
const notice = ref('')
const dismissed = ref('')
const approval = computed(() => store.activeApproval)
const queueCount = computed(() => store.pendingApprovals.length)
const promptKey = computed(() => {
  const item = approval.value
  return item ? `${item.session_id}::${item.request_id}` : ''
})
const visible = computed(() => !!approval.value && !store.approvalModalSuppressed && dismissed.value !== promptKey.value)
const sessionLabel = computed(() => {
  const sid = approval.value?.session_id
  const session = store.sessions.find(item => item.session_id === sid)
  const proj = session?.cwd.split('/').filter(Boolean).pop() || ''
  return [proj, session?.title].filter(Boolean).join(' / ') || sid || ''
})

const choices = computed(() => approval.value?.options ?? [])

watch(promptKey, () => {
  selected.value = 0
  error.value = ''
  dismissed.value = ''
})

watch(() => store.approvalOpenTrigger, () => {
  dismissed.value = ''
  error.value = ''
  if (visible.value && dialog.value && !dialog.value.open) {
    try {
      dialog.value.showModal()
    } catch {
      // 忽略并发打开异常
    }
  }
})

watchPostEffect(onCleanup => {
  if (!visible.value || !dialog.value) {
    if (dialog.value?.open) dialog.value.close()
    store.setApprovalModalOpen(false)
    return
  }
  if (!dialog.value.open) dialog.value.showModal()
  store.setApprovalModalOpen(true)
  window.addEventListener('keydown', onKey, true)
  onCleanup(() => {
    window.removeEventListener('keydown', onKey, true)
    store.setApprovalModalOpen(false)
  })
})

watch(notice, (message, _, onCleanup) => {
  if (!message) return
  const timer = window.setTimeout(() => { notice.value = '' }, 15000)
  onCleanup(() => window.clearTimeout(timer))
})

const confirmingGlobal = ref(false)
watch(promptKey, () => {
  confirmingGlobal.value = false
})

async function respond(
  action: 'select' | 'allow' | 'deny',
  index?: number,
  scope: 'once' | 'session' | 'global' = 'once',
) {
  if (!visible.value || !approval.value || submitting.value) return
  const key = promptKey.value
  const sid = approval.value.session_id
  const requestId = approval.value.request_id
  let optionId = ''
  if (action === 'select' && typeof index === 'number') {
    const opt = choices.value[index]
    optionId = opt?.optionId || opt?.option_id || ''
  } else if (action === 'allow') {
    const allowOpt = choices.value.find(o => /allow|approve/i.test(o.kind || o.name)) ?? choices.value[0]
    optionId = allowOpt?.optionId || allowOpt?.option_id || ''
  } else if (action === 'deny') {
    const denyOpt = choices.value.find(o => /reject|deny|cancel/i.test(o.kind || o.name))
    optionId = denyOpt?.optionId || denyOpt?.option_id || 'cancel'
  }
  submitting.value = true
  error.value = ''
  try {
    const ok = await store.respondApproval(sid, requestId, optionId, scope)
    if (!ok) throw new Error(store.errorMessage || '审批提交失败，请重试。')
    confirmingGlobal.value = false
  } catch (cause) {
    const message = cause instanceof Error ? cause.message : String(cause)
    if (
      scope !== 'global' &&
      (/409|已被其他客户端处理|审批已结束|not found/i.test(message) || /409|已被其他客户端处理/.test(store.errorMessage))
    ) {
      dismissed.value = key
      notice.value = '该审批已由另一端处理或已结束。'
    } else if (key === promptKey.value) {
      error.value = message
    } else {
      notice.value = message
    }
  } finally {
    submitting.value = false
  }
}

function onKey(event: KeyboardEvent) {
  if (!visible.value || event.isComposing) return
  const key = event.key
  const lower = key.toLowerCase()
  const isUp =
    (!event.ctrlKey && !event.metaKey && !event.altKey && key === 'ArrowUp') ||
    (event.ctrlKey && !event.metaKey && !event.altKey && lower === 'p')
  const isDown =
    (!event.ctrlKey && !event.metaKey && !event.altKey && key === 'ArrowDown') ||
    (event.ctrlKey && !event.metaKey && !event.altKey && lower === 'n')
  const isEnter = !event.ctrlKey && !event.metaKey && !event.altKey && key === 'Enter'

  // 仅允许 上/下、Ctrl-P/Ctrl-N 与 Enter；其余所有按键（含空格、数字键、Esc）一律拦截，防止打字时误触选择
  if (!isUp && !isDown && !isEnter) {
    event.preventDefault()
    event.stopImmediatePropagation()
    return
  }

  event.preventDefault()
  event.stopImmediatePropagation()
  if (submitting.value) return
  if (confirmingGlobal.value) return
  const count = choices.value.length
  if (isUp || isDown) {
    if (count) {
      selected.value = (selected.value + (isUp ? count - 1 : 1)) % count
      dialog.value?.querySelector<HTMLButtonElement>(`[data-option="${selected.value}"]`)?.focus()
    }
  } else if (!event.repeat) {
    if (count) void respond('select', selected.value)
    else void respond('allow')
  }
}
</script>

<template>
  <dialog
    ref="dialog"
    role="alertdialog"
    aria-labelledby="approval-heading"
    aria-describedby="approval-summary"
    class="fixed inset-0 m-auto max-h-[90dvh] w-[min(32rem,94vw)] overflow-hidden rounded-3xl border shadow-2xl backdrop:bg-slate-950/55 backdrop:backdrop-blur-[2px]"
    style="background: var(--theme-surface); border-color: var(--theme-border); color: var(--theme-text);"
    @cancel.prevent
  >
    <section v-if="visible && approval" :key="promptKey" class="flex flex-col">
      <header
        class="flex items-center gap-3 border-b px-5 py-3.5"
        style="border-color: var(--theme-border);"
      >
        <span
          class="grid size-9 shrink-0 place-items-center rounded-2xl"
          style="background: rgba(245, 158, 11, 0.16); color: #f59e0b;"
        >
          <ShieldCheck :size="20" />
        </span>
        <div class="min-w-0 flex-1">
          <div class="flex items-center justify-between gap-2">
            <h2 id="approval-heading" class="text-sm font-semibold" style="color: var(--theme-text);">需要审批</h2>
            <span
              v-if="queueCount > 1"
              data-testid="approval-queue-badge"
              class="rounded-full px-2 py-0.5 text-[11px] font-medium tabular-nums"
              style="background: rgba(245, 158, 11, 0.16); color: #f59e0b;"
            >
              1 / {{ queueCount }}
            </span>
          </div>
          <p class="mt-0.5 truncate text-xs" style="color: var(--theme-text-muted);">{{ sessionLabel }}</p>
        </div>
      </header>

      <div class="space-y-4 p-5">
        <!-- 待审批操作内容：引用式卡片 -->
        <div
          class="relative overflow-hidden rounded-xl py-2.5 pl-3.5 pr-3 wrap-anywhere"
          style="background: var(--theme-surface-soft);"
        >
          <span
            aria-hidden="true"
            class="pointer-events-none absolute inset-y-0 left-0 w-[3px]"
            style="background: #f59e0b;"
          />
          <h3 class="font-mono text-xs font-semibold leading-relaxed" style="color: var(--theme-text);">
            {{ approval.title || approval.tool_name }}
          </h3>
          <p id="approval-summary" class="mt-1 font-mono text-[11px]" style="color: var(--theme-text-muted);">
            {{ approval.tool_name }} · {{ approval.tool_call_id }}
          </p>
        </div>

        <fieldset :disabled="submitting" class="space-y-2 disabled:opacity-60" aria-label="审批操作">
          <button
            v-for="(choice, index) in choices"
            :key="choice.optionId || choice.option_id || index"
            :data-option="index"
            class="flex w-full items-center gap-2.5 rounded-xl border px-3 py-2 text-left text-xs transition"
            :style="
              selected === index
                ? 'background: var(--theme-accent-soft); border-color: var(--theme-accent-border); color: var(--theme-accent-text);'
                : 'background: var(--theme-surface-soft); border-color: var(--theme-border); color: var(--theme-text);'
            "
            @focus="selected = index"
            @click="respond('select', index)"
          >
            <kbd
              class="grid size-5 shrink-0 place-items-center rounded-md border font-mono text-[11px]"
              :style="
                selected === index
                  ? 'border-color: var(--theme-accent-border);'
                  : 'border-color: var(--theme-border); color: var(--theme-text-muted);'
              "
            >
              {{ index + 1 }}
            </kbd>
            <span class="min-w-0 flex-1 font-medium wrap-anywhere">{{ choice.name }}</span>
          </button>

          <div class="flex flex-wrap items-center justify-between gap-2 pt-1.5">
            <div class="flex flex-wrap items-center gap-1.5">
              <button
                type="button"
                class="rounded-full border px-2.5 py-1 text-[11px] font-medium transition hover:opacity-90"
                style="background: var(--theme-accent-soft); border-color: var(--theme-accent-border); color: var(--theme-accent-text);"
                @click="respond('allow', undefined, 'session')"
              >
                本会话始终允许
              </button>
              <button
                type="button"
                class="rounded-full border px-2.5 py-1 text-[11px] font-medium transition hover:opacity-90"
                style="background: rgba(245, 158, 11, 0.14); border-color: rgba(245, 158, 11, 0.4); color: #f59e0b;"
                @click="confirmingGlobal = true"
              >
                全局始终允许
              </button>
            </div>
            <div class="flex items-center gap-1.5">
              <button
                type="button"
                class="rounded-full border px-3 py-1 text-[11px] font-medium transition hover:opacity-90"
                style="background: var(--theme-surface-soft); border-color: var(--theme-border); color: var(--theme-text-muted);"
                @click="respond('deny')"
              >
                拒绝
              </button>
              <button
                v-if="!choices.length"
                type="button"
                class="rounded-full px-3 py-1 text-[11px] font-medium text-white transition hover:opacity-90"
                style="background: var(--theme-accent);"
                @click="respond('allow')"
              >
                允许 <kbd class="ml-0.5 opacity-80">Enter</kbd>
              </button>
            </div>
          </div>

          <div
            v-if="confirmingGlobal"
            class="space-y-2 rounded-2xl border p-3 text-xs"
            style="background: rgba(245, 158, 11, 0.1); border-color: rgba(245, 158, 11, 0.35); color: var(--theme-text);"
          >
            <p class="font-semibold" style="color: #f59e0b;">确认写入全局授权（settings.json）？</p>
            <p class="break-all text-[11px] leading-relaxed" style="color: var(--theme-text-muted);">
              将把当前操作（{{ approval.title || approval.tool_name }}）追加到 ~/.gemini/antigravity-cli/settings.json 的 permissions.allow，后续所有会话自动放行。
            </p>
            <div class="flex justify-end gap-1.5">
              <button
                type="button"
                class="rounded-full border px-2.5 py-1 text-[11px] transition hover:opacity-90"
                style="background: var(--theme-surface); border-color: var(--theme-border); color: var(--theme-text-muted);"
                @click="confirmingGlobal = false"
              >
                取消
              </button>
              <button
                type="button"
                class="rounded-full bg-amber-500 px-3 py-1 text-[11px] font-semibold text-slate-950 transition hover:bg-amber-400"
                @click="respond('allow', undefined, 'global')"
              >
                确认全局允许
              </button>
            </div>
          </div>
        </fieldset>

        <p v-if="error" role="alert" class="text-xs text-red-400">{{ error }}</p>
        <p class="text-[11px]" style="color: var(--theme-text-muted);">
          ↑/↓ 或 Ctrl+P/N 选择 · Enter 确认
        </p>
      </div>
    </section>
  </dialog>
  <div
    v-if="notice"
    role="status"
    class="fixed inset-x-4 bottom-4 z-50 mx-auto w-fit rounded-full border px-4 py-1.5 text-xs shadow-xl backdrop-blur-xl"
    style="background: var(--theme-surface); border-color: var(--theme-border); color: var(--theme-text);"
  >
    {{ notice }}
  </div>
</template>
