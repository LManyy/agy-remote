<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { ChevronDown, ChevronRight, Folder, Play, Plus, RefreshCw, X } from 'lucide-vue-next'
import { useRemoteStore } from '../stores/remoteStore'
import type { ProjectItem } from '../types'

const props = defineProps<{ open: boolean }>()
const emit = defineEmits<{ close: [] }>()

const store = useRemoteStore()
const loading = ref(false)
const busyKey = ref('')
const error = ref('')
const sandbox = ref(false)
const dangerouslySkipPermissions = ref(false)
const expandedProjects = ref<Record<string, boolean>>({})

const activeSessionMap = computed(() => {
  const map = new Map<string, string>()
  for (const s of store.sessions) {
    map.set(s.session_id, s.run_state)
  }
  return map
})

watch(
  () => props.open,
  open => {
    if (!open) return
    // 每次重新打开面板时默认关闭两个加载参数
    sandbox.value = false
    dangerouslySkipPermissions.value = false
    error.value = ''
    void refreshList()
  },
)

async function refreshList() {
  loading.value = true
  error.value = ''
  try {
    await store.refreshProjects()
    // 默认展开前 2 个有会话的项目，方便直接查看
    if (Object.keys(expandedProjects.value).length === 0) {
      let opened = 0
      for (const p of store.projects) {
        if (p.sessions.length > 0 && opened < 2) {
          expandedProjects.value[p.id] = true
          opened += 1
        }
      }
    }
  } catch (err) {
    error.value = err instanceof Error ? err.message : String(err)
  } finally {
    loading.value = false
  }
}

function toggleProject(id: string) {
  expandedProjects.value[id] = !expandedProjects.value[id]
}

async function handleCreateInProject(project: ProjectItem) {
  if (!project.cwd || busyKey.value) return
  busyKey.value = `new:${project.id}`
  error.value = ''
  try {
    await store.openSession({
      cwd: project.cwd,
      sandbox: sandbox.value,
      dangerously_skip_permissions: dangerouslySkipPermissions.value,
    })
    emit('close')
  } catch (err) {
    error.value = err instanceof Error ? err.message : String(err)
  } finally {
    busyKey.value = ''
  }
}

async function handleStartSession(project: ProjectItem, conversationId: string) {
  if (!project.cwd || busyKey.value) return
  const existingState = activeSessionMap.value.get(conversationId)
  if (existingState && existingState !== 'faulted') {
    store.selectSession(conversationId)
    emit('close')
    return
  }
  busyKey.value = `open:${conversationId}`
  error.value = ''
  try {
    await store.openSession({
      cwd: project.cwd,
      session_id: conversationId,
      sandbox: sandbox.value,
      dangerously_skip_permissions: dangerouslySkipPermissions.value,
    })
    emit('close')
  } catch (err) {
    error.value = err instanceof Error ? err.message : String(err)
  } finally {
    busyKey.value = ''
  }
}

function isSessionOpened(conversationId: string): boolean {
  return activeSessionMap.value.has(conversationId)
}

function projectLabel(project: ProjectItem): string {
  return project.name || project.cwd.split('/').filter(Boolean).pop() || project.cwd
}
</script>

