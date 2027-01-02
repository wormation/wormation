import DOMPurify from 'dompurify'
import { Marked } from 'marked'

const markdown = new Marked({
  breaks: true,
  renderer: {
    html({ text }) {
      return text.replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('>', '&gt;')
    },
    image({ text }) {
      return this.text({ type: 'text', raw: text, text: text || 'Image' })
    },
  },
})

export function safeLink(value: string) {
  return /^(https?:\/\/|mailto:)/i.test(value) && URL.canParse(value)
}

function sanitizedBody(text: string, note: boolean) {
  if (!DOMPurify.isSupported) return null
  try {
    const body = DOMPurify.sanitize(markdown.parse(text, { async: false }), {
      RETURN_DOM: true,
      ALLOWED_TAGS: [
        'a', 'blockquote', 'br', 'code', 'del', 'em', 'h1', 'h2', 'h3', 'h4', 'h5', 'h6', 'hr',
        'input', 'li', 'ol', 'p', 'pre', 'strong', 'table', 'tbody', 'td', 'th', 'thead', 'tr', 'ul',
      ],
      ALLOWED_ATTR: ['align', 'checked', 'disabled', 'href', 'start', 'title', 'type'],
    })
    if (!body) return null
    if (note) {
      for (const link of body.querySelectorAll('a')) {
        if (!safeLink(link.getAttribute('href') ?? '')) {
          link.replaceWith(...link.childNodes)
          continue
        }
        link.target = '_blank'
        link.rel = 'noopener noreferrer'
        link.className = 'nodrag nopan'
      }
      for (const input of body.querySelectorAll('input')) input.disabled = true
    }
    return body
  } catch {
    return null
  }
}

export function renderMarkdown(text: string, note = false) {
  return sanitizedBody(text, note)?.innerHTML ?? null
}

/** Preserve word boundaries when flattening blocks for a plain-text tooltip. */
export function markdownPreview(text: string) {
  const body = sanitizedBody(text, true)
  for (const el of body?.querySelectorAll('p,li,br,h1,h2,h3,h4,h5,h6,pre,td,th') ?? []) el.after(' ')
  const plain = (body?.textContent || text).replace(/\s+/g, ' ').trim()
  const chars = Array.from(plain)
  return chars.length > 240 ? `${chars.slice(0, 239).join('')}…` : plain
}
