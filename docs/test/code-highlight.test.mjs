import assert from 'node:assert/strict'
import { createRequire } from 'node:module'
import { test } from 'node:test'
import { parseFragment } from 'parse5'

const require = createRequire(import.meta.url)
const { highlightCode, resolveLanguage, transformHtml } = require('../extensions/code-highlight.js')

function textOf(html) {
  const fragment = parseFragment(`<code>${html}</code>`)
  function collect(node) {
    if (node.nodeName === '#text') return node.value
    return (node.childNodes ?? []).map(collect).join('')
  }
  return collect(fragment.childNodes[0])
}

function spansOf(html) {
  const fragment = parseFragment(`<code>${html}</code>`)
  const spans = []
  function collectText(node) {
    if (node.nodeName === '#text') return node.value
    return (node.childNodes ?? []).map(collectText).join('')
  }
  function visit(node) {
    if (node.tagName === 'span') {
      const className = node.attrs?.find((attr) => attr.name === 'class')?.value ?? ''
      spans.push({ className, text: collectText(node) })
    }
    node.childNodes?.forEach(visit)
  }
  visit(fragment)
  return spans
}

function hasSpan(html, className, text) {
  return spansOf(html).some((span) => span.className.split(/\s+/).includes(className) && span.text === text)
}

test('expression examples preserve text and highlight placeholders', () => {
  const url = 'https://api.example.com/users/{{ $json.id }}'
  const urlHtml = highlightCode(url, 'expression').html
  assert.equal(textOf(urlHtml), url)
  assert.ok(urlHtml.startsWith('https://api.example.com/users/'))
  assert.ok(hasSpan(urlHtml, 'hljs-meta', '{{'))
  assert.ok(hasSpan(urlHtml, 'hljs-variable', '$json'))
  assert.ok(hasSpan(urlHtml, 'hljs-property', 'id'))

  const greeting = 'Hello {{ $json.user.name }}, you are number {{ $itemIndex }}'
  const greetingHtml = highlightCode(greeting, 'expression').html
  assert.equal(textOf(greetingHtml), greeting)
  assert.ok(greetingHtml.startsWith('Hello '))
  assert.ok(hasSpan(greetingHtml, 'hljs-variable', '$json'))
  assert.ok(hasSpan(greetingHtml, 'hljs-property', 'user'))
  assert.ok(hasSpan(greetingHtml, 'hljs-property', 'name'))
  assert.ok(hasSpan(greetingHtml, 'hljs-variable', '$itemIndex'))
})

test('expression functions, literals, operators and object keys are tokenized', () => {
  const cases = [
    '{{ $now.sub(15, "minutes") }}',
    '{{ $now.minus(1, "day").startOf("day") }}',
    '{{ add($now, 2, "hours") }}',
    '{{ $json.quantity * $json.unitPrice }}',
    '{{ $json.email ?? "no email supplied" }}',
    '{{ {total: sum(map($json.lines, "price")), currency: "EUR"} }}',
    "{{ $('products').linked().sku }}",
    'before {{ add($now, "closing }} inside") }} after',
    '{{ "escaped \\" quote" }}',
    '{{ {a: {b: 1}} }}',
    '{{ diff($now, $json.createdAt, "minutes") > 30 }}',
    '{{ sum($json.lines.filterBy($value.active == true).mapBy($value.qty * $value.price)) }}',
    '{{ $json.contacts.findBy($value.email == $json.owner).name }}',
  ]
  for (const source of cases) {
    const result = highlightCode(source, 'expression')
    assert.equal(result.warning, undefined, source)
    assert.equal(textOf(result.html), source, source)
  }

  const functions = highlightCode(cases[0], 'expression').html
  assert.ok(hasSpan(functions, 'hljs-variable', '$now'))
  assert.ok(hasSpan(functions, 'hljs-title', 'sub'))
  assert.ok(hasSpan(functions, 'hljs-number', '15'))
  assert.ok(hasSpan(functions, 'hljs-string', '"minutes"'))

  const arithmetic = highlightCode(cases[3], 'expression').html
  assert.ok(hasSpan(arithmetic, 'hljs-operator', '*'))
  assert.ok(hasSpan(arithmetic, 'hljs-property', 'quantity'))
  assert.ok(hasSpan(arithmetic, 'hljs-property', 'unitPrice'))

  const object = highlightCode(cases[5], 'expression').html
  assert.ok(hasSpan(object, 'hljs-property', 'total'))
  assert.ok(hasSpan(object, 'hljs-property', 'currency'))
  assert.ok(hasSpan(object, 'hljs-title', 'sum'))
  assert.ok(hasSpan(object, 'hljs-title', 'map'))
  assert.ok(hasSpan(object, 'hljs-string', '"EUR"'))

  const quotedClose = highlightCode(cases[7], 'expression').html
  assert.equal(spansOf(quotedClose).filter((span) => span.className === 'hljs-meta').length, 2)
  assert.ok(hasSpan(quotedClose, 'hljs-string', '"closing }} inside"'))

  const nested = highlightCode(cases[9], 'expression').html
  assert.ok(hasSpan(nested, 'hljs-property', 'a'))
  assert.ok(hasSpan(nested, 'hljs-property', 'b'))
})

