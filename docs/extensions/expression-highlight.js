'use strict'

function escapeHtml(value) {
  return value
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;')
}

// Find the closing `}}` of a placeholder without being confused by strings or
// nested object literals. Returns -1 for malformed or unclosed placeholders.
function placeholderEnd(text, start) {
  let braces = 0
  for (let i = start; i < text.length; i++) {
    const char = text[i]
    if (char === '"' || char === "'") {
      const quote = char
      i++
      while (i < text.length && text[i] !== quote) {
        if (text[i] === '\\') i++
        i++
      }
      if (i >= text.length) return -1
      continue
    }
    if (char === '{') {
      braces++
    } else if (char === '}') {
      if (braces > 0) {
        braces--
      } else if (text[i + 1] === '}') {
        return i
      }
    }
  }
  return -1
}

function nextSignificant(text, start) {
  let i = start
  while (i < text.length && /\s/u.test(text[i])) i++
  return i < text.length ? text[i] : ''
}

function tokenizePlaceholder(text, push) {
  const stack = [{ kind: 'root', expectKey: false }]
  let previous = { kind: 'none', text: '' }
  let i = 0

  const current = () => stack[stack.length - 1]
  const emit = (className, value, kind = className || 'plain') => {
    push(className, value)
    previous = { kind, text: value }
  }

  while (i < text.length) {
    const char = text[i]

    if (char === '"' || char === "'") {
      const quote = char
      let end = i + 1
      while (end < text.length && text[end] !== quote) {
        if (text[end] === '\\') end++
        end++
      }
      const value = text.slice(i, Math.min(end + 1, text.length))
      emit('hljs-string', value)
      i += value.length
      continue
    }

    if (/\s/u.test(char)) {
      let end = i + 1
      while (end < text.length && /\s/u.test(text[end])) end++
      emit(null, text.slice(i, end), 'space')
      previous = { kind: 'none', text: '' }
      i = end
      continue
    }

    if (/\d/u.test(char)) {
      const match = /^\d+(?:\.\d+)?(?:[eE][+-]?\d+)?/u.exec(text.slice(i))
      emit('hljs-number', match[0])
      i += match[0].length
      continue
    }

    if (char === '$') {
      const match = /^\$[\p{L}\p{N}_$]*/u.exec(text.slice(i))
      emit('hljs-variable', match[0])
      i += match[0].length
      continue
    }

    if (/[\p{L}_]/u.test(char)) {
      const match = /^[\p{L}_][\p{L}\p{N}_$]*/u.exec(text.slice(i))
      const value = match[0]
      const after = i + value.length
      const next = nextSignificant(text, after)
      if (value === 'true' || value === 'false' || value === 'null') {
        emit('hljs-literal', value)
      } else if (next === '(') {
        emit('hljs-title', value)
      } else if (current().kind === 'object' && current().expectKey && next === ':') {
        current().expectKey = false
        emit('hljs-property', value)
      } else if (previous.kind === 'dot') {
        emit('hljs-property', value)
      } else {
        emit(null, value, 'identifier')
      }
      i = after
      continue
    }

    if ('+-*/%?!<>=&|:'.includes(char)) {
      let end = i + 1
      while (end < text.length && '+-*/%?!<>=&|:'.includes(text[end])) end++
      emit('hljs-operator', text.slice(i, end))
      i = end
      continue
    }

    if ('{}[]().,'.includes(char)) {
      if (char === '{') {
        stack.push({ kind: 'object', expectKey: true })
      } else if (char === '(' || char === '[') {
        stack.push({ kind: 'other', expectKey: false })
      } else if (char === '}' || char === ')' || char === ']') {
        if (stack.length > 1) stack.pop()
      } else if (char === ',' && current().kind === 'object') {
        current().expectKey = true
      }
      emit('hljs-punctuation', char, char === '.' ? 'dot' : 'punctuation')
      i++
      continue
    }

    emit(null, char, 'other')
    i++
  }
}

function highlightExpression(source) {
  const parts = []
  let plain = ''
  const flush = () => {
    if (!plain) return
    parts.push(escapeHtml(plain))
    plain = ''
  }
  const push = (className, value) => {
    if (!className) {
      plain += value
      return
    }
    flush()
    parts.push(`<span class="${className}">${escapeHtml(value)}</span>`)
  }

  let i = 0
  while (i < source.length) {
    const open = source.indexOf('{{', i)
    if (open === -1) {
      push(null, source.slice(i))
      break
    }
    push(null, source.slice(i, open))
    const end = placeholderEnd(source, open + 2)
    if (end === -1) {
      push(null, source.slice(open))
      break
    }
    push('hljs-meta', '{{')
    tokenizePlaceholder(source.slice(open + 2, end), push)
    push('hljs-meta', '}}')
    i = end + 2
  }
  flush()
  return parts.join('')
}

module.exports = { escapeHtml, highlightExpression }