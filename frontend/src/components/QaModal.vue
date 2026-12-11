<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, ref, watch } from 'vue'
import { Check, ChevronDown, ChevronRight, ImagePlus, Plus, RefreshCw, RotateCcw, Send, Trash2, X } from 'lucide-vue-next'
import { api, type QaChain, type QaDocument, type QaNode } from '../api/client'
import { useRemoteStore } from '../stores/remoteStore'
import { handleEmacsTextareaKeydown } from '../utils/emacsKeymap'
import { renderMarkdown } from '../utils/markdown'

const props = defineProps<{
  sessionId: string | null
}>()
const emit = defineEmits<{ close: [] }>()

const store = useRemoteStore()
const loading = ref(false)
const sending = ref(false)
const syncing = ref(false)
const uploadingImage = ref(false)
const altPeeking = ref(false)
const errorText = ref('')
const doc = ref<QaDocument | null>(null)
const qaPath = ref('')

// 链内已完结折叠展开状态
const expandedDoneChains = ref<Record<string, boolean>>({})
// 本会话草稿附加图片（已上传至服务端，发送时拼在 [QA] 前）
const draftImagePaths = ref<string[]>([])
const imageFileInput = ref<HTMLInputElement | null>(null)

let saveTimer: number | undefined

const session = computed(() =>
  props.sessionId ? store.sessions.find(s => s.session_id === props.sessionId) ?? null : null,
)
const sessionRunning = computed(
  () => session.value?.run_state === 'running' || session.value?.run_state === 'waiting_approval',
)

function cacheKey(sid: string): string {
  return `agy-remote:qa-cache:v1:${sid}`
}

interface LocalQaCache {
  updatedAt: number
  chains: QaChain[]
  imagePaths?: string[]
}

function loadLocalCache(sid: string): LocalQaCache | null {
  try {
    const raw = window.localStorage.getItem(cacheKey(sid))
    if (!raw) return null
    const parsed = JSON.parse(raw)
    if (parsed && Array.isArray(parsed.chains)) return parsed as LocalQaCache
  } catch {
    // 忽略本地存储读取异常
  }
  return null
}

function saveLocalCacheNow() {
  const sid = props.sessionId
  if (!sid || !doc.value) return
  try {
    const payload: LocalQaCache = {
      updatedAt: Date.now(),
      chains: doc.value.chains,
      imagePaths: draftImagePaths.value,
    }
    window.localStorage.setItem(cacheKey(sid), JSON.stringify(payload))
  } catch {
    // 忽略本地存储写入异常
  }
}

function scheduleSaveLocalCache() {
  if (saveTimer !== undefined) window.clearTimeout(saveTimer)
  saveTimer = window.setTimeout(() => {
    saveTimer = undefined
    saveLocalCacheNow()
  }, 300)
}

function mergeServerWithLocalDrafts(serverDoc: QaDocument, local: LocalQaCache | null): QaDocument {
  if (!local || !local.chains.length) return serverDoc
  const mergedChains: QaChain[] = serverDoc.chains.map(sc => ({
    ...sc,
    nodes: sc.nodes.map(n => ({ ...n })),
  }))
  const byId = new Map(mergedChains.map(c => [c.id, c]))

  for (const lc of local.chains) {
    const existing = byId.get(lc.id)
    if (!existing) {
      const hasDraft = lc.nodes.some(n => n.role === 'U' && !n.submitted)
      if (hasDraft) {
        mergedChains.push({
          ...lc,
          nodes: lc.nodes.map(n => ({ ...n })),
        })
      }
      continue
    }
    const serverHasDraft = existing.nodes.some(n => n.role === 'U' && !n.submitted && !n.done)
    if (!serverHasDraft) {
      const localDraft = lc.nodes.find(n => n.role === 'U' && !n.submitted && !n.done)
      if (localDraft) {
        existing.nodes.push({ ...localDraft })
      }
    }
  }

  return {
    ...serverDoc,
    chains: mergedChains,
  }
}

