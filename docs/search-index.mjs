import { readdirSync, readFileSync, writeFileSync } from 'node:fs'
import { join, sep } from 'node:path'
import { parseFragment } from 'parse5'

// Index the rendered article, never the navigation, redirects or diagram source.
function sections(html, path) {
  const article = html.split('<article class="doc">')[1]?.split('</article>')[0]
  if (!article) return []
  const entries = []
  function visit(node) {
    if (['script', 'style', 'nav'].includes(node.tagName)) return
    if (node.attrs?.some(attr => attr.name === 'class' && attr.value === 'mermaid-diagram')) return
    if (node.nodeName === '#text') {
      if (entries.length) entries.at(-1).text += node.value
      return
    }
    const id = node.attrs?.find(attr => attr.name === 'id')?.value
    if (node.tagName === 'h1' || (id && /^h[2-4]$/.test(node.tagName))) {
      entries.push({ href: id ? `${path}#${id}` : path, text: '' })
      node.childNodes.forEach(visit)
      const entry = entries.at(-1)
      entry.heading = entry.text.trim()
      entry.text = ''
      return
    }
    node.childNodes?.forEach(visit)
  }
  visit(parseFragment(article))
  for (const entry of entries) {
    entry.title = entries[0].heading
    entry.text = entry.text.replace(/\s+/g, ' ').trim()
  }
  return entries
}

export function buildSearchIndexes(root) {
  for (const version of readdirSync(root, { withFileTypes: true })) {
    if (!version.isDirectory()) continue
    const dir = join(root, version.name)
    const index = readdirSync(dir, { recursive: true }).filter(name => name.endsWith('.html')).sort()
      .flatMap(name => sections(readFileSync(join(dir, name), 'utf8'), name.split(sep).join('/')))
    if (!index.length) throw new Error(`Empty search index for ${version.name}`)
    // A classic script also works when opening the preview directly via file://.
    writeFileSync(join(dir, 'search-index.js'), `window.wormationSearchIndex = ${JSON.stringify(index)}\n`)
  }
}
