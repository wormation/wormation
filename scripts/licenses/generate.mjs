import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { existsSync, mkdirSync, readFileSync, readdirSync, realpathSync, rmSync, writeFileSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { parseArgs } from 'node:util'
import { directory, render, sha, trademarks, verify } from './model.mjs'

const { values: { target: requested, out, check, bundle } } = parseArgs({ options: {
  bundle: { type: 'boolean' },
  target: { type: 'string', default: 'amd64' }, out: { type: 'string' }, check: { type: 'boolean' },
} })
const triples = new Map([['amd64', 'x86_64-unknown-linux-gnu'], ['arm64', 'aarch64-unknown-linux-gnu']])
const targets = requested === 'both' ? [...triples.keys()] : [requested]
assert(targets.every(t => triples.has(t)), `Unsupported Linux release target: ${requested}`)
if (out) assert.notEqual(resolve(out), resolve(directory), 'Use a separate output directory')
if (bundle) assert(check && out, 'Production bundle requires --check and --out')
const read = file => readFileSync(file, 'utf8')
const run = (cmd, ...args) => execFileSync(cmd, args, { encoding: 'utf8', maxBuffer: 128 << 20 })
const metadata = JSON.parse(run('cargo', 'metadata', '--locked', '--offline', '--format-version', '1'))
const workspace = new Set(metadata.workspace_members)
const packages = new Map(metadata.packages.map(p => [`${p.name} v${p.version}`, p]))
const version = metadata.packages.find(p => p.name === 'wormation-server').version
const own = read('LICENSE')
for (const p of metadata.packages.filter(p => !p.source)) assert.equal(p.license, 'MIT', p.name)
for (const dir of ['.', 'admin-ui', 'docs']) assert.equal(JSON.parse(read(`${dir}/package.json`)).license, 'MIT')

let components = []
let license_texts = {}
function add(ecosystem, p, shipped_in, text, notice_text, obligation_notes) {
  const { name, version, license } = p
  const id = `${ecosystem}:${name}@${version}`
  assert(text.trim(), `Missing terms for ${id}; review upstream LICENSE and scripts/licenses/upstream`)
  const license_text_id = 'text-' + sha(text).slice(0, 16)
  license_texts[license_text_id] = text
  const repository = (p.repository?.url ?? p.repository ?? p.homepage ?? '')
    .replace(/^git\+/, '').replace(/^github:/, 'https://github.com/').replace(/\.git$/, '')
  const authors = text.match(/^\s*(?:copyright|©) (?!notice|and permission|\[|holder)[^\n]{3,150}$/im)?.[0].trim()
    || p.authors?.join(', ') || p.author?.name || p.author || (repository && `${name} contributors (${repository})`)
  if (license === 'MPL-2.0') obligation_notes = `Unmodified MPL source: https://crates.io/api/v1/crates/${name}/${version}/download`
  components.push({ id, name, version, ecosystem, shipped_in, license, authors, repository,
    license_text_id, notice_text, obligation_notes })
}

function files(dir, pattern) {
  return readdirSync(dir, { withFileTypes: true }).filter(f => pattern.test(f.name))
    .sort((a, b) => Buffer.compare(Buffer.from(a.name), Buffer.from(b.name)))
    .map(f => f.isDirectory() ? files(join(dir, f.name), /./) : read(join(dir, f.name))).join('\n')
}
const licenses = dir => files(dir, /^(licen[cs]e|unlicense|copying)/i)
const notices = dir => files(dir, /^notice/i) || undefined
const upstream = name => read(`scripts/licenses/upstream/${name}.txt`)

// Some workspace subcrates publish no license file. Use the same locked
// project's sibling text, or an explicitly reviewed upstream copy.
function clarification(p) {
  if (p.name === 'yaml-rust2') return files(join(p.manifest_path, '..'), /^(Apache|MIT)-LICENSE$/)
  const sibling = name => licenses(join(metadata.packages.find(x => x.name === name).manifest_path, '..'))
  if (/^(wasmtime-|cranelift-|pulley-)/.test(p.name)) return sibling('wasmtime')
  if (p.name.startsWith('jsonschema-')) return sibling('jsonschema')
  if (p.name === 'tonic-prost') return sibling('tonic')
  if (p.name === 'selectors') return sibling('cssparser')
  // These crates omit the standard MPL 2.0 text. cssparser ships it verbatim.
  if (p.license === 'MPL-2.0' && /^(webauthn-rs(-core|-proto)?|webauthn-attestation-ca|crypto-glue)$/.test(p.name)) return sibling('cssparser')
  if (p.name === 'cms') return sibling('x509-cert')
  if (p.name === 'kbkdf' && p.license === 'MIT OR Apache-2.0') return upstream('apache')
  if (/^(base64-simd|uuid-simd|vsimd)$/.test(p.name)) return upstream('simd')
  if (p.repository === 'https://github.com/boa-dev/boa') return upstream('boa')
  // Both 0.6 crates declare MIT OR Apache-2.0 without bundling the texts.
  if (p.repository === 'https://github.com/leotaku/web-push-native' && p.license === 'MIT OR Apache-2.0') return upstream('apache')
  if (/^(blake2b_simd|cookie-factory|suppaftp|tiktoken-rs)$/.test(p.name)) return upstream(p.name)
  if (/^(opentelemetry|p12-keystore$|rumqttc|russh|stop-token)/.test(p.name)) return upstream('apache')
  throw Error(`Missing license: ${p.name} ${p.version}`)
}

function addRust(triple) {
  const scopes = new Map()
  for (const scope of ['server', 'worker', 'code-wasm']) {
    const wasm = scope === 'code-wasm'
    const tree = run('cargo', 'tree', '--locked', '--offline', '--target', wasm ? 'wasm32-wasip2' : triple,
      '-p', wasm ? 'wormation-code-plugin' : `wormation-${scope}`, '--prefix', 'none', '-e', 'normal,no-proc-macro')
    for (const line of new Set(tree.trim().split('\n'))) {
      const key = line.split(' ').slice(0, 2).join(' ')
      const p = packages.get(key)
      assert(p, `Unknown package ${key}`)
      // A locally staged external SDK is still shipped in the Code component.
      if (workspace.has(p.id)) continue
      if (!scopes.has(key)) scopes.set(key, new Set())
      scopes.get(key).add(scope)
    }
  }
  for (const [key, shipped] of scopes) {
    const p = packages.get(key)
    const dir = join(p.manifest_path, '..')
    add(shipped.size === 1 && shipped.has('code-wasm') ? 'rust-wasm' : 'rust',
      { ...p, repository: p.repository ?? (p.name.match(/^(cranelift-|wasmtime-)/) ? 'https://github.com/bytecodealliance/wasmtime' : p.homepage),
        license: p.license?.replace(/\s*\/\s*/g, ' OR ') }, [...shipped], licenses(dir) || clarification(p), notices(dir))
  }
}

// Vite's output graph includes lazy chunks and excludes tree-shaken build tools.
const bundled = new Set()
const { build } = await import('../../admin-ui/node_modules/vite/dist/node/index.js')
await build({ root: 'admin-ui', logLevel: 'error', build: { write: !!bundle }, plugins: [{
  name: 'notice-inventory',
  generateBundle(_, output) {
    for (const chunk of Object.values(output)) {
      const inputs = chunk.type === 'chunk' ? Object.keys(chunk.modules) : chunk.originalFileNames
      for (const id of inputs) {
        const path = id.replace(/^\0/, '').split('?')[0]
        const dir = path.match(/^(.+\/node_modules\/(?:@[^/]+\/)?[^/]+)/)?.[1]
        if (dir && existsSync(`${dir}/package.json`)) bundled.add(realpathSync(dir))
      }
    }
  },
}] })
// Vue's ESM facade can disappear from chunk.modules after re-export resolution.
bundled.add(realpathSync('admin-ui/node_modules/vue'))
for (const [, name] of read('admin-ui/src/style.css').matchAll(/@import\s+['"]([^.'"][^'"]*)['"]/g)) {
  bundled.add(realpathSync(`admin-ui/node_modules/${name}`))
}
for (const file of readdirSync('admin-ui/public', { recursive: true })) {
  if (file === 'approval-push.js') continue // First-party service worker, no imports.
  assert(!/\.(woff2?|ttf|otf|js|css|wasm)$/i.test(file), `Review public asset terms before bundling: ${file}`)
}
const prod = JSON.parse(run('pnpm', '-C', 'admin-ui', 'licenses', 'list', '--prod', '--json'))
const paths = new Set(Object.values(prod).flatMap(group => group.flatMap(p => p.paths.map(path => realpathSync(path)))))
const seen = new Set()
for (const dir of bundled) {
  const p = JSON.parse(read(`${dir}/package.json`))
  assert(paths.has(dir) || p.name === 'tw-animate-css', `Review bundled dev dependency ${p.name}`)
  const key = `${p.name}@${p.version}`
  if (seen.has(key)) continue
  seen.add(key)
  let text = licenses(dir)
  if (p.name === '@bufbuild/protobuf' || p.name.startsWith('@connectrpc/')) {
    const header = read(`${dir}/dist/esm/index.js`).split('\n')[0].slice(3)
    text = `${header}\n${upstream(p.name === '@bufbuild/protobuf' ? 'protobuf' : 'connect')}`
    if (p.name === '@bufbuild/protobuf') text += '\n' + read(`${dir}/dist/esm/wire/varint.js`).split('/**')[0]
  }
  add('npm', p, ['admin-ui'], text, notices(dir))
  if (p.name === '@lucide/vue') {
    assert(text === read(`${directory}/lucide.txt`) && text.includes('2026 Lucide Icons and Contributors')
      && text.includes('2013-present Cole Bemis') && text.includes('derived from the Feather project'), 'Stale Lucide/Feather notice')
    add('asset', { ...p, name: 'Lucide Icons & Feather Icons', license: 'ISC AND MIT' }, ['admin-ui'], text)
  }
}
assert(components.some(c => c.name === '@lucide/vue'))
add('asset', { name: 'shadcn-vue', version: 'vendored', license: 'MIT', repository: 'https://github.com/unovue/shadcn-vue' }, ['admin-ui'], upstream('shadcn-vue'))
const brands = readdirSync('admin-ui/src/lib/brand-icons/svg').filter(f => f.endsWith('.svg')).sort()
add('asset', { name: 'Wormation brand icons and emoji catalog', version, license: 'MIT' }, ['admin-ui'], own, undefined, `${trademarks} ${brands.join(', ')}`)

// One Vite production graph per audit. Never carry Rust-only terms across targets.
const uiComponents = components
const uiTexts = license_texts
for (const target of targets) {
  components = [...uiComponents]
  license_texts = { ...uiTexts }
  addRust(triples.get(target))
  emit(target, out && targets.length > 1 ? join(out, target) : out)
}

function emit(target, out) {
  components.sort((a, b) => Buffer.compare(Buffer.from(a.id), Buffer.from(b.id)))
  const model = { schema_version: 1, wormation_version: version, wormation_license: 'MIT', wormation_license_text: own,
    generated_from: Object.fromEntries(['Cargo.lock', 'pnpm-lock.yaml'].map(path => [path, sha(read(path))])),
    components, license_texts: Object.fromEntries(Object.entries(license_texts).sort(([a], [b]) => a.localeCompare(b))) }
  const text = render(model)
  model.notice_sha256 = sha(text)
  verify(model, text, own)
  const artifacts = [['THIRD_PARTY_LICENSES.txt', text], ['third-party-licenses.json', JSON.stringify(model) + '\n']]
  // Keep the full amd64 review snapshot and pin both outputs for other release architectures.
  const pin = `scripts/licenses/${target}.sha256`
  const hashes = artifacts.map(([file, content]) => `${sha(content)}  ${file}\n`).join('')
  if (check) {
    const baseline = JSON.parse(read(`${directory}/third-party-licenses.json`))
    const expected = new Map(baseline.components.map(c => [c.id, c]))
    const changed = components.filter(c => JSON.stringify(expected.get(c.id)) !== JSON.stringify(c)).map(c => c.id)
    for (const c of components) expected.delete(c.id)
    const hint = `Review ${[...changed, ...expected.keys()].join(', ') || 'lockfiles or rendered terms'}; run just licenses-generate`
    if (target === 'amd64') {
      for (const [file, content] of artifacts) assert(read(`${directory}/${file}`) === content, `Stale ${file}. ${hint}`)
    } else assert(read(pin) === hashes, `Stale ${pin}. ${hint}`)
  }
  if (out) mkdirSync(out, { recursive: true })
  else if (!check && target !== 'amd64') writeFileSync(pin, hashes)
  for (const [file, content] of artifacts) {
    if (out || (!check && target === 'amd64')) writeFileSync(join(out ?? directory, file), content)
    if (bundle) {
      const path = join('admin-ui/dist/licenses', file)
      // Vite copies the public amd64 snapshot. A shared bundle must leave
      // these paths empty until the image selects the correct CPU's files.
      if (targets.length === 1) writeFileSync(path, content)
      else rmSync(path, { force: true })
    }
    console.log(sha(content), file, components.length, 'components')
  }
}