async function fetchLatestFromServer() {
  const sid = props.sessionId
  if (!sid) return
  loading.value = true
  errorText.value = ''
  try {
    const res = await api.getSessionQa(sid)
    const local = loadLocalCache(sid)
    doc.value = mergeServerWithLocalDrafts(res.doc, local)
    draftImagePaths.value = Array.isArray(local?.imagePaths) ? [...local.imagePaths] : []
    qaPath.value = res.path || ''
    saveLocalCacheNow()
  } catch (err) {
    const local = loadLocalCache(sid)
    if (local) {
      doc.value = {
        version: 1,
        session_id: sid,
        rev: 0,
        chains: local.chains,
      }
      draftImagePaths.value = Array.isArray(local.imagePaths) ? [...local.imagePaths] : []
    }
    errorText.value = err instanceof Error ? err.message : '拉取 QA 文档失败'
  } finally {
    loading.value = false
  }
}

function nextChainId(): string {
  const chains = doc.value?.chains ?? []
  let maxNum = 0
  for (const c of chains) {
    if (c.id.startsWith('c')) {
      const n = Number.parseInt(c.id.slice(1), 10)
      if (Number.isFinite(n)) maxNum = Math.max(maxNum, n)
    }
  }
  return `c${maxNum + 1}`
}

function nextNodeId(chain: QaChain): string {
  let maxNum = 0
  for (const node of chain.nodes) {
    if (node.id.startsWith('n')) {
      const n = Number.parseInt(node.id.slice(1), 10)
      if (Number.isFinite(n)) maxNum = Math.max(maxNum, n)
    }
  }
  return `n${maxNum + 1}`
}

function hasUnsubmittedDraft(chain: QaChain): boolean {
  return chain.nodes.some(n => n.role === 'U' && !n.submitted && !n.done)
}

function canAppendDraft(chain: QaChain): boolean {
  if (hasUnsubmittedDraft(chain)) return false
  if (chain.nodes.length === 0) return true
  const latest = chain.nodes[chain.nodes.length - 1]
  // 仅当整条链最后一个节点是 Agent 已回复（A）时，才允许追加新的 U 问题
  return Boolean(latest && latest.role === 'A')
}

function getActiveNodes(chain: QaChain): QaNode[] {
  return chain.nodes.filter(n => !n.done)
}

function getDoneNodes(chain: QaChain): QaNode[] {
  return chain.nodes.filter(n => n.done)
}

function hasPendingToSend(): boolean {
  if (!doc.value) return false
  return doc.value.chains.some(c =>
    c.nodes.some(n => n.role === 'U' && !n.done && n.content.trim().length > 0 && (!n.submitted || c.nodes[c.nodes.length - 1]?.id === n.id)),
  )
}

async function createNewChain() {
  if (!doc.value) return
  const cid = nextChainId()
  doc.value.chains.push({
    id: cid,
    title: '',
    rev: 0,
    nodes: [
      {
        id: 'n1',
        role: 'U',
        content: '',
        submitted: false,
        done: false,
        created_at: new Date().toISOString(),
      },
    ],
  })
  saveLocalCacheNow()
  await nextTick()
  const el = document.querySelector<HTMLTextAreaElement>(`textarea[data-qa-draft="${cid}:n1"]`)
  el?.focus()
}

async function appendDraftNode(chain: QaChain) {
  if (!canAppendDraft(chain)) return
  const nid = nextNodeId(chain)
  chain.nodes.push({
    id: nid,
    role: 'U',
    content: '',
    submitted: false,
    done: false,
    created_at: new Date().toISOString(),
  })
  saveLocalCacheNow()
  await nextTick()
  const el = document.querySelector<HTMLTextAreaElement>(`textarea[data-qa-draft="${chain.id}:${nid}"]`)
  el?.focus()
}

function removeDraftFromChain(chain: QaChain) {
  const idx = chain.nodes.findIndex(n => n.role === 'U' && !n.submitted && !n.done)
  if (idx >= 0) {
    chain.nodes.splice(idx, 1)
    if (chain.nodes.length === 0 && doc.value) {
      const cIdx = doc.value.chains.findIndex(c => c.id === chain.id)
      if (cIdx >= 0) doc.value.chains.splice(cIdx, 1)
    }
    saveLocalCacheNow()
  }
}

