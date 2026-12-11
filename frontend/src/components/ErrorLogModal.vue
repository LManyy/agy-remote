<script setup lang="ts">
import { ref, watch, watchPostEffect } from 'vue'
import { RefreshCw, Trash2, X } from 'lucide-vue-next'
import { useRemoteStore } from '../stores/remoteStore'

const props = defineProps<{ open: boolean }>()
const emit = defineEmits<{ close: [] }>()
const store = useRemoteStore()
const dialog = ref<HTMLDialogElement>()
const notice = ref('')
const marking = ref(false)
const activeTab = ref<'errors' | 'service'>('errors')
const serviceLogLines = ref<string[]>([])
const loadingServiceLogs = ref(false)

async function loadServiceLogs() {
  loadingServiceLogs.value = true
  try {
    const res = await store.tailServiceLogs(120)
    serviceLogLines.value = Array.isArray(res) ? res : []
  } catch {
    notice.value = '服务日志加载失败'
  } finally {
    loadingServiceLogs.value = false
  }
}

watch(() => props.open, async (open, _, onCleanup) => {
  if (!open) return
  let active = true
  onCleanup(() => { active = false })
  notice.value = ''
  try {
    await store.refreshErrors()
    if (active && activeTab.value === 'service') await loadServiceLogs()
  } catch {
    if (active) notice.value = '错误日志加载失败'
  }
}, { immediate: true })

watch(activeTab, tab => {
  if (props.open && tab === 'service') void loadServiceLogs()
})

watchPostEffect(() => {
  if (props.open && !dialog.value?.open) dialog.value?.showModal()
  else if (!props.open && dialog.value?.open) dialog.value.close()
})

async function markAllRead() {
  marking.value = true
  notice.value = ''
  try {
    await store.ackErrors()
  } catch {
    notice.value = '标为已读失败，请重试'
  } finally {
    marking.value = false
  }
}

async function clearAll() {
  marking.value = true
  notice.value = ''
  try {
    await store.clearErrors()
  } catch {
    notice.value = '清空日志失败，请重试'
  } finally {
    marking.value = false
  }
}
</script>

<template>
  <dialog
    ref="dialog"
    aria-labelledby="error-log-title"
    class="fixed inset-0 m-auto w-[min(42rem,94vw)] rounded-xl border border-slate-200 bg-white p-0 text-slate-800 shadow-xl backdrop:bg-slate-900/40"
    @cancel.prevent="emit('close')"
    @click.self="emit('close')"
  >
    <div class="flex flex-wrap items-center gap-2 border-b border-slate-200 px-4 py-3">
      <h2 id="error-log-title" class="font-semibold">日志中心</h2>
      <div class="mr-auto flex items-center gap-1 rounded-lg bg-slate-100 p-0.5 text-xs">
        <button
          type="button"
          class="rounded-md px-2 py-1 font-medium"
          :class="activeTab === 'errors' ? 'bg-white text-slate-900 shadow-xs' : 'text-slate-600'"
          @click="activeTab = 'errors'"
        >错误记录 ({{ store.errorLogs.length }})</button>
        <button
          type="button"
          class="rounded-md px-2 py-1 font-medium"
          :class="activeTab === 'service' ? 'bg-white text-slate-900 shadow-xs' : 'text-slate-600'"
          @click="activeTab = 'service'"
        >实时服务日志</button>
      </div>
      <template v-if="activeTab === 'errors'">
        <button
          type="button"
          class="rounded px-2 py-1 text-xs text-indigo-700 hover:bg-indigo-50 disabled:text-slate-400"
          :disabled="marking || store.unreadErrorCount === 0"
          @click="markAllRead"
        >全部已读</button>
        <button
          type="button"
          class="inline-flex items-center gap-1 rounded px-2 py-1 text-xs text-red-600 hover:bg-red-50 disabled:text-slate-400"
          :disabled="marking || store.errorLogs.length === 0"
          @click="clearAll"
        ><Trash2 :size="13" />清空</button>
      </template>
      <button
        v-else
        type="button"
        class="inline-flex items-center gap-1 rounded px-2 py-1 text-xs text-indigo-700 hover:bg-indigo-50"
        :disabled="loadingServiceLogs"
        @click="loadServiceLogs"
      ><RefreshCw :size="13" />刷新</button>
      <button type="button" aria-label="关闭" class="rounded p-1 hover:bg-slate-100" @click="emit('close')">
        <X :size="18" aria-hidden="true" />
      </button>
    </div>
    <p v-if="notice" role="alert" class="px-4 py-2 text-sm text-red-600">{{ notice }}</p>
    <template v-if="activeTab === 'errors'">
      <ul v-if="store.errorLogs.length" class="max-h-[65vh] divide-y divide-slate-100 overflow-y-auto">
        <li v-for="entry in store.errorLogs" :key="entry.id" class="px-4 py-3">
          <div class="flex flex-wrap items-center gap-2 text-xs text-slate-500">
            <time :datetime="entry.created_at">{{ entry.created_at }}</time>
            <span class="break-all">{{ entry.source }}</span>
            <span v-if="entry.unread" class="rounded bg-red-50 px-1.5 text-red-600">未读</span>
          </div>
          <p class="mt-1 whitespace-pre-wrap break-words text-sm select-text">{{ entry.message }}</p>
        </li>
      </ul>
      <p v-else-if="!notice" class="p-6 text-center text-sm text-slate-500">暂无错误日志</p>
    </template>
    <div v-else class="max-h-[65vh] overflow-auto bg-slate-950 p-3 font-mono text-[11px] leading-relaxed text-slate-200 select-text">
      <pre v-if="serviceLogLines.length">{{ serviceLogLines.join('\n') }}</pre>
      <p v-else class="py-6 text-center text-slate-400">{{ loadingServiceLogs ? '加载中…' : '暂无服务日志' }}</p>
    </div>
  </dialog>
</template>
