import DOMPurify from 'dompurify'
import { marked } from 'marked'

function escapeHtmlToken(raw: string): string {
  return raw.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;')
}

marked.use({
  gfm: true,
  breaks: true,
  renderer: {
    html(token) {
      const raw = typeof token === 'string' ? token : token.text
      return escapeHtmlToken(raw)
    },
  },
})

DOMPurify.addHook('afterSanitizeAttributes', node => {
  if (node.tagName === 'A') {
    const href = node.getAttribute('href') || ''
    if (/^https?:\/\//i.test(href)) {
      node.setAttribute('target', '_blank')
      node.setAttribute('rel', 'noopener noreferrer')
    }
  }
})

/** 将 Markdown 文本安全渲染为经过 DOMPurify 净化的 HTML。 */
export function renderMarkdown(source: string): string {
  if (!source) return ''
  const rawHtml = marked.parse(source, { async: false }) as string
  return DOMPurify.sanitize(rawHtml, {
    USE_PROFILES: { html: true },
    FORBID_TAGS: ['form', 'input', 'textarea', 'select', 'button', 'option'],
  })
}