function handleDraftInput(chain: QaChain, node: QaNode) {
  // 若分组无标题，自动用首条问题首行填充
  if (!chain.title && chain.nodes[0]?.id === node.id) {
    const firstLine = node.content.trim().split('\n')[0]?.replace(/^#+\s*/, '').slice(0, 32) || ''
    if (firstLine) chain.title = firstLine
  }
  scheduleSaveLocalCache()
}

function handleDraftKeydown(event: KeyboardEvent) {
  const el = event.target as HTMLTextAreaElement | null
  if (!el) return
  if (event.key === 'Escape') {
    event.preventDefault()
    event.stopPropagation()
    handleClose()
    return
  }
  handleEmacsTextareaKeydown(event, el)
}

async function uploadPastedImages(files: File[]) {
  const sid = props.sessionId
  if (!sid || !files.length) return
  uploadingImage.value = true
  errorText.value = ''
  try {
    const uploaded = await api.uploadImages(sid, files)
    for (const item of uploaded) {
      if (item.path && !draftImagePaths.value.includes(item.path)) {
        draftImagePaths.value.push(item.path)
      }
    }
    saveLocalCacheNow()
  } catch (err) {
    errorText.value = err instanceof Error ? err.message : '图片上传失败'
  } finally {
    uploadingImage.value = false
  }
}

function handleDraftPaste(event: ClipboardEvent) {
  const items = event.clipboardData?.items
  if (!items) return
  const images: File[] = []
  for (const item of Array.from(items)) {
    if (item.kind === 'file' && item.type.startsWith('image/')) {
      const f = item.getAsFile()
      if (f) images.push(f)
    }
  }
  if (images.length > 0) {
    event.preventDefault()
    void uploadPastedImages(images)
  }
}

function handlePickImages(event: Event) {
  const input = event.target as HTMLInputElement
  const files = input.files ? Array.from(input.files) : []
  input.value = ''
  if (files.length) void uploadPastedImages(files)
}

function removeDraftImage(idx: number) {
  draftImagePaths.value.splice(idx, 1)
  saveLocalCacheNow()
}

async function markDoneThrough(chain: QaChain, nodeId: string) {
  const targetIdx = chain.nodes.findIndex(n => n.id === nodeId)
  if (targetIdx < 0) return
  for (let i = 0; i <= targetIdx; i++) {
    const n = chain.nodes[i]
    if (n) n.done = true
  }
  saveLocalCacheNow()
  await syncToServerSilent()
}

async function restoreDoneNodes(chain: QaChain) {
  let changed = false
  for (const n of chain.nodes) {
    if (n.done) {
      n.done = false
      changed = true
    }
  }
  if (!changed) return
  // 若恢复后链尾存在因旧逻辑产生的空草稿，自动移除
  const last = chain.nodes[chain.nodes.length - 1]
  if (last && last.role === 'U' && !last.submitted && !last.content.trim()) {
    chain.nodes.pop()
  }
  expandedDoneChains.value[chain.id] = false
  saveLocalCacheNow()
  await syncToServerSilent()
}

async function syncToServerSilent() {
  const sid = props.sessionId
  if (!sid || !doc.value || syncing.value) return
  syncing.value = true
  try {
    const res = await api.syncSessionQa(sid, {
      base_rev: doc.value.rev,
      chains: doc.value.chains,
    })
    doc.value = res.doc
    qaPath.value = res.path || qaPath.value
    saveLocalCacheNow()
  } catch (err) {
    errorText.value = err instanceof Error ? err.message : '同步 QA 状态失败'
  } finally {
    syncing.value = false
  }
}

async function handleSendToAgent() {
  const sid = props.sessionId
  if (!sid || !doc.value || sending.value || sessionRunning.value) return

  // 过滤掉内容为空的未提交草稿节点
  for (let i = doc.value.chains.length - 1; i >= 0; i--) {
    const c = doc.value.chains[i]!
    c.nodes = c.nodes.filter(n => n.submitted || n.content.trim().length > 0)
    if (c.nodes.length === 0) {
      doc.value.chains.splice(i, 1)
    } else if (!c.title) {
      c.title = c.nodes[0]?.content.trim().split('\n')[0]?.replace(/^#+\s*/, '').slice(0, 32) || c.id
    }
  }

  if (!hasPendingToSend()) {
    errorText.value = '当前没有可发送给 Agent 的待回复问题'
    return
  }

  sending.value = true
  errorText.value = ''
  try {
    const res = await api.sendSessionQa(sid, {
      base_rev: doc.value.rev,
      chains: doc.value.chains,
      include_tool_details: store.showToolDiffDetails,
      image_paths: draftImagePaths.value,
    })
    doc.value = res.doc
    qaPath.value = res.path || qaPath.value
    draftImagePaths.value = []
    saveLocalCacheNow()
    emit('close')
  } catch (err) {
    errorText.value = err instanceof Error ? err.message : '发送 QA 失败'
  } finally {
    sending.value = false
  }
}

function handleClose() {
  saveLocalCacheNow()
  errorText.value = ''
  emit('close')
}

function handleKeydown(event: KeyboardEvent) {
  if (!props.sessionId) return
  if (event.key === 'Alt') {
    altPeeking.value = true
    return
  }
  if (event.key === 'F5' || ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'r')) {
    event.preventDefault()
    event.stopPropagation()
    return
  }
  if (event.key === 'Escape') {
    event.preventDefault()
    handleClose()
  }
}

function handleKeyup(event: KeyboardEvent) {
  if (event.key === 'Alt') {
    altPeeking.value = false
  }
}

function resetAltPeeking() {
  altPeeking.value = false
}

function handleVisibilityChange() {
  if (document.visibilityState === 'hidden') {
    saveLocalCacheNow()
  }
}

watch(
  () => props.sessionId,
  sid => {
    errorText.value = ''
    if (sid) {
      altPeeking.value = false
      window.addEventListener('keydown', handleKeydown, true)
      window.addEventListener('keyup', handleKeyup, true)
      window.addEventListener('blur', resetAltPeeking)
      window.addEventListener('beforeunload', saveLocalCacheNow)
      window.addEventListener('agy:flush-drafts', saveLocalCacheNow)
      document.addEventListener('visibilitychange', handleVisibilityChange)
      void fetchLatestFromServer()
    } else {
      altPeeking.value = false
      window.removeEventListener('keydown', handleKeydown, true)
      window.removeEventListener('keyup', handleKeyup, true)
      window.removeEventListener('blur', resetAltPeeking)
      window.removeEventListener('beforeunload', saveLocalCacheNow)
      window.removeEventListener('agy:flush-drafts', saveLocalCacheNow)
      document.removeEventListener('visibilitychange', handleVisibilityChange)
    }
  },
  { immediate: true },
)

onBeforeUnmount(() => {
  if (saveTimer !== undefined) window.clearTimeout(saveTimer)
  saveLocalCacheNow()
  window.removeEventListener('keydown', handleKeydown, true)
  window.removeEventListener('keyup', handleKeyup, true)
  window.removeEventListener('blur', resetAltPeeking)
  window.removeEventListener('beforeunload', saveLocalCacheNow)
  window.removeEventListener('agy:flush-drafts', saveLocalCacheNow)
  document.removeEventListener('visibilitychange', handleVisibilityChange)
})
</script>

<template>
  <div
    v-if="sessionId"
    class="fixed inset-0 z-50 flex items-center justify-center p-3 transition-opacity duration-100 sm:p-6"
    :class="altPeeking ? 'pointer-events-none opacity-0' : 'bg-slate-950/35 backdrop-blur-[2px] opacity-100'"
    @click.self="handleClose"
  >
    <div
      role="dialog"
      aria-modal="true"
      aria-label="QA 链式问答面板"
      class="flex max-h-[88vh] w-full max-w-4xl flex-col overflow-hidden rounded-3xl border border-slate-200/90 bg-white/95 shadow-2xl backdrop-blur-xl"
    >
      <!-- 顶部栏 -->
      <div class="flex flex-wrap items-center justify-between gap-2 border-b border-slate-200/80 px-4 py-3">
        <div class="flex min-w-0 items-center gap-2">
          <span class="inline-flex min-w-11 items-center justify-center rounded-full bg-indigo-600 px-3 py-0.5 text-xs font-bold text-white">QA</span>
          <h2 class="truncate text-sm font-semibold text-slate-800">
            {{ session?.title || sessionId }}
          </h2>
          <span v-if="doc" class="text-[11px] text-slate-400">rev {{ doc.rev }}</span>
        </div>

        <div class="flex items-center gap-1.5">
          <button
            type="button"
            class="inline-flex items-center gap-1 rounded-full border border-slate-200 bg-white px-2.5 py-1 text-xs font-medium text-slate-700 hover:bg-slate-50"
            @click="createNewChain"
          >
            <Plus :size="13" />
            新建分组
          </button>
          <input ref="imageFileInput" type="file" multiple accept="image/*" hidden @change="handlePickImages" />
          <button
            type="button"
            :disabled="loading"
            title="从服务端刷新最新 QA"
            class="grid size-7 place-items-center rounded-full border border-slate-200 bg-white text-slate-600 hover:bg-slate-50 disabled:opacity-40"
            @click="fetchLatestFromServer"
          >
            <RefreshCw :size="13" :class="{ 'animate-spin': loading }" />
          </button>
          <button
            type="button"
            :disabled="sending || sessionRunning || loading"
            :title="sessionRunning ? '当前会话正在运行中，请等待本轮结束' : '提交并发送给 Agent'"
            class="inline-flex items-center gap-1 rounded-full bg-indigo-600 px-3 py-1 text-xs font-medium text-white hover:bg-indigo-700 disabled:cursor-not-allowed disabled:opacity-45"
            @click="handleSendToAgent"
          >
            <Send :size="12" />
            {{ sending ? '发送中…' : '发送给 Agent' }}
          </button>
          <button
            type="button"
            aria-label="关闭 QA 面板"
            class="grid size-7 place-items-center rounded-full text-slate-500 hover:bg-slate-100 hover:text-slate-800"
            @click="handleClose"
          >
            <X :size="16" />
          </button>
        </div>
      </div>

      <!-- 错误提示 -->
      <div v-if="errorText" class="border-b border-red-200 bg-red-50 px-4 py-2 text-xs text-red-700">
        {{ errorText }}
      </div>

      <!-- 已附加图片胶囊栏 -->
      <div v-if="draftImagePaths.length" class="flex flex-wrap items-center gap-1.5 border-b border-slate-200/70 bg-slate-50/70 px-4 py-2">
        <span class="text-[11px] font-medium text-slate-500">本轮附图：</span>
        <div
          v-for="(imgPath, idx) in draftImagePaths"
          :key="imgPath"
          class="inline-flex max-w-full items-center gap-1 rounded-full bg-indigo-50 py-0.5 pl-2.5 pr-1 text-[11px] text-indigo-800 ring-1 ring-indigo-200/80"
        >
          <span class="max-w-52 truncate">图片{{ idx + 1 }}: {{ imgPath.split('/').pop() }}</span>
          <button
            type="button"
            title="移除图片"
            class="grid size-4 place-items-center rounded-full text-indigo-600 hover:bg-indigo-200/60"
            @click="removeDraftImage(idx)"
          >
            <X :size="11" />
          </button>
        </div>
      </div>

      <!-- 主体列表 -->
      <div class="flex-1 space-y-4 overflow-y-auto p-4">
        <div v-if="loading && !doc" class="py-12 text-center text-xs text-slate-400">
          正在拉取最新 QA 文档…
        </div>

        <div v-else-if="!doc || doc.chains.length === 0" class="py-12 text-center text-xs text-slate-400">
          当前会话暂无 QA 分组，点击右上角「新建分组」开始。
        </div>

        <!-- 分组卡片列表（使用主题卡片配色，空白区延用透明背景） -->
        <section
          v-for="chain in doc?.chains || []"
          :key="chain.id"
          class="rounded-2xl border p-3.5 shadow-xs"
          style="background: var(--theme-surface); border-color: var(--theme-border); color: var(--theme-text);"
        >
          <div class="mb-2.5 flex flex-wrap items-center justify-between gap-2">
            <div class="flex min-w-0 flex-1 items-center gap-2">
              <span
                class="rounded-md px-1.5 py-0.5 font-mono text-[11px] font-semibold"
                style="background: var(--theme-surface-soft); color: var(--theme-text-muted); border: 1px solid var(--theme-border);"
              >
                {{ chain.id }}
              </span>
              <input
                v-model="chain.title"
                type="text"
                placeholder="分组标题（自动取首行）"
                class="min-w-0 flex-1 truncate rounded-md bg-transparent px-1 py-0.5 text-xs font-semibold focus:outline-none focus:ring-1 focus:ring-indigo-400"
                style="color: var(--theme-text);"
                @input="scheduleSaveLocalCache"
              />
            </div>
          </div>

          <!-- Git-log 正序时间轴（旧在上、新在下） -->
          <div class="relative pl-5">
            <!-- 纵向连接线 -->
            <div class="pointer-events-none absolute top-2 bottom-2 left-[7px] w-[2px] bg-sky-500/45" />

            <!-- 已完结节点统一折叠为一个节点（位于顶部，带整体恢复按钮） -->
            <div v-if="getDoneNodes(chain).length > 0" class="relative pb-3">
              <span class="absolute -left-[18px] top-2.5 size-3 rounded-full" style="background: var(--theme-text-muted);" />
              <div
                class="flex items-center justify-between gap-2 rounded-xl border border-dashed px-3 py-1.5"
                style="background: var(--theme-surface-soft); border-color: var(--theme-border); color: var(--theme-text-muted);"
              >
                <button
                  type="button"
                  class="flex min-w-0 flex-1 items-center gap-1.5 text-left text-[11px] font-medium hover:opacity-90"
                  @click="expandedDoneChains[chain.id] = !expandedDoneChains[chain.id]"
                >
                  <ChevronDown v-if="expandedDoneChains[chain.id]" :size="13" />
                  <ChevronRight v-else :size="13" />
                  <span>已完结 {{ getDoneNodes(chain).length }} 条</span>
                </button>
                <button
                  type="button"
                  title="整体恢复本组所有已完结节点"
                  class="inline-flex shrink-0 items-center gap-1 rounded-full border px-2 py-0.5 text-[10px] font-medium transition hover:opacity-90"
                  style="background: var(--theme-surface); border-color: var(--theme-border); color: var(--theme-text);"
                  @click.stop="restoreDoneNodes(chain)"
                >
                  <RotateCcw :size="10" />
                  恢复
                </button>
              </div>

              <div v-if="expandedDoneChains[chain.id]" class="mt-2 space-y-2">
                <div
                  v-for="dnode in getDoneNodes(chain)"
                  :key="dnode.id"
                  class="relative overflow-hidden rounded-xl py-2 pl-3.5 pr-3 text-xs opacity-75"
                  style="background: var(--theme-surface-soft); color: var(--theme-text-muted);"
                >
                  <span
                    aria-hidden="true"
                    class="pointer-events-none absolute inset-y-0 left-0 w-[3px]"
                    style="background: var(--theme-text-muted);"
                  />
                  <div class="mb-1 flex items-center gap-1.5">
                    <span
                      class="rounded px-1.5 py-0.5 font-mono text-[10px] font-semibold"
                      style="background: var(--theme-surface); color: var(--theme-text);"
                    >
                      {{ dnode.role }}
                    </span>
                    <span class="font-mono text-[10px] opacity-80">{{ dnode.id }}</span>
                    <span class="text-[10px] opacity-80">已完结</span>
                  </div>
                  <div
                    class="md break-words text-xs leading-relaxed"
                    v-html="renderMarkdown(dnode.content)"
                  />
                </div>
              </div>
            </div>

            <!-- 未完结节点（正序：新节点显示在底部，User 与 Agent 均采用四边圆角引用式卡片结构） -->
            <div
              v-for="(node, idx) in getActiveNodes(chain)"
              :key="node.id"
              class="relative pb-3 last:pb-0"
            >
              <!-- 节点圆点：最底部的最新节点为双圈实心点 -->
              <span
                class="absolute -left-[19px] top-1.5 flex size-3.5 items-center justify-center rounded-full"
                :style="
                  idx === getActiveNodes(chain).length - 1
                    ? 'border: 2px solid var(--theme-accent); background: var(--theme-surface);'
                    : 'background: var(--theme-accent);'
                "
              >
                <span
                  v-if="idx === getActiveNodes(chain).length - 1"
                  class="size-1.5 rounded-full"
                  style="background: var(--theme-accent);"
                />
              </span>

              <div
                class="relative overflow-hidden rounded-xl py-2 pl-3.5 pr-3 text-xs"
                :style="
                  node.role === 'U'
                    ? 'background: var(--theme-prompt-bg); color: var(--theme-text);'
                    : 'background: var(--term-quote-bg); color: var(--theme-text);'
                "
              >
                <span
                  aria-hidden="true"
                  class="pointer-events-none absolute inset-y-0 left-0 w-[3px]"
                  :style="
                    node.role === 'U'
                      ? 'background: var(--theme-prompt-bar);'
                      : 'background: var(--term-quote-bar);'
                  "
                />
                <div class="mb-1 flex items-center justify-between gap-2">
                  <div class="flex items-center gap-1.5">
                    <span
                      class="rounded px-1.5 py-0.5 font-mono text-[10px] font-bold"
                      :style="
                        node.role === 'U'
                          ? 'background: var(--theme-prompt-badge-bg); color: var(--theme-prompt-badge-text);'
                          : 'background: var(--term-quote-bar); color: #0f172a;'
                      "
                    >
                      {{ node.role }}
                    </span>
                    <span class="font-mono text-[10px]" style="color: var(--theme-text-muted);">{{ node.id }}</span>
                  </div>
                  <div class="flex items-center gap-1">
                    <button
                      v-if="node.role === 'U' && !node.submitted"
                      type="button"
                      :disabled="uploadingImage"
                      title="附加图片（也可在输入框中直接粘贴图片）"
                      class="inline-flex items-center gap-1 rounded-full border px-2 py-0.5 text-[10px] font-medium transition hover:opacity-90 disabled:opacity-45"
                      style="background: var(--theme-surface); border-color: var(--theme-border); color: var(--theme-text);"
                      @click="imageFileInput?.click()"
                    >
                      <ImagePlus :size="11" />
                      {{ uploadingImage ? '上传中…' : '图片' }}
                    </button>
                    <button
                      v-if="node.role === 'U' && !node.submitted"
                      type="button"
                      title="删除此草稿"
                      class="rounded p-0.5 text-red-400 hover:bg-red-500/15"
                      @click="removeDraftFromChain(chain)"
                    >
                      <Trash2 :size="12" />
                    </button>
                    <button
                      v-if="node.submitted"
                      type="button"
                      title="标记本条及之前所有节点为已完结"
                      class="inline-flex items-center gap-0.5 rounded-full border px-2 py-0.5 text-[10px] font-medium transition hover:opacity-90"
                      style="background: var(--theme-surface); border-color: var(--theme-border); color: var(--theme-text-muted);"
                      @click="markDoneThrough(chain, node.id)"
                    >
                      <Check :size="10" />
                      完结
                    </button>
                  </div>
                </div>

                <!-- 未提交草稿：直接内联编辑、自动保存、支持 Emacs 快捷键与图片粘贴 -->
                <textarea
                  v-if="node.role === 'U' && !node.submitted"
                  v-model="node.content"
                  :data-qa-draft="`${chain.id}:${node.id}`"
                  rows="3"
                  placeholder="输入问题内容（支持 Markdown、Emacs 快捷键与粘贴图片）…"
                  class="block max-h-60 w-full resize-y overflow-y-auto rounded-lg border px-2.5 py-1.5 text-xs leading-relaxed focus:outline-none focus:ring-1 focus:ring-indigo-400"
                  style="background: var(--theme-surface); border-color: var(--theme-border); color: var(--theme-text);"
                  @input="handleDraftInput(chain, node)"
                  @keydown="handleDraftKeydown($event)"
                  @paste="handleDraftPaste"
                />
                <!-- 已提交节点：Markdown 渲染 -->
                <div
                  v-else
                  class="md break-words text-xs leading-relaxed"
                  v-html="renderMarkdown(node.content)"
                />
              </div>
            </div>
          </div>

          <!-- 追加按钮位于分组底部 -->
          <div v-if="canAppendDraft(chain)" class="mt-3 flex justify-end">
            <button
              type="button"
              class="inline-flex items-center gap-1 rounded-full border px-3 py-1 text-[11px] font-medium transition hover:opacity-90"
              style="background: var(--theme-accent-soft); border-color: var(--theme-accent-border); color: var(--theme-accent-text);"
              @click="appendDraftNode(chain)"
            >
              <Plus :size="12" />
              追加
            </button>
          </div>
        </section>
      </div>
    </div>
  </div>
</template>
