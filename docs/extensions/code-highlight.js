'use strict'

const hljs = require('highlight.js/lib/core')
const { highlightExpression } = require('./expression-highlight')

const languages = {
  asciidoc: require('highlight.js/lib/languages/asciidoc'),
  bash: require('highlight.js/lib/languages/bash'),
  graphql: require('highlight.js/lib/languages/graphql'),
  ini: require('highlight.js/lib/languages/ini'),
  javascript: require('highlight.js/lib/languages/javascript'),
  json: require('highlight.js/lib/languages/json'),
  nginx: require('highlight.js/lib/languages/nginx'),
  properties: require('highlight.js/lib/languages/properties'),
  rust: require('highlight.js/lib/languages/rust'),
  sql: require('highlight.js/lib/languages/sql'),
  xml: require('highlight.js/lib/languages/xml'),
}

for (const [name, definition] of Object.entries(languages)) hljs.registerLanguage(name, definition)

const aliases = new Map([
  ['asciidoc', 'asciidoc'],
  ['bash', 'bash'],
  ['dotenv', 'properties'],
  ['expression', 'expression'],
  ['graphql', 'graphql'],
  ['javascript', 'javascript'],
  ['json', 'json'],
  ['nginx', 'nginx'],
  ['rust', 'rust'],
  ['shell', 'bash'],
  ['sql', 'sql'],
  ['toml', 'ini'],
  ['xml', 'xml'],
])
const plainLanguages = new Set(['text', 'plaintext', 'none'])
let parse5

async function loadParse5() {
  parse5 ??= import('parse5')
  return parse5
}

function resolveLanguage(label) {
  const normalized = String(label ?? '').trim().toLowerCase()
  if (plainLanguages.has(normalized)) return 'plain'
  return aliases.get(normalized) ?? null
}

function highlightCode(source, language) {
  const canonical = resolveLanguage(language)
  if (canonical === null) return { html: null, warning: `unsupported language "${language}"` }
  if (canonical === 'plain') return { html: null }
  try {
    if (canonical === 'expression') return { html: highlightExpression(source) }
    const { value } = hljs.highlight(source, { language: canonical, ignoreIllegals: true })
    return { html: value }
  } catch (error) {
    return { html: null, warning: `highlighting failed (${error.message})` }
  }
}

function attribute(node, name) {
  return node.attrs?.find((attr) => attr.name === name)?.value
}

function hasClass(node, name) {
  return (attribute(node, 'class') ?? '').split(/\s+/).includes(name)
}

function textContent(node) {
  if (node.nodeName === '#text') return node.value
  if (!node.childNodes) return ''
  return node.childNodes.map(textContent).join('')
}

async function transformHtml(html, { page = '', onWarning = () => {} } = {}) {
  const { parseFragment } = await loadParse5()
  const fragment = parseFragment(html, { sourceCodeLocationInfo: true })
  const replacements = []

  function visit(node) {
    if (node.tagName === 'pre' && hasClass(node, 'highlight')) {
      const code = node.childNodes?.find((child) => child.tagName === 'code')
      if (code) {
        const language = attribute(code, 'data-lang')
        if (language) {
          const result = highlightCode(textContent(code), language)
          if (result.warning) {
            onWarning(`${page ? `${page}: ` : ''}${result.warning}`)
          } else if (result.html !== null) {
            const start = code.sourceCodeLocation?.startTag?.endOffset
            const end = code.sourceCodeLocation?.endTag?.startOffset
            if (Number.isInteger(start) && Number.isInteger(end)) {
              replacements.push({ start, end, html: result.html })
            }
          }
        }
      }
    }
    node.childNodes?.forEach(visit)
  }

  visit(fragment)
  let output = html
  for (const replacement of replacements.sort((a, b) => b.start - a.start)) {
    output = output.slice(0, replacement.start) + replacement.html + output.slice(replacement.end)
  }
  return output
}

module.exports.register = function () {
  const logger = this.getLogger('antora')
  this.on('documentsConverted', async ({ contentCatalog }) => {
    for (const page of contentCatalog.getPages((candidate) => candidate.out && candidate.contents)) {
      const html = page.contents.toString('utf8')
      const output = await transformHtml(html, {
        page: page.path,
        onWarning: (warning) => logger.warn(warning),
      })
      if (output !== html) page.contents = Buffer.from(output)
    }
  })
}

module.exports.highlightCode = highlightCode
module.exports.transformHtml = transformHtml
module.exports.resolveLanguage = resolveLanguage
