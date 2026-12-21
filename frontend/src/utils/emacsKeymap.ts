import { ref } from 'vue'

const EMACS_KEY_STORAGE = 'agy-remote.emacs-keybindings'

function readEmacsPreference(): boolean {
  try {
    const raw = localStorage.getItem(EMACS_KEY_STORAGE)
    if (raw === '0' || raw === 'false') return false
    if (raw === '1' || raw === 'true') return true
  } catch {
    // 存储不可用时回退默认开启
  }
  return true
}

export const emacsKeybindingsEnabled = ref<boolean>(readEmacsPreference())

export function setEmacsKeybindingsEnabled(enabled: boolean): void {
  emacsKeybindingsEnabled.value = enabled
  try {
    localStorage.setItem(EMACS_KEY_STORAGE, enabled ? '1' : '0')
  } catch {
    // 忽略存储写入异常
  }
}

let killRingText = ''

function isWordChar(ch: string): boolean {
  return /[A-Za-z0-9_\u4e00-\u9fff]/.test(ch)
}

function findPrevWordBoundary(text: string, pos: number): number {
  let i = Math.max(0, Math.min(pos, text.length))
  while (i > 0 && !isWordChar(text[i - 1]!)) i--
  while (i > 0 && isWordChar(text[i - 1]!)) i--
  return i
}

function findNextWordBoundary(text: string, pos: number): number {
  let i = Math.max(0, Math.min(pos, text.length))
  const len = text.length
  while (i < len && !isWordChar(text[i]!)) i++
  while (i < len && isWordChar(text[i]!)) i++
  return i
}

function findPrevKillWordBoundary(text: string, pos: number): number {
  let i = Math.max(0, Math.min(pos, text.length))
  while (i > 0 && /\s/.test(text[i - 1]!)) i--
  if (i > 0 && isWordChar(text[i - 1]!)) {
    while (i > 0 && isWordChar(text[i - 1]!)) i--
  } else {
    while (i > 0 && !/\s/.test(text[i - 1]!) && !isWordChar(text[i - 1]!)) i--
  }
  return i
}

function lineBounds(text: string, pos: number): { start: number; end: number } {
  const prevNl = text.lastIndexOf('\n', Math.max(0, pos - 1))
  const start = prevNl === -1 ? 0 : prevNl + 1
  const nextNl = text.indexOf('\n', pos)
  const end = nextNl === -1 ? text.length : nextNl
  return { start, end }
}

function moveVertical(text: string, pos: number, delta: -1 | 1): number {
  const cur = lineBounds(text, pos)
  const col = pos - cur.start
  if (delta < 0) {
    if (cur.start === 0) return 0
    const prevEnd = cur.start - 1
    const prev = lineBounds(text, prevEnd)
    return Math.min(prev.start + col, prev.end)
  }
  if (cur.end >= text.length) return text.length
  const nextStart = cur.end + 1
  const next = lineBounds(text, nextStart)
  return Math.min(next.start + col, next.end)
}

function measureCaretOffsetTop(el: HTMLTextAreaElement, pos: number): { top: number; height: number } {
  const style = window.getComputedStyle(el)
  const lineHeight = parseFloat(style.lineHeight) || 24
  const mirror = document.createElement('div')
  mirror.style.position = 'fixed'
  mirror.style.visibility = 'hidden'
  mirror.style.pointerEvents = 'none'
  mirror.style.top = '-9999px'
  mirror.style.left = '-9999px'
  mirror.style.whiteSpace = 'pre-wrap'
  mirror.style.wordWrap = 'break-word'
  mirror.style.overflowWrap = 'break-word'
  mirror.style.boxSizing = style.boxSizing
  mirror.style.width = `${el.clientWidth}px`
  mirror.style.font = style.font
  mirror.style.letterSpacing = style.letterSpacing
  mirror.style.paddingTop = style.paddingTop
  mirror.style.paddingRight = style.paddingRight
  mirror.style.paddingBottom = style.paddingBottom
  mirror.style.paddingLeft = style.paddingLeft
  mirror.style.lineHeight = style.lineHeight

  const before = el.value.slice(0, pos)
  mirror.textContent = before
  const marker = document.createElement('span')
  marker.textContent = '\u200b'
  mirror.appendChild(marker)
  document.body.appendChild(mirror)
  const top = marker.offsetTop
  const height = marker.offsetHeight || lineHeight
  document.body.removeChild(mirror)
  return { top, height }
}

function scrollCaretIntoView(el: HTMLTextAreaElement): void {
  const run = () => {
    const pos = el.selectionEnd ?? el.value.length
    if (pos >= el.value.length) {
      el.scrollTop = el.scrollHeight
      return
    }
    const { top: caretTop, height } = measureCaretOffsetTop(el, pos)
    const caretBottom = caretTop + height
    const pad = 6
    if (caretBottom + pad > el.scrollTop + el.clientHeight) {
      el.scrollTop = caretBottom + pad - el.clientHeight
    } else if (caretTop - pad < el.scrollTop) {
      el.scrollTop = Math.max(0, caretTop - pad)
    }
  }
  if (typeof window !== 'undefined' && typeof window.requestAnimationFrame === 'function') {
    window.requestAnimationFrame(run)
  } else {
    run()
  }
}

function replaceRange(el: HTMLTextAreaElement, start: number, end: number, replacement: string): void {
  el.setSelectionRange(start, end)
  let ok = false
  try {
    ok = replacement
      ? document.execCommand('insertText', false, replacement)
      : document.execCommand('delete', false)
  } catch {
    ok = false
  }
  if (!ok) {
    el.setRangeText(replacement, start, end, 'end')
    el.dispatchEvent(new Event('input', { bubbles: true }))
  }
  scrollCaretIntoView(el)
}