<template>
  <div v-if="open" class="pointer-events-none absolute inset-0 z-40 flex">
    <!-- 左侧透明遮罩外点击收起 -->
    <div
      class="pointer-events-auto absolute inset-0 bg-black/20 backdrop-blur-[1px]"
      @click="emit('close')"
    />
    <!-- 侧边项目管理面板（从会话栏底部到屏幕底部） -->
    <aside
      role="dialog"
      aria-label="项目管理"
      class="pointer-events-auto relative z-10 flex h-full w-80 max-w-[86vw] flex-col border-r shadow-2xl backdrop-blur-xl"
      style="background: var(--theme-surface); border-color: var(--theme-border); color: var(--theme-text);"
    >
      <!-- 顶部栏 -->
      <div
        class="flex shrink-0 items-center justify-between gap-2 border-b px-3.5 py-2.5"
        style="border-color: var(--theme-border);"
      >
        <div class="flex items-center gap-2">
          <Folder :size="15" style="color: var(--theme-accent);" />
          <span class="text-xs font-semibold">项目管理</span>
          <span class="text-[11px]" style="color: var(--theme-text-muted);">
            {{ store.projects.length }}
          </span>
        </div>
        <div class="flex items-center gap-1">
          <button
            type="button"
            :disabled="loading"
            title="刷新项目与会话"
            aria-label="刷新项目与会话"
            class="grid size-6 place-items-center rounded-full transition hover:opacity-80 disabled:opacity-40"
            style="color: var(--theme-text-muted);"
            @click="refreshList"
          >
            <RefreshCw :size="13" :class="{ 'animate-spin': loading }" />
          </button>
          <button
            type="button"
            title="收起项目管理"
            aria-label="收起项目管理"
            class="grid size-6 place-items-center rounded-full transition hover:opacity-80"
            style="color: var(--theme-text-muted);"
            @click="emit('close')"
          >
            <X :size="14" />
          </button>
        </div>
      </div>

      <p
        v-if="error"
        role="alert"
        class="shrink-0 border-b border-red-400/30 bg-red-500/10 px-3.5 py-2 text-xs text-red-400"
      >
        {{ error }}
      </p>

      <!-- 项目-会话树形列表 -->
      <div class="min-h-0 flex-1 overflow-y-auto px-2.5 py-2 space-y-1 [scrollbar-width:none] [&::-webkit-scrollbar]:hidden">
        <div v-if="loading && !store.projects.length" class="py-10 text-center text-xs" style="color: var(--theme-text-muted);">
          正在加载项目列表…
        </div>
        <div v-else-if="!store.projects.length" class="py-10 text-center text-xs" style="color: var(--theme-text-muted);">
          暂无可用项目
        </div>

        <div v-for="project in store.projects" :key="project.id" class="space-y-0.5">
          <!-- 项目节点：整个胶囊点击即可展开/折叠 -->
          <div
            role="button"
            tabindex="0"
            class="group flex cursor-pointer items-center gap-2 rounded-xl px-2.5 py-1.5 transition hover:opacity-95"
            style="background: var(--theme-surface-soft);"
            @click="toggleProject(project.id)"
            @keydown.enter.prevent="toggleProject(project.id)"
          >
            <ChevronDown
              v-if="expandedProjects[project.id]"
              :size="13"
              class="shrink-0"
              style="color: var(--theme-text-muted);"
            />
            <ChevronRight
              v-else
              :size="13"
              class="shrink-0"
              style="color: var(--theme-text-muted);"
            />
            <span class="min-w-0 flex-1 truncate text-xs font-semibold" :title="project.cwd">
              {{ projectLabel(project) }}
            </span>
            <span
              class="shrink-0 rounded-full px-1.5 py-0.5 text-[10px] font-medium tabular-nums"
              style="background: var(--theme-surface); color: var(--theme-text-muted);"
            >
              {{ project.sessions.length }}
            </span>
            <button
              type="button"
              :disabled="Boolean(busyKey)"
              :title="`在 ${projectLabel(project)} 中创建新会话`"
              aria-label="创建新会话"
              class="grid size-6 shrink-0 place-items-center rounded-full bg-indigo-100 text-indigo-700 transition hover:bg-indigo-200 disabled:cursor-not-allowed disabled:opacity-45"
              @click.stop="handleCreateInProject(project)"
            >
              <Plus :size="15" />
            </button>
          </div>

          <!-- 子会话列表 -->
          <div
            v-if="expandedProjects[project.id]"
            class="ml-3.5 border-l pl-2.5 py-0.5 space-y-0.5"
            style="border-color: var(--theme-border);"
          >
            <p
              v-if="!project.sessions.length"
              class="px-2 py-1 text-[11px]"
              style="color: var(--theme-text-muted);"
            >
              暂无历史会话
            </p>
            <div
              v-for="item in project.sessions"
              :key="item.conversation_id"
              class="flex items-center justify-between gap-1.5 rounded-lg px-2 py-1 text-xs transition hover:opacity-95"
              style="background: transparent;"
            >
              <div class="min-w-0 flex-1">
                <p
                  class="truncate text-xs"
                  :class="isSessionOpened(item.conversation_id) ? 'font-semibold' : ''"
                  :style="isSessionOpened(item.conversation_id) ? 'color: var(--theme-accent-text);' : ''"
                  :title="item.title || item.conversation_id"
                >
                  {{ item.title || item.conversation_id }}
                </p>
                <p
                  class="truncate font-mono text-[10px]"
                  style="color: var(--theme-text-muted);"
                  :title="item.conversation_id"
                >
                  {{ item.conversation_id }}
                </p>
              </div>
              <button
                type="button"
                :disabled="Boolean(busyKey) || isSessionOpened(item.conversation_id)"
                :title="isSessionOpened(item.conversation_id) ? '该会话已打开' : '启动并加载该会话'"
                aria-label="启动会话"
                class="grid size-6 shrink-0 place-items-center rounded-full border transition hover:opacity-90 disabled:cursor-not-allowed disabled:opacity-35"
                style="background: var(--theme-surface-soft); border-color: var(--theme-border); color: var(--theme-accent-text);"
                @click="handleStartSession(project, item.conversation_id)"
              >
                <Play :size="11" />
              </button>
            </div>
          </div>
        </div>
      </div>

      <!-- 底部固定加载参数（每次重新打开默认关闭） -->
      <div
        class="shrink-0 space-y-1.5 border-t px-3.5 py-2.5 text-xs"
        style="border-color: var(--theme-border); background: var(--theme-surface-soft);"
      >
        <label class="flex cursor-pointer items-center justify-between gap-2">
          <span>沙盒（sandbox）</span>
          <input v-model="sandbox" type="checkbox" role="switch" class="size-4 accent-indigo-600" />
        </label>
        <label class="flex cursor-pointer items-center justify-between gap-2">
          <span>跳过权限确认</span>
          <input v-model="dangerouslySkipPermissions" type="checkbox" role="switch" class="size-4 accent-indigo-600" />
        </label>
      </div>
    </aside>
  </div>
</template>