test('malformed expressions degrade to safe plain text without losing characters', () => {
  const cases = [
    'unclosed {{ $json.id',
    '{{ add($now, "unclosed string }}',
    'Hello { there } and }} stray braces',
    'plain text without placeholders',
  ]
  for (const source of cases) {
    const result = highlightCode(source, 'expression')
    assert.equal(result.warning, undefined, source)
    assert.equal(textOf(result.html), source, source)
    assert.ok(!result.html.includes('<span class="hljs-'), source)
  }
})

test('TOML examples highlight sections, keys, strings and comments', () => {
  const source = `id = "vash"
version = "1.1.0"
kinds = ["vash.app", "vash.request"]
icon = "plugin:vash"          # package icon

[icons]
vash = "assets/vash.svg"      # relative to manifest.toml
`
  const result = highlightCode(source, 'toml')
  assert.equal(result.warning, undefined)
  assert.equal(textOf(result.html), source)
  assert.ok(hasSpan(result.html, 'hljs-section', '[icons]'))
  assert.ok(hasSpan(result.html, 'hljs-attr', 'id'))
  assert.ok(hasSpan(result.html, 'hljs-string', '"vash"'))
  assert.ok(hasSpan(result.html, 'hljs-comment', '# package icon'))
})

test('shell examples use the Bash grammar for scripts and command lines', () => {
  const source = `just bench latency-small
just bench throughput --clients 100 --seconds 60
just bench tenant-search --require-success
`
  const result = highlightCode(source, 'shell')
  assert.equal(result.warning, undefined)
  assert.equal(textOf(result.html), source)
  assert.ok(hasSpan(result.html, 'hljs-attr', '--clients'))
  assert.ok(hasSpan(result.html, 'hljs-attr', '--seconds'))
  assert.ok(hasSpan(result.html, 'hljs-attr', '--require-success'))

  const script = `#!/usr/bin/env bash
export TOKEN="abc 123" # comment
just bench "$TOKEN" 2>&1
`
  const scriptResult = highlightCode(script, 'bash')
  assert.equal(textOf(scriptResult.html), script)
  assert.ok(hasSpan(scriptResult.html, 'hljs-meta', '#!/usr/bin/env bash'))
  assert.ok(hasSpan(scriptResult.html, 'hljs-built_in', 'export'))
  assert.ok(hasSpan(scriptResult.html, 'hljs-string', '"abc 123"'))
  assert.ok(hasSpan(scriptResult.html, 'hljs-comment', '# comment'))
  assert.ok(hasSpan(scriptResult.html, 'hljs-variable', '$TOKEN'))

  assert.equal(highlightCode(source, 'bash').html, result.html)
  assert.equal(highlightCode(source, 'TOML').warning, undefined)
  assert.equal(highlightCode(source, 'SHELL').html, result.html)
})

