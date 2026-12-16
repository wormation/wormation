import { execFileSync } from 'node:child_process'
import { readFileSync, writeFileSync } from 'node:fs'
import { check, ledger, preview } from './check-site.mjs'
import { buildSearchIndexes } from './search-index.mjs'

execFileSync('antora', ['--clean', '--log-failure-level', 'error', 'antora-playbook.yml', ...process.argv.slice(2)], { stdio: 'inherit' })

// Antora's static alias assigns location without carrying the URL fragment.
// Only rewrite the new preview aliases, never pages from older snapshots.
for (const [name, { page }] of Object.entries(ledger)) {
  if (page.startsWith('ROOT/') || name === 'plugins') continue
  const file = `${preview}/${name}.html`
  const html = readFileSync(file, 'utf8')
  const alias = `<script>location="${page}.html"</script>`
  if (!html.includes(alias)) throw new Error(`Unexpected redirect for ${name}`)
  writeFileSync(file, html.replace(alias, `<script>location.replace("${page}.html"+location.search+location.hash)</script>`))
}
buildSearchIndexes('build/site/wormation')
check()