/**
 * 为 textarea 提供类 Emacs 快捷键支持：
 * - 放行原生 Ctrl-Z/X/C/V、Ctrl-Shift-Z 与 Ctrl-(Shift)-Tab
 * - Ctrl-J 换行；其余未实现的 Ctrl-* / Alt-* 统一拦截不交给浏览器
 */
export function handleEmacsTextareaKeydown(
  event: KeyboardEvent,
  el: HTMLTextAreaElement,
): boolean {
  if (!emacsKeybindingsEnabled.value || event.isComposing || event.metaKey) return false
  const key = event.key.toLowerCase()
  const hasCtrl = event.ctrlKey && !event.altKey
  const hasAlt = event.altKey && !event.ctrlKey
  const ctrlOnly = hasCtrl && !event.shiftKey
  const altOnly = hasAlt && !event.shiftKey

  // Ctrl-Shift-A：全选当前输入框文本（供 xremap Super_L-a 映射使用，不与 Ctrl-A 移至行首冲突）
  if (hasCtrl && event.shiftKey && (key === 'a' || event.code === 'KeyA')) {
    event.preventDefault()
    el.select()
    return true
  }
  // 显式放行原生撤销/重做、复制/剪切/粘贴与全局标签切换
  if (hasCtrl && (key === 'z' || key === 'tab')) {
    return false
  }
  if (ctrlOnly && (key === 'c' || key === 'v' || key === 'x')) {
    return false
  }
  // 仅处理带 Ctrl 或 Alt 修饰的按键（纯方向键、回车、普通字符不在此处拦截）
  if (!event.ctrlKey && !event.altKey) return false
  // 忽略单独按下修饰键本身
  if (key === 'control' || key === 'alt' || key === 'shift' || key === 'meta') return false

  const text = el.value
  const start = el.selectionStart ?? text.length
  const end = el.selectionEnd ?? start
  const hasSelection = start !== end

  if (ctrlOnly) {
    switch (key) {
      case 'j': {
        event.preventDefault()
        replaceRange(el, start, end, '\n')
        return true
      }
      case 'a': {
        event.preventDefault()
        const { start: ls } = lineBounds(text, start)
        el.setSelectionRange(ls, ls)
        return true
      }
      case 'e': {
        event.preventDefault()
        const { end: le } = lineBounds(text, end)
        el.setSelectionRange(le, le)
        return true
      }
      case 'b': {
        event.preventDefault()
        const next = hasSelection ? start : Math.max(0, start - 1)
        el.setSelectionRange(next, next)
        return true
      }
      case 'f': {
        event.preventDefault()
        const next = hasSelection ? end : Math.min(text.length, end + 1)
        el.setSelectionRange(next, next)
        return true
      }
      case 'p': {
        event.preventDefault()
        const next = moveVertical(text, start, -1)
        el.setSelectionRange(next, next)
        return true
      }
      case 'n': {
        event.preventDefault()
        const next = moveVertical(text, end, 1)
        el.setSelectionRange(next, next)
        return true
      }
      case 'd': {
        event.preventDefault()
        if (hasSelection) replaceRange(el, start, end, '')
        else if (start < text.length) replaceRange(el, start, start + 1, '')
        return true
      }
      case 'h': {
        event.preventDefault()
        if (hasSelection) replaceRange(el, start, end, '')
        else if (start > 0) replaceRange(el, start - 1, start, '')
        return true
      }
      case 'k': {
        event.preventDefault()
        const { end: le } = lineBounds(text, start)
        const cutEnd = start === le && le < text.length ? le + 1 : le
        if (cutEnd > start) {
          killRingText = text.slice(start, cutEnd)
          replaceRange(el, start, cutEnd, '')
        }
        return true
      }
      case 'u': {
        event.preventDefault()
        const { start: ls } = lineBounds(text, start)
        const cutStart = hasSelection ? start : ls
        const cutEnd = hasSelection ? end : start
        if (cutEnd > cutStart) {
          killRingText = text.slice(cutStart, cutEnd)
          replaceRange(el, cutStart, cutEnd, '')
        }
        return true
      }
      case 'w': {
        event.preventDefault()
        const cutStart = hasSelection ? start : findPrevKillWordBoundary(text, start)
        const cutEnd = hasSelection ? end : start
        if (cutEnd > cutStart) {
          killRingText = text.slice(cutStart, cutEnd)
          replaceRange(el, cutStart, cutEnd, '')
        }
        return true
      }
      case 'y': {
        event.preventDefault()
        if (killRingText) {
          replaceRange(el, start, end, killRingText)
        }
        return true
      }
      default:
        // 其余未实现的 Ctrl+* 统一拦截不交给浏览器
        event.preventDefault()
        return true
    }
  }

  if (altOnly) {
    switch (key) {
      case 'b': {
        event.preventDefault()
        const next = findPrevWordBoundary(text, start)
        el.setSelectionRange(next, next)
        return true
      }
      case 'f': {
        event.preventDefault()
        const next = findNextWordBoundary(text, end)
        el.setSelectionRange(next, next)
        return true
      }
      case 'd': {
        event.preventDefault()
        const cutEnd = findNextWordBoundary(text, end)
        if (cutEnd > start) {
          killRingText = text.slice(start, cutEnd)
          replaceRange(el, start, cutEnd, '')
        }
        return true
      }
      default:
        // 其余未实现的 Alt+*（含原 Alt-Backspace）统一拦截不交给浏览器
        event.preventDefault()
        return true
    }
  }

  // 其他组合修饰键（含 Ctrl+Shift+* / Ctrl+Alt+* / Alt+Shift+*）统一拦截
  event.preventDefault()
  return true
}
