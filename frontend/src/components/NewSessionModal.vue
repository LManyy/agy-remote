<script setup lang="ts">
import { computed, nextTick, ref, watch, watchPostEffect } from 'vue'
import { AlertTriangle, Plus, X } from 'lucide-vue-next'
import { useRemoteStore } from '../stores/remoteStore'

const props = defineProps<{ open: boolean }>()
const emit = defineEmits<{ close: [] }>()
const store = useRemoteStore()
const dialog = ref<HTMLDialogElement>()
const historySelect = ref<HTMLSelectElement>()
const projectId = ref('')
const resumeId = ref('')
const creating = ref(false)
const sandbox = ref(false)
const dangerouslySkipPermissions = ref(false)
const loadingProjects = ref(false)
const submitting = ref(false)
const error = ref('')
const field = 'mt-1 w-full min-w-0 rounded-lg border border-slate-300 bg-white px-3 py-2 focus:border-indigo-600'
const project = computed(() => store.projects.find(item => item.id === projectId.value))
const bound = computed(() => new Set(store.sessions.map(item => item.session_id)))
const effectiveCwd = computed(() => project.value?.cwd || '')
const valid = computed(() => Boolean(project.value && effectiveCwd.value) && (creating.value
  ? true
  : Boolean(project.value?.sessions.some(item => item.conversation_id === resumeId.value && !bound.value.has(resumeId.value)))))

watch(() => props.open, (open, _, onCleanup) => {
  if (!open) return
  let current = true
  onCleanup(() => { current = false })
  resumeId.value = error.value = ''
  sandbox.value = false
  dangerouslySkipPermissions.value = false
  // 优先展示已有缓存，不清空项目列表也不锁死表单
  if (!projectId.value || !store.projects.some(item => item.id === projectId.value)) {
    projectId.value = store.projects[0]?.id ?? ''
  }
  creating.value = false
  loadingProjects.value = true
  void store.refreshProjects()
    .then(() => {
      if (!current) return
      if (!projectId.value || !store.projects.some(item => item.id === projectId.value)) {
        projectId.value = store.projects[0]?.id ?? ''
      }
    })
    .catch((reason) => {
      if (current) error.value = '加载项目失败：' + String(reason)
    })
    .finally(() => {
      if (current) loadingProjects.value = false
    })
}, { immediate: true })

watchPostEffect(() => {
  if (props.open && dialog.value && !dialog.value.open) dialog.value.showModal()
  if (!props.open && dialog.value?.open) dialog.value.close()
})

async function toggleNew() {
  creating.value = !creating.value
  error.value = ''
  await nextTick()
  if (!creating.value) historySelect.value?.focus()
}

function close() {
  if (!submitting.value) emit('close')
}

async function submit() {
  if (!effectiveCwd.value || !valid.value || submitting.value) return
  submitting.value = true
  error.value = ''
  try {
    await store.openSession({
      cwd: effectiveCwd.value,
      sandbox: sandbox.value,
      dangerously_skip_permissions: dangerouslySkipPermissions.value,
      ...(creating.value ? {} : { session_id: resumeId.value }),
    })
    emit('close')
  } catch (cause) {
    const message = cause instanceof Error ? cause.message : String(cause)
    error.value = /409|重复绑定|已绑定/.test(message) ? '该会话已在运行中，请选择其他会话。' : '打开会话失败：' + message
  } finally {
    submitting.value = false
  }
}
</script>

