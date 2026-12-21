<script setup lang="ts">
import { nextTick, onBeforeUnmount, ref, watch } from 'vue'
import { ChevronDown, ChevronUp, Search, X } from 'lucide-vue-next'

const props = defineProps<{
  open: boolean
  focusTrigger?: number
  initialQuery?: string
}>()
const emit = defineEmits<{ close: [] }>()

const inputRef = ref<HTMLInputElement | null>(null)
const query = ref('')
const totalCount = ref(0)
const currentIndex = ref(0)
let marks: HTMLElement[] = []

function clearHighlights() {
  for (const mark of marks) {
    const parent = mark.parentNode
    if (!parent) continue
    parent.replaceChild(document.createTextNode(mark.textContent || ''), mark)
    parent.normalize()
  }
  marks = []
  totalCount.value = 0
  currentIndex.value = 0
}

function getSearchRoot(): HTMLElement | null {
  return document.querySelector<HTMLElement>('main')
}

function applyActiveMark(idx: number) {
  if (!marks.length) return
  const wrapped = ((idx % marks.length) + marks.length) % marks.length
  currentIndex.value = wrapped + 1
  marks.forEach((m, i) => {
    if (i === wrapped) {
      m.style.background = '#f59e0b'
      m.style.color = '#111827'
      m.style.outline = '2px solid #f59e0b'
      m.scrollIntoView({ behavior: 'smooth', block: 'center' })
    } else {
      m.style.background = 'rgba(250, 204, 21, 0.35)'
      m.style.color = 'inherit'
      m.style.outline = 'none'
    }
  })
}

function runSearch() {
  clearHighlights()
  const keyword = query.value.trim()
  if (!keyword) return
  const root = getSearchRoot()
  if (!root) return

  const lowerKey = keyword.toLowerCase()
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT, {
    acceptNode(node) {
      const parent = node.parentElement
      if (!parent) return NodeFilter.FILTER_REJECT
      const tag = parent.tagName
      if (tag === 'SCRIPT' || tag === 'STYLE' || tag === 'TEXTAREA' || tag === 'INPUT' || tag === 'MARK') {
        return NodeFilter.FILTER_REJECT
      }
      if (!node.nodeValue || !node.nodeValue.toLowerCase().includes(lowerKey)) {
        return NodeFilter.FILTER_SKIP
      }
      return NodeFilter.FILTER_ACCEPT
    },
  })

  const textNodes: Text[] = []
  let current: Node | null = walker.nextNode()
  while (current) {
    textNodes.push(current as Text)
    current = walker.nextNode()
  }

  for (const textNode of textNodes) {
    const text = textNode.nodeValue || ''
    const lowerText = text.toLowerCase()
    const frag = document.createDocumentFragment()
    let lastPos = 0
    let pos = lowerText.indexOf(lowerKey, lastPos)
    while (pos !== -1) {
      if (pos > lastPos) {
        frag.appendChild(document.createTextNode(text.slice(lastPos, pos)))
      }
      const mark = document.createElement('mark')
      mark.dataset.agySearchMark = '1'
      mark.style.borderRadius = '3px'
      mark.style.padding = '0 1px'
      mark.textContent = text.slice(pos, pos + keyword.length)
      frag.appendChild(mark)
      marks.push(mark)
      lastPos = pos + keyword.length
      pos = lowerText.indexOf(lowerKey, lastPos)
    }
    if (lastPos < text.length) {
      frag.appendChild(document.createTextNode(text.slice(lastPos)))
    }
    textNode.parentNode?.replaceChild(frag, textNode)
  }

  totalCount.value = marks.length
  if (marks.length > 0) {
    applyActiveMark(0)
  }
}

function jump(delta: 1 | -1) {
  if (!marks.length) return
  applyActiveMark(currentIndex.value - 1 + delta)
}

function handleKeydown(event: KeyboardEvent) {
  const key = event.key.toLowerCase()
  const ctrlOnly = event.ctrlKey && !event.altKey && !event.metaKey && !event.shiftKey
  if (ctrlOnly && (key === 'f' || event.code === 'KeyF')) {
    event.preventDefault()
    event.stopPropagation()
    inputRef.value?.focus()
    inputRef.value?.select()
    return
  }
  if (event.key === 'Escape') {
    event.preventDefault()
    event.stopPropagation()
    emit('close')
    return
  }
  if ((ctrlOnly && key === 'n') || (event.key === 'Enter' && !event.shiftKey)) {
    event.preventDefault()
    event.stopPropagation()
    jump(1)
    return
  }
  if ((ctrlOnly && key === 'p') || (event.key === 'Enter' && event.shiftKey)) {
    event.preventDefault()
    event.stopPropagation()
    jump(-1)
    return
  }
}

watch(
  () => [props.open, props.focusTrigger] as const,
  async ([open]) => {
    if (open) {
      if (props.initialQuery) {
        query.value = props.initialQuery
      }
      await nextTick()
      inputRef.value?.focus()
      inputRef.value?.select()
      if (query.value.trim()) runSearch()
    } else {
      inputRef.value?.blur()
      clearHighlights()
    }
  },
)

onBeforeUnmount(() => {
  clearHighlights()
})
</script>

<template>
  <div
    v-if="open"
    role="search"
    aria-label="页面搜索"
    class="fixed top-16 right-4 z-50 flex items-center gap-1.5 rounded-2xl border px-3 py-1.5 shadow-2xl backdrop-blur-xl"
    style="background: var(--theme-surface); border-color: var(--theme-border); color: var(--theme-text);"
    @keydown="handleKeydown"
  >
    <Search :size="14" class="shrink-0 opacity-60" />
    <input
      ref="inputRef"
      v-model="query"
      type="text"
      placeholder="搜索内容… (Ctrl+N/P 跳转)"
      class="w-44 bg-transparent text-xs focus:outline-none sm:w-56"
      style="color: var(--theme-text);"
      @input="runSearch"
    />
    <span class="shrink-0 font-mono text-[11px] tabular-nums" style="color: var(--theme-text-muted);">
      {{ totalCount > 0 ? `${currentIndex}/${totalCount}` : '0/0' }}
    </span>
    <button
      type="button"
      :disabled="totalCount === 0"
      title="上一个 (Ctrl+P)"
      aria-label="上一个匹配"
      class="grid size-6 place-items-center rounded-full hover:opacity-80 disabled:opacity-35"
      @click="jump(-1)"
    >
      <ChevronUp :size="14" />
    </button>
    <button
      type="button"
      :disabled="totalCount === 0"
      title="下一个 (Ctrl+N)"
      aria-label="下一个匹配"
      class="grid size-6 place-items-center rounded-full hover:opacity-80 disabled:opacity-35"
      @click="jump(1)"
    >
      <ChevronDown :size="14" />
    </button>
    <button
      type="button"
      title="关闭搜索 (Esc)"
      aria-label="关闭搜索"
      class="grid size-6 place-items-center rounded-full hover:opacity-80"
      @click="emit('close')"
    >
      <X :size="14" />
    </button>
  </div>
</template>
