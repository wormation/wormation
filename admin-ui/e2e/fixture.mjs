import { createHash, generateKeyPairSync, randomUUID, sign } from 'node:crypto'
import { createServer } from 'node:http'
import { buildSchema, graphql } from 'graphql'

const schema = buildSchema(`
  enum Color { RED BLUE }
  type Product { name: String! related: Product price: Int @deprecated(reason: "Use amount") amount: Int }
  type Query { product(color: Color!): Product greeting: String }
  type Mutation { increment: Int! }
`)
let mutations = 0
let mcpCalls = 0
let introspections = 0
let backfill = false

const issuer = `http://127.0.0.1:${process.env.E2E_FIXTURE_PORT}/oidc`
const { publicKey, privateKey } = generateKeyPairSync('rsa', { modulusLength: 2048 })
const codes = new Map()
let rotated = false
const encode = value => Buffer.from(JSON.stringify(value)).toString('base64url')

const items = Array.from({ length: 25 }, (_, index) => `fixture-row-${index + 1}`)

// Curated plugins: two still WebP images, one of them listed but missing.
const shots = [
  'UklGRioAAABXRUJQVlA4TB0AAAAv38FKAAfQxbr0qv8BAUnS//9hRP8z/vOf//xfCgA=',
  'UklGRioAAABXRUJQVlA4TB0AAAAv38FKAAdQwRqVtv8BAUnS//9hRP8z/vOf//xfCgA=',
].map(data => Buffer.from(data, 'base64'))
const sha256 = data => createHash('sha256').update(data).digest('hex')
const curated = {
  schema: 1,
  rules: [
    { id: 'tested', level: 'bronze', title: 'Passed the release test' },
    { id: 'ci', level: 'silver', title: 'Runs automated tests' },
    { id: 'pickers', level: 'gold', title: 'Offers pickers' },
  ],
  plugins: [
    { package: 'orders', name: 'Orders', summary: 'Create and update orders', category: 'commerce', level: 'silver', id: 9001 },
    { package: 'notes', name: 'Notes', summary: 'Write notes', category: 'content', level: 'bronze', id: 9002 },
  ].map(({ id, ...plugin }) => ({
    ...plugin, kind: 'plugin', repository: `example/${plugin.package}`, repositoryId: id,
    tested: { tag: 'v1.2.0', bundleSha256: '0'.repeat(64), wormation: '0.65.0', date: '2026-12-25' },
    checks: [
      { rule: 'tested', status: 'done' }, { rule: 'ci', status: plugin.level === 'silver' ? 'done' : 'todo' },
      { rule: 'pickers', status: 'todo', note: 'Enter the ID by hand' },
    ],
    screenshots: plugin.package === 'orders' ? [...shots.map((data, i) => ({
      sha256: sha256(data), thumbnailSha256: sha256(data), width: 480, height: 300, alt: `Orders node ${i + 1}`, release: 'v1.2.0',
    })), { sha256: 'f'.repeat(64), thumbnailSha256: 'f'.repeat(64), width: 480, height: 300, alt: 'Missing', release: 'v1.1.0' }] : [],
  })),
}