test('registered documentation languages highlight representative samples', () => {
  const samples = {
    asciidoc: '= Title\n\ntext\n',
    bash: 'export VALUE=1\n',
    dotenv: 'TOKEN="abc 123" # comment\n',
    graphql: 'query Product { product { id } }\n',
    javascript: 'const answer = 42\n',
    json: '{"ok": true, "count": 1}\n',
    nginx: 'server { listen 80; }\n',
    rust: 'fn main() { let x = 1; }\n',
    sql: 'SELECT id FROM users WHERE id = 1;\n',
    toml: '[icons]\nvash = "assets/vash.svg"\n',
    xml: '<node attr="value">text</node>\n',
  }
  for (const [language, source] of Object.entries(samples)) {
    const result = highlightCode(source, language)
    assert.equal(result.warning, undefined, language)
    assert.equal(textOf(result.html), source, language)
    assert.ok(result.html.includes('<span class="hljs-'), `${language}: expected token spans`)
  }
  assert.equal(resolveLanguage('text'), 'plain')
  assert.equal(resolveLanguage('plaintext'), 'plain')
  assert.equal(resolveLanguage('none'), 'plain')
  assert.equal(resolveLanguage('cobol'), null)
})

test('HTML in code and expressions is escaped', async () => {
  const source = 'Hello {{ $json.value < 3 && $json.name === "A & B" }} <script>alert("x")</script>'
  const result = highlightCode(source, 'expression')
  assert.equal(textOf(result.html), source)
  assert.ok(!result.html.includes('<script>'))
  assert.ok(result.html.includes('&lt;script&gt;'))
  assert.ok(result.html.includes('&quot;A &amp; B&quot;'))

  const unsafeToml = 'title = "</code><script>alert(1)</script> & quote"'
  const fixture = `<pre class="highlightjs highlight"><code class="language-toml hljs" data-lang="toml">${unsafeToml.replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('>', '&gt;').replaceAll('"', '&quot;')}</code></pre>`
  const output = await transformHtml(fixture)
  assert.ok(!output.includes('<script>'))
  assert.ok(!output.includes('</code><script>'))
  assert.ok(output.includes('&lt;script&gt;'))
  assert.equal(textOf(output.match(/data-lang="toml">([\s\S]*?)<\/code>/)[1]), unsafeToml)
})

test('transformHtml changes only explicitly highlighted code blocks', async () => {
  const toml = `id = "vash"\n# package icon\n`
  const plain = `https://api.example.com/users/{{ $json.id }}\n`
  const fixture = [
    '<div class="listingblock"><div class="title">Example</div><div class="content">',
    '<pre class="highlightjs highlight"><code class="language-toml hljs" data-lang="toml">',
    toml.replaceAll('"', '&quot;'),
    '</code></pre></div></div>',
    '<pre><code>&lt;plain&gt;</code></pre>',
    '<div class="literalblock"><pre>literal text &amp; more</pre></div>',
    '<pre class="highlightjs highlight"><code class="language-expression hljs" data-lang="expression">',
    plain,
    '</code></pre>',
  ].join('')
  const output = await transformHtml(fixture, { page: 'modules/ROOT/pages/example.adoc' })
  assert.ok(output.startsWith('<div class="listingblock"><div class="title">Example</div><div class="content"><pre class="highlightjs highlight"><code class="language-toml hljs" data-lang="toml">'))
  assert.ok(output.includes('</code></pre></div></div><pre><code>&lt;plain&gt;</code></pre><div class="literalblock"><pre>literal text &amp; more</pre></div><pre class="highlightjs highlight"><code class="language-expression hljs" data-lang="expression">'))
  assert.ok(output.includes('<span class="hljs-attr">id</span>'))
  assert.ok(output.includes('<span class="hljs-meta">{{</span>'))
  assert.ok(output.includes('<span class="hljs-variable">$json</span>'))
  assert.ok(hasSpan(output.match(/data-lang="toml">([\s\S]*?)<\/code>/)[1], 'hljs-comment', '# package icon'))
})

test('plain, untyped and unknown blocks remain unchanged and unknown labels warn', async () => {
  const fixture = [
    '<pre class="highlightjs highlight"><code class="language-none hljs">untyped &lt;text&gt;</code></pre>',
    '<pre class="highlightjs highlight"><code class="language-text hljs" data-lang="text">plain &amp; text</code></pre>',
    '<pre class="highlightjs highlight"><code class="language-cobol hljs" data-lang="cobol">DISPLAY "hi".</code></pre>',
  ].join('')
  const warnings = []
  const output = await transformHtml(fixture, {
    page: 'modules/ROOT/pages/legacy.adoc',
    onWarning: (warning) => warnings.push(warning),
  })
  assert.equal(output, fixture)
  assert.equal(warnings.length, 1)
  assert.match(warnings[0], /legacy\.adoc/)
  assert.match(warnings[0], /unsupported language "cobol"/)
})
