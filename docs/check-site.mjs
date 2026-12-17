import { existsSync, readdirSync, readFileSync } from 'node:fs'
import { dirname, join, normalize, relative } from 'node:path'
import assert from 'node:assert/strict'

const site = 'build/site'
export const preview = `${site}/wormation/next`
export const ledger = JSON.parse(readFileSync('legacy-pages.json', 'utf8'))

export function check() {
  const documents = new Map()
  const links = new Map()
  for (const name of readdirSync(preview, { recursive: true })) {
    if (!name.endsWith('.html')) continue
    const file = join(preview, name)
    const html = readFileSync(file, 'utf8')
    documents.set(file, html)
    const outgoing = new Set()
    links.set(file, outgoing)
    assert(!html.includes('class="unresolved"'), `${name}: unresolved xref`)
    for (const [, url] of html.matchAll(/(?:href|src)="([^"]*)"/g)) {
      if (!url || /^(?:[a-z]+:|\/\/)/i.test(url)) continue
      const [path, fragment] = url.split('#')
      const clean = decodeURIComponent(path.split('?')[0])
      const target = clean ? normalize(join(clean.startsWith('/') ? site : dirname(file), clean)) : file
      assert(existsSync(target), `${name}: missing ${url}`)
      if (target.endsWith('.html')) outgoing.add(target)
      if (fragment && target.endsWith('.html')) {
        const content = documents.get(target) ?? readFileSync(target, 'utf8')
        assert(content.includes(`id="${decodeURIComponent(fragment)}"`), `${name}: missing anchor ${url}`)
      }
    }
  }
  const home = documents.get(`${preview}/index.html`)
  assert.equal(home.match(/data-depth="1"/g)?.length, 9, 'Overview and eight groups')
  for (const section of ['setup', 'development', 'architecture', 'marketplace', 'nodes', 'ai', 'use-cases', 'tutorials']) {
    assert(home.split('<article class="doc">')[1].includes(`href="${section}/index.html"`), `No home link: ${section}`)
  }
  for (const branch of ['software', 'system']) {
    const file = `architecture/${branch}/index.html`
    assert(home.includes(`href="${file}"`) && documents.get(`${preview}/${file}`).includes('class="mermaid"'), file)
  }
  const reachable = new Set([`${preview}/index.html`])
  for (const file of reachable) {
    for (const link of links.get(file) ?? []) if (documents.has(link)) reachable.add(link)
  }
  for (const [file, html] of documents) {
    if (html.includes('<article') && file !== `${preview}/plugins.html`) assert(reachable.has(file), `Unreachable: ${relative(preview, file)}`)
    assert(!html.includes('/js/vendor/highlight.js'), `${file}: still loads the client-side highlighter`)
  }
  const expressions = documents.get(`${preview}/development/expressions.html`)
  assert(expressions.includes('data-lang="expression"'), 'Expression examples lack a language label')
  for (const token of ['hljs-meta', 'hljs-variable', 'hljs-property']) {
    assert(expressions.includes(token), `Expression examples lack ${token} tokens`)
  }
  assert(expressions.includes('/js/site.js') && expressions.includes('/js/muench-dev.js'), 'Site scripts were removed with the highlighter')
  const manifest = documents.get(`${preview}/development/manifest.html`)
  assert(manifest.includes('data-lang="toml"'), 'TOML example lacks a language label')
  for (const token of ['hljs-section', 'hljs-attr', 'hljs-string', 'hljs-comment']) {
    assert(manifest.includes(token), `TOML example lacks ${token} tokens`)
  }
  const performance = documents.get(`${preview}/architecture/system/performance.html`)
  assert(performance.includes('data-lang="shell"'), 'Shell example lacks a language label')
  assert(performance.includes('<span class="hljs-attr">--clients</span>'), 'Shell example lacks option tokens')

  const versionRoot = `${site}/wormation`
  const published = readdirSync(versionRoot, { withFileTypes: true })
    .filter((entry) => entry.isDirectory() && entry.name !== 'next' && entry.name !== 'latest')
    .map((entry) => join(versionRoot, entry.name, 'tutorials/plugin-tutorial.html'))
    .filter((file) => existsSync(file) && readFileSync(file, 'utf8').includes('data-lang="toml"'))
  if (published.length) {
    const html = readFileSync(published[0], 'utf8')
    assert(html.includes('hljs-section') && html.includes('hljs-attr'), `${published[0]}: published TOML example was not highlighted`)
    assert(!html.includes('/js/vendor/highlight.js'), `${published[0]}: published page still loads the client-side highlighter`)
  }

  const searchIndex = readFileSync(`${preview}/search-index.js`, 'utf8')
  assert(searchIndex.includes('https://api.example.com/users/{{ $json.id }}'), 'Search index lost expression code text')

  let count = 0
  for (const [name, { page, fragments, routes }] of Object.entries(ledger)) {
    const old = documents.get(`${preview}/${name}.html`)
    const canonical = page.replace(/^ROOT\//, '')
    if (!routes && canonical !== name) assert(old.includes(`"${canonical}.html"+location.search+location.hash`), name)
    for (const id of fragments) {
      const target = routes?.[id] ?? canonical
      if (routes) assert(old.includes(`id="${id}"`) && old.includes(`href="${target}.html#${id}"`), `Missing route ${id}`)
      assert(documents.get(`${preview}/${target}.html`)?.includes(`id="${id}"`), `${name}#${id} lost`)
      count++
    }
  }
  const fixtures = `${preview}/tutorials/_attachments`
  for (const file of readdirSync(fixtures)) {
    assert(readFileSync(`${fixtures}/${file}`).equals(readFileSync(`../examples/node-smoke-tests/${file}`)), `Fixture drift: ${file}`)
  }
  console.log(`Checked ${documents.size} pages and aliases, ${count} legacy anchors and ${readdirSync(fixtures).length} fixtures`)
}
