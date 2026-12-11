import type { StoredTurn } from '../types'
import { normalizeForTTS } from './audioPlayer'

export interface TtsFilterOptions {
  skip_code_blocks: boolean
  skip_urls: boolean
  speak_link_text: boolean
  path_filename_only: boolean
}

export interface TurnBlock {
  index: number
  section: 'thinking' | 'content'
  kind: 'thinking' | 'text' | 'code'
  markdown: string
  speechSegments: string[]
  closed: boolean
  playable: boolean
}

export function prepareTextForTts(raw: string, opts: TtsFilterOptions): string {
  let text = raw
  if (opts.skip_code_blocks) {
    text = text.replace(/```[\s\S]*?```/g, ' ').replace(/`[^`\n]+`/g, ' ')
  }
  text = text.replace(/\[([^\]]+)\]\((https?:\/\/[^\s)]+|file:\/\/[^\s)]+)\)/g, (_m, label: string, url: string) => {
    if (opts.speak_link_text) return label
    if (opts.skip_urls) return ' '
    return `${label} ${url}`
  })
  if (opts.skip_urls) {
    text = text.replace(/https?:\/\/[^\s)>"']+/g, ' ')
  }
  if (opts.path_filename_only) {
    text = text.replace(/(?:~\/|\/(?:[\w.@-]+\/)+)([\w.@-]+(?:#L\d+(?:-L\d+)?)?)/g, '$1')
  }
  return text
}

export function splitSegmentsForPlay(raw: string, opts: TtsFilterOptions): string[] {
  const prepared = prepareTextForTts(raw, opts)
  const result: string[] = []
  for (const paragraph of prepared.split(/\n+/)) {
    let chars = Array.from(normalizeForTTS(paragraph))
    while (chars.length) {
      let end = Math.min(180, chars.length)
      if (chars.length > 180) {
        let boundary = -1
        for (let i = end - 1; i >= 0; i--) {
          if (
            /[。！？；.!?;]/.test(chars[i]!) &&
            !(chars[i] === '.' && /\d/.test(chars[i - 1] || '') && /\d/.test(chars[i + 1] || ''))
          ) {
            boundary = i + 1
            break
          }
        }
        if (boundary < 0) {
          for (let i = end - 1; i >= 0; i--) {
            if (/[，、,]/.test(chars[i]!)) {
              boundary = i + 1
              break
            }
          }
        }
        if (boundary > 0) end = boundary
      }
      const segment = chars.slice(0, end).join('').trim()
      chars = chars.slice(end)
      if (segment) {
        const previous = result[result.length - 1]
        if (
          previous &&
          (Array.from(previous).length < 20 || Array.from(segment).length < 20) &&
          Array.from(previous).length + Array.from(segment).length + 1 <= 180
        ) {
          result[result.length - 1] += ` ${segment}`
        } else {
          result.push(segment)
        }
      }
    }
  }
  return result
}

interface RawChunk {
  kind: 'code' | 'paragraph'
  markdown: string
  closed: boolean
}

function splitMarkdownToRawChunks(raw: string, sectionClosed: boolean): RawChunk[] {
  const normalized = raw.replace(/\r\n/g, '\n')
  if (!normalized.trim()) return []

  const chunks: RawChunk[] = []
  const lines = normalized.split('\n')
  let inCode = false
  let fence = ''
  let codeLines: string[] = []
  let textLines: string[] = []

  const flushText = (closed: boolean) => {
    const joined = textLines.join('\n')
    textLines = []
    if (!joined.trim()) return
    const parts = joined.split(/\n{2,}/)
    const endsWithBlankLine = /\n\s*\n\s*$/.test(joined)
    for (let i = 0; i < parts.length; i++) {
      const md = parts[i]!.trim()
      if (!md) continue
      const isLast = i === parts.length - 1
      const partClosed = !isLast || closed || endsWithBlankLine
      chunks.push({ kind: 'paragraph', markdown: md, closed: partClosed })
    }
  }

  for (let i = 0; i < lines.length; i++) {
    const line = lines[i]!
    const trimmed = line.trimStart()
    if (!inCode) {
      const m = /^(`{3,}|~{3,})/.exec(trimmed)
      if (m) {
        flushText(true)
        inCode = true
        fence = m[1]![0]!.repeat(m[1]!.length)
        codeLines = [line]
        continue
      }
      textLines.push(line)
    } else {
      codeLines.push(line)
      if (trimmed.startsWith(fence) && trimmed.slice(fence.length).trim() === '') {
        chunks.push({ kind: 'code', markdown: codeLines.join('\n'), closed: true })
        codeLines = []
        inCode = false
        fence = ''
      }
    }
  }

  if (inCode && codeLines.length) {
    chunks.push({ kind: 'code', markdown: codeLines.join('\n'), closed: sectionClosed })
  } else {
    flushText(sectionClosed)
  }

  return chunks
}

/**
 * 将单轮对话切分为有序的可视/可播段落块（思考摘要块 + 正文块）。
 * 运行中卡片仅将已闭合的完整段落标记为 playable，未闭合的流式尾部暂不进入播放游标。
 */
export function buildTurnBlocks(
  turn: StoredTurn,
  opts: {
    includeThinking: boolean
    thinkingText?: string
    filterOptions: TtsFilterOptions
  },
): TurnBlock[] {
  const blocks: TurnBlock[] = []
  const isTurnFinished = turn.status !== 'running'
  const hasResponse = Boolean(turn.response_text && turn.response_text.trim())

  if (opts.includeThinking) {
    const rawThinking = (opts.thinkingText ?? turn.thinking_text ?? '').trim()
    if (rawThinking) {
      const thinkingClosed = isTurnFinished || hasResponse
      const rawChunks = splitMarkdownToRawChunks(rawThinking, thinkingClosed)
      for (const chunk of rawChunks) {
        const speechSegments =
          chunk.kind === 'code' && opts.filterOptions.skip_code_blocks
            ? []
            : splitSegmentsForPlay(chunk.markdown, opts.filterOptions)
        blocks.push({
          index: blocks.length,
          section: 'thinking',
          kind: chunk.kind === 'code' ? 'code' : 'thinking',
          markdown: chunk.markdown,
          speechSegments,
          closed: chunk.closed,
          playable: chunk.closed && speechSegments.length > 0,
        })
      }
    }
  }

  const rawResponse = turn.response_text ?? ''
  if (rawResponse.trim()) {
    const rawChunks = splitMarkdownToRawChunks(rawResponse, isTurnFinished)
    for (const chunk of rawChunks) {
      const speechSegments =
        chunk.kind === 'code' && opts.filterOptions.skip_code_blocks
          ? []
          : splitSegmentsForPlay(chunk.markdown, opts.filterOptions)
      blocks.push({
        index: blocks.length,
        section: 'content',
        kind: chunk.kind === 'code' ? 'code' : 'text',
        markdown: chunk.markdown,
        speechSegments,
        closed: chunk.closed,
        playable: chunk.closed && speechSegments.length > 0,
      })
    }
  }

  return blocks
}