<template>
  <dialog ref="dialog" aria-labelledby="new-session-heading" class="fixed inset-0 m-auto max-h-[90dvh] w-[min(28rem,92vw)] rounded-2xl bg-white p-5 text-slate-900 shadow-xl backdrop:bg-slate-900/45" @cancel.prevent="close">
    <header class="mb-4 flex items-center justify-between">
      <h2 id="new-session-heading" class="text-lg font-semibold">打开会话</h2>
      <button type="button" aria-label="关闭" class="rounded-lg p-2 hover:bg-slate-100" :disabled="submitting" @click="close"><X :size="18" /></button>
    </header>
    <form @submit.prevent="submit">
      <fieldset class="space-y-4 text-sm" :disabled="submitting">
        <label class="block">项目
          <span v-if="loadingProjects && !store.projects.length" class="ml-1 text-xs font-normal text-indigo-600">加载中…</span>
          <select v-model="projectId" :disabled="loadingProjects && !store.projects.length" :class="field" @change="resumeId = ''; error = ''">
            <option v-if="!store.projects.length" disabled value="">{{ loadingProjects ? '正在加载项目列表…' : '暂无可用项目' }}</option>
            <option v-for="p in store.projects" :key="p.id" :value="p.id">{{ p.is_default || p.id === '~' ? 'CLI Project (~)' : p.name }}</option>
          </select>
        </label>
        <div>
          <label for="session-choice">{{ creating ? '新建会话（点击确定创建）' : '历史会话' }}</label>
          <div class="flex items-end gap-2">
            <select
              id="session-choice"
              ref="historySelect"
              v-model="resumeId"
              :disabled="creating"
              :class="[field, creating ? 'cursor-not-allowed opacity-50' : '']"
            >
              <option disabled value="">{{ creating ? '将在所选项目下新建会话' : (project?.sessions.length ? '选择历史会话' : '暂无历史会话') }}</option>
              <option v-for="s in project?.sessions" :key="s.conversation_id" :value="s.conversation_id" :disabled="bound.has(s.conversation_id)">
                {{ s.title || s.conversation_id }}{{ bound.has(s.conversation_id) ? '（已打开）' : '' }}
              </option>
            </select>
            <button
              type="button"
              :aria-label="creating ? '返回历史会话' : '新建会话'"
              :title="creating ? '取消新建，返回选择历史会话' : '新建会话'"
              class="grid size-10 shrink-0 place-items-center rounded-lg border border-slate-300 hover:bg-slate-100"
              :class="creating ? 'border-indigo-500 bg-indigo-50 text-indigo-600' : ''"
              @click="toggleNew"
            >
              <component :is="creating ? X : Plus" :size="18" />
            </button>
          </div>
        </div>
        <div class="space-y-2 rounded-xl border border-slate-200 bg-slate-50/70 p-3">
          <label class="flex items-center justify-between gap-3">
            <span class="font-medium text-slate-800">沙箱隔离（<code class="text-xs">--sandbox</code>）</span>
            <input v-model="sandbox" type="checkbox" role="switch" data-testid="new-session-sandbox" class="size-4 accent-indigo-600" />
          </label>
          <label class="flex items-center justify-between gap-3">
            <span class="font-medium text-slate-800">跳过权限确认（<code class="text-xs">--dangerously-skip-permissions</code>）</span>
            <input v-model="dangerouslySkipPermissions" type="checkbox" role="switch" data-testid="new-session-skip-perms" class="size-4 accent-red-600" />
          </label>
          <p v-if="dangerouslySkipPermissions" class="flex items-start gap-1.5 rounded-lg border border-red-200 bg-red-50 px-2.5 py-1.5 text-xs text-red-700">
            <AlertTriangle :size="14" class="mt-0.5 shrink-0" />
            <span>高危选项：开启后将自动放行所有文件修改与命令执行，不再弹出审批确认。</span>
          </p>
        </div>
      </fieldset>
      <p v-if="error" role="alert" class="mt-4 text-sm text-red-700">{{ error }}</p>
      <footer class="mt-5 flex justify-end gap-2">
        <button type="button" class="rounded-lg px-4 py-2 hover:bg-slate-100" :disabled="submitting" @click="close">取消</button>
        <button class="rounded-lg bg-indigo-600 px-4 py-2 text-white disabled:opacity-50" :disabled="submitting || !valid">{{ submitting ? '打开中…' : '确定' }}</button>
      </footer>
    </form>
  </dialog>
</template>