createServer(async (request, response) => {
  if (request.url === '/curated/v1/catalog.json') return response.end(JSON.stringify(curated))
  if (request.url.startsWith('/curated/images/orders/')) {
    const image = shots.find(data => request.url.endsWith(`/${sha256(data)}.webp`))
    return image ? response.end(image) : response.writeHead(404).end()
  }
  if (request.url === '/mcp/count') return response.end(String(mcpCalls))
  if (request.url.startsWith('/api/bookmarks/')) {
    return response.writeHead(200, { 'Content-Type': 'application/json' }).end(JSON.stringify({ path: request.url }))
  }
  if (request.url === '/graphql/count') return response.end(JSON.stringify({ mutations, introspections }))
  if (request.url === '/graphql') {
    if (request.headers.authorization !== 'Bearer graphql-fixture') return response.writeHead(401).end()
    let raw = ''
    for await (const chunk of request) raw += chunk
    const { query, operationName, variables } = JSON.parse(raw)
    if (query.includes('__schema')) introspections++
    const result = await graphql({
      schema, source: query, operationName, variableValues: variables,
      rootValue: {
        product: ({ color }) => ({ name: `${color} shirt`, amount: () => { throw new Error('Unavailable') } }),
        increment: () => ++mutations,
      },
    })
    return response.writeHead(200, { 'Content-Type': 'application/json' }).end(JSON.stringify(result))
  }
  if (request.url === '/release-backfill' && request.method === 'POST') {
    backfill = request.headers['x-backfill'] === 'yes'
    return response.end()
  }
  if (request.url === '/CHANGELOG.md') {
    if (backfill) return response.end('## 99.0.60 [YANKED]\n## 99.0.0\n### Security\n- Important fix')
    return response.end('## 100.0.0\n### Security\n- Unpublished fix\n## [99.0.0] - 2026-01-01\n### Fixed\n- Address CVE-2026-12345\n### Security\n- Tighten checks\n[99.0.0]: https://github.com/wormation/wormation/compare/v0.1.0...v99.0.0')
  }
  if (request.url === '/releases') {
    if (backfill) {
      const tags = Array.from({ length: 62 }, (_, i) => `v99.0.${i}`)
      return response.end(JSON.stringify([...tags, 'v99.0.0', 'v100.0.0-rc.1'].map(tag_name => ({
        tag_name, draft: false, prerelease: tag_name === 'v99.0.61', published_at: '2026-01-02T00:00:00Z',
      }))))
    }
    return response.end(JSON.stringify(['v99.0.0', 'v0.1.0'].map(tag_name => ({
      tag_name, draft: false, prerelease: false, published_at: '2026-01-01T00:00:00Z',
    }))))
  }
  if (request.url.startsWith('/oidc/')) {
    const url = new URL(request.url, issuer)
    const send = body => response.writeHead(200, { 'Content-Type': 'application/json' }).end(JSON.stringify(body))
    if (url.pathname === '/oidc/.well-known/openid-configuration') return send({
      issuer, authorization_endpoint: `${issuer}/authorize`, token_endpoint: `${issuer}/token`, jwks_uri: `${issuer}/keys`,
      response_types_supported: ['code'], subject_types_supported: ['public'], id_token_signing_alg_values_supported: ['RS256'],
    })
    if (url.pathname === '/oidc/keys') return send({ keys: [{ ...publicKey.export({format:'jwk'}), use:'sig', alg:'RS256', kid:'test' }] })
    if (url.pathname === '/oidc/authorize') {
      const params = url.searchParams
      const code = randomUUID()
      codes.set(code,params)
      const target = new URL(params.get('redirect_uri'))
      if (process.env.E2E_OIDC_REPLICA) target.port = '18383'
      target.searchParams.set('state',params.get('state'))
      if (params.get('client_id') === 'cancel') target.searchParams.set('error', 'access_denied')
      else target.searchParams.set('code',code)
      return response.writeHead(302,{Location:target.toString()}).end()
    }
    if (url.pathname === '/oidc/token') {
      let raw=''
      for await (const chunk of request) raw+=chunk
      const fields=new URLSearchParams(raw)
      const params=codes.get(fields.get('code'))
      codes.delete(fields.get('code'))
      if(!params || createHash('sha256').update(fields.get('code_verifier')).digest('base64url')!==params.get('code_challenge'))return response.writeHead(400).end()
      const client=params.get('client_id')
      if (client === 'confidential') {
        const basic = secret => `Basic ${Buffer.from(`confidential:${secret}`).toString('base64')}`
        if (request.headers.authorization === basic('rotated-secret')) rotated = true
        if (request.headers.authorization !== basic(rotated ? 'rotated-secret' : 'test-secret')) {
          return response.writeHead(401).end()
        }
      }
      const now=Math.floor(Date.now()/1000)
      const payload={iss:issuer,sub:client==='conflict'?'other':'test-user',aud:client,iat:now,exp:now+60,nonce:params.get('nonce'),email:client==='conflict'?'smoke@example.test':'sso@example.test',email_verified:client!=='unverified',groups:['staff','admins']}
      const jwt=`${encode({alg:'RS256',kid:'test'})}.${encode(payload)}`
      const signature=sign('RSA-SHA256',Buffer.from(jwt),privateKey).toString('base64url')
      return send({token_type:'Bearer',access_token:'test',id_token:`${jwt}.${client==='invalid'?'invalid':signature}`})
    }
    return response.writeHead(404).end()
  }
  if (request.url === '/mcp/unauthorized') return response.writeHead(401).end('private-response')
  if (request.url === '/v1/models') return response.writeHead(200, { 'Content-Type': 'application/json' }).end(JSON.stringify({data:[{id:'fixture-decision'}]}))
  if (request.method === 'POST' && ['/mcp', '/mcp/empty', '/mcp/public', '/mcp/protected', '/v1/chat/completions', '/v1/decisions'].includes(request.url)) {
    let raw = ''
    for await (const chunk of request) raw += chunk
    const body = JSON.parse(raw)
    const send = value => response.writeHead(200, { 'Content-Type': 'application/json' }).end(JSON.stringify(value))
    if (request.url === '/mcp/public' || request.url === '/mcp/protected') {
      const expected = request.url === '/mcp/public' ? undefined : 'Bearer fixture-valid-token'
      if (request.headers.authorization !== expected) return response.writeHead(403).end()
      const envelope = { jsonrpc: '2.0', id: body.id }
      if (body.method === 'server/discover') return send({ ...envelope, error: { code: -32601, message: 'Method not found: server/discover' } })
      if (body.method === 'initialize') return send({ ...envelope, result: {
        protocolVersion: '2024-11-05', serverInfo: { name: 'public', version: '1' }, capabilities: { tools: {} },
      } })
      if (body.method === 'notifications/initialized') return response.writeHead(204).end()
      if (body.method === 'tools/list') return send({ ...envelope, result: {
        tools: [{ name: 'lookup', inputSchema: { type: 'object', properties: {} } }],
      } })
      return response.writeHead(400).end()
    }
    if (request.url === '/v1/decisions') {
      if (body.model !== 'fixture-decision' || !body.questions?.length) return response.writeHead(422).end()
      const answers = body.questions.map(({ name, type, choices }) => {
        if (type === 'predicate') return { name, type, probability: body.input.includes('holiday') ? 0.95 : 0.05 }
        if (type === 'score') return { name, type, score: 0.7 }
        const choice = choices.find(o => o.value === 'billing')?.value ?? choices[0].value
        return { name, type, choice, probabilities: choices.map(o => ({value:o.value, probability:o.value === choice ? 0.9 : 0.1})) }
      })
      return send({ model: 'fixture-resolved', answers, usage: { input_tokens: 12, output_tokens: 0 } })
    }
    if (request.url.startsWith('/mcp')) {
      const result = { resultType: 'complete', ttlMs: 0, cacheScope: 'private' }
      if (body.method === 'server/discover') {
        Object.assign(result, { supportedVersions: ['2026-07-28'], capabilities: { tools: {} } })
      } else if (body.method === 'tools/list') {
        result.tools = request.url === '/mcp/empty' ? [] : [{ name: 'lookup', description: 'Check the order status', inputSchema: { type: 'object', required: ['order'], properties: { order: { type: 'integer' } } } }]
      } else if (body.method === 'tools/call' && body.params.name === 'lookup' && body.params.arguments.order === 8) {
        mcpCalls++
        result.content = [{ type: 'text', text: 'Ready to collect' }]
      } else return response.writeHead(400).end()
      return send({ jsonrpc: '2.0', id: body.id, result })
    }
    const call = (name, args) => ({ tool_calls: [{ id: `step-${name}`, type: 'function', function: { name, arguments: JSON.stringify(args) } }] })
    const last = body.messages.at(-1)
    let message
    if (last.content.includes('Revise the unsaved order procedure')) {
      if (body.tools?.length || last.content.includes('Check order 8') || !last.content.includes('Use find_order to check the status.')) {
        return response.writeHead(400).end()
      }
      message = { content: JSON.stringify({ answer: 'Confirm the result.', proposal: {
        instructions: 'Use find_order to check the status and ask for confirmation.',
      } }) }
    } else if (last.content === 'Unrelated ticket') {
      message = { content: '{"status":"No lookup needed"}' }
    } else if (last.role === 'user') {
      const loader = body.tools.find(t => t.function.name === 'load_skill')
      if (!loader) return response.writeHead(400).end()
      const [skill] = JSON.parse(loader.function.description.split('Available skills: ')[1])
      message = call('load_skill', { id: skill.id })
    } else if (last.content.includes('Use find_order')) {
      message = call(JSON.parse(last.content)[0].bindings.find_order, { order: 8 })
    } else if (last.content.includes('Ready to collect')) {
      message = { content: '{"status":"Ready to collect"}' }
    } else return response.writeHead(400).end()
    return send({ choices: [{ message }], usage: { prompt_tokens: 8, completion_tokens: 4 } })
  }
  if (request.method === 'GET' && request.url?.startsWith('/oauth/authorize')) {
    const parsed = new URL(request.url, 'http://127.0.0.1')
    const redirectUri = parsed.searchParams.get('redirect_uri')
    const state = parsed.searchParams.get('state')
    const method = parsed.searchParams.get('code_challenge_method')
    if (!redirectUri || !state || method !== 'S256') {
      response.writeHead(400).end('invalid oauth authorize request')
      return
    }
    const target = new URL(redirectUri)
    target.searchParams.set('code', 'mock-auth-code')
    target.searchParams.set('state', state)
    response.writeHead(302, { Location: target.toString() }).end()
    return
  }
  if (request.method === 'POST' && request.url === '/oauth/token') {
    let raw = ''
    for await (const chunk of request) raw += chunk
    const params = new URLSearchParams(raw)
    const accept = request.headers.accept ?? ''
    const grantType = params.get('grant_type')
    const validAuthCode = grantType === 'authorization_code' && params.get('code') === 'mock-auth-code'
    const validRefresh = grantType === 'refresh_token' && params.get('refresh_token') === 'fixture-refresh-token'
    if (
      !accept.includes('application/json')
      || (!validAuthCode && !validRefresh)
      || params.get('client_secret') !== 'mock-client-secret'
    ) {
      response.writeHead(401, { 'Content-Type': 'application/json' }).end(JSON.stringify({ error: 'invalid_grant' }))
      return
    }
    response.writeHead(200, { 'Content-Type': 'application/json' }).end(JSON.stringify({
      access_token: 'fixture-valid-token',
      refresh_token: 'fixture-refresh-token',
      token_type: 'Bearer',
      expires_in: 3600,
    }))
    return
  }
  if (request.method === 'GET' && request.url === '/auth-check') {
    const ok = request.headers.authorization === 'Bearer fixture-valid-token'
    response.writeHead(ok ? 204 : 401).end()
    return
  }
  if (request.method === 'GET' && request.url === '/error-with-body') {
    response.writeHead(404, { 'Content-Type': 'text/plain' }).end('private upstream response body')
    return
  }
  if (request.method === 'GET' && request.url === '/currentmeasurement.json') {
    response.writeHead(200, { 'Content-Type': 'application/json' }).end(`{
      "timestamp":"2026-12-19T23:00:00+01:00", "value":125.0,
      "stateMnwMhw":"normal", "stateNswHsw":"normal"
    }`)
    return
  }
  if (request.method === 'GET' && request.url === '/prices') {
    response.writeHead(200, { 'Content-Type': 'application/json' })
      .end(JSON.stringify([[{ 'unit.price': 12.5 }], [{ 'unit.price': 23.75 }]]))
    return
  }
  if (request.method !== 'GET' || request.url !== '/items') {
    response.writeHead(404).end()
    return
  }
  response.writeHead(200, { 'Content-Type': 'application/json' }).end(JSON.stringify(items))
}).listen(Number(process.env.E2E_FIXTURE_PORT), '127.0.0.1')
