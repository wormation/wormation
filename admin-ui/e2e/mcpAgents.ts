import { execFileSync, spawn } from 'node:child_process'
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { createServer, type IncomingMessage, type ServerResponse } from 'node:http'
import type { AddressInfo } from 'node:net'
import { join } from 'node:path'

/** The coding agents that every release has to work with. */
export const agents = ['opencode', 'vibe', 'claude', 'agy'] as const
export type Agent = typeof agents[number]
export type Call = [tool: string, args: Record<string, unknown>]
type Json = Record<string, unknown>

const record = (value: unknown): Json => value && typeof value === 'object' && !Array.isArray(value) ? value as Json : {}
const list = (value: unknown): unknown[] => Array.isArray(value) ? value : []
const text = (value: unknown): string => typeof value === 'string' ? value
  : Array.isArray(value) ? value.map(part => text(record(part).text ?? record(part).content ?? part)).join('\n')
    : JSON.stringify(value)

/** What each client has to do to find and call MCP tools. They load them on demand. */
function script(names: string[], calls: Call[], searches: string[]) {
  if (names.includes('ToolSearch')) {
    const tools = [...new Set(calls.map(([tool]) => `mcp__wormation__${tool}`))]
    return {
      find: [...searches.map((query): Call => ['ToolSearch', { query, max_results: 10 }]),
        ['ToolSearch', { query: `select:${tools.join(',')}` }] satisfies Call],
      use: calls.map(([tool, args]): Call => [`mcp__wormation__${tool}`, args]),
    }
  }
  if (names.includes('run_typescript')) {
    return {
      find: [...searches.map((query): Call => ['search_tool_functions', { mode: 'best_match', query }]),
        ['search_tool_functions', { mode: 'details', functions: ['mcp_wormation.patch_flow'] }] satisfies Call],
      use: calls.map(([tool, args]): Call => ['run_typescript', {
        code: `async function main() { return await tools.mcp_wormation.${tool}(${JSON.stringify(args)}); }`,
      }]),
    }
  }
  if (names.includes('execute')) {
    return {
      find: searches.map((query): Call => ['execute', { code: `return await search({ query: ${JSON.stringify(query)} })` }]),
      use: calls.map(([tool, args]): Call => ['execute', {
        code: `return await tools.wormation.${tool}(${JSON.stringify(args)})`,
      }]),
    }
  }
  return undefined
}

/**
 * A model that makes fixed calls and records what the client shows it.
 * Speaks the OpenAI chat and Anthropic messages protocols. No tokens are spent.
 */
export async function scriptedModel(calls: Call[], searches: string[] = []) {
  let seen: string[] = []
  let found: string[] = []
  let schemas = ''
  const server = createServer((request, response) => {
    const chunks: Buffer[] = []
    request.on('data', (chunk: Buffer) => chunks.push(chunk))
    request.on('end', () => {
      const body = record(JSON.parse(Buffer.concat(chunks).toString() || '{}'))
      answer(request.url?.split('?')[0] ?? '', body, response)
    })
  })
  const reply = (response: ServerResponse, body: string, type = 'application/json') => {
    response.writeHead(200, { 'Content-Type': type }).end(body)
  }
  const answer = (path: string, body: Json, response: ServerResponse) => {
    if (path.endsWith('/models')) return reply(response, JSON.stringify({ object: 'list', data: [{ id: 'scripted', object: 'model' }] }))
    if (path.endsWith('/count_tokens')) return reply(response, JSON.stringify({ input_tokens: 10 }))
    const anthropic = path.endsWith('/messages')
    if (!anthropic && !path.endsWith('/chat/completions')) return response.writeHead(404).end()
    const names = list(body.tools).map(tool => String(record(tool).name ?? record(record(tool).function).name))
    const messages = list(body.messages).map(record)
    const results = anthropic
      ? messages.flatMap(message => list(message.content).map(record)).filter(part => part.type === 'tool_result').map(part => text(part.content))
      : messages.filter(message => message.role === 'tool').map(message => text(message.content))
    // Titles and summaries use the same endpoint without tools.
    const plan = script(names, calls, searches)
    const step = plan && [...plan.find, ...plan.use][results.length]
    if (plan) {
      seen = results.slice(plan.find.length)
      found = results.slice(0, plan.find.length)
      schemas = JSON.stringify(body.tools)
    }
    const id = `call_${String(results.length).padStart(5, '0')}`
    if (anthropic) {
      const content = step ? { type: 'tool_use', id, name: step[0], input: {} } : { type: 'text', text: '' }
      const delta = step ? { type: 'input_json_delta', partial_json: JSON.stringify(step[1]) } : { type: 'text_delta', text: 'done' }
      const stop = step ? 'tool_use' : 'end_turn'
      const message = { id: `msg_${results.length}`, type: 'message', role: 'assistant', model: body.model, usage: { input_tokens: 1, output_tokens: 1 } }
      if (!body.stream) return reply(response, JSON.stringify({ ...message, content: [{ type: 'text', text: 'done' }], stop_reason: 'end_turn' }))
      const events: [string, Json][] = [
        ['message_start', { message: { ...message, content: [], stop_reason: null } }],
        ['content_block_start', { index: 0, content_block: content }],
        ['content_block_delta', { index: 0, delta }],
        ['content_block_stop', { index: 0 }],
        ['message_delta', { delta: { stop_reason: stop }, usage: { output_tokens: 1 } }],
        ['message_stop', {}],
      ]
      return reply(response, events.map(([type, data]) => `event: ${type}\ndata: ${JSON.stringify({ type, ...data })}\n\n`).join(''), 'text/event-stream')
    }
    const message = { role: 'assistant', content: step ? '' : 'done', ...(step && {
      tool_calls: [{ index: 0, id, type: 'function', function: { name: step[0], arguments: JSON.stringify(step[1]) } }],
    }) }
    const base = { id: `chat_${results.length}`, created: 1, model: 'scripted' }
    const usage = { prompt_tokens: 1, completion_tokens: 1, total_tokens: 2 }
    const finish = step ? 'tool_calls' : 'stop'
    if (!body.stream) return reply(response, JSON.stringify({ ...base, object: 'chat.completion', choices: [{ index: 0, message, finish_reason: finish }], usage }))
    const chunk = (delta: Json, reason: string | null) => `data: ${JSON.stringify({
      ...base, object: 'chat.completion.chunk', choices: [{ index: 0, delta, finish_reason: reason }], ...(reason && { usage }),
    })}\n\n`
    reply(response, `${chunk(message, null)}${chunk({}, finish)}data: [DONE]\n\n`, 'text/event-stream')
  }
  await new Promise<void>(resolve => { server.listen(0, '127.0.0.1', resolve) })
  return {
    url: `http://127.0.0.1:${(server.address() as AddressInfo).port}`,
    /** Text of each scripted call's result, as the model received it. */
    seen: () => seen,
    /** Text of each search result, then every other tool detail the model received. */
    found: () => ({ searches: found.slice(0, searches.length), details: `${found.join('\n')}\n${schemas}` }),
    close: () => { server.closeAllConnections(); server.close() },
  }
}

/** Forwards MCP requests and notes tool names and result sizes, never contents. */
export async function recordingProxy(target: string) {
  const calls: { tool: string, bytes: number, error: boolean }[] = []
  const server = createServer((request, response) => {
    const chunks: Buffer[] = []
    request.on('data', (chunk: Buffer) => chunks.push(chunk))
    request.on('end', () => { void forward(request, Buffer.concat(chunks), response) })
  })
  const forward = async (request: IncomingMessage, body: Buffer, response: ServerResponse) => {
    const headers = new Headers()
    for (const [name, value] of Object.entries(request.headers)) {
      if (typeof value === 'string' && !['host', 'connection', 'content-length', 'transfer-encoding'].includes(name)) headers.set(name, value)
    }
    const url = new URL(request.url ?? '/', target)
    const reply = await fetch(url, { method: request.method, headers, body: body.length ? new Uint8Array(body) : undefined })
    const content = Buffer.from(await reply.arrayBuffer())
    const rpc = body.length ? record(JSON.parse(body.toString())) : {}
    if (rpc.method === 'tools/call') {
      const result = record(record(JSON.parse(content.toString() || '{}')).result)
      calls.push({ tool: String(record(rpc.params).name), bytes: Buffer.byteLength(JSON.stringify(result.structuredContent ?? result.content ?? '')), error: result.isError !== false && !result.structuredContent })
    }
    response.writeHead(reply.status, { 'Content-Type': reply.headers.get('content-type') ?? 'application/json' }).end(content)
  }
  await new Promise<void>(resolve => { server.listen(0, '127.0.0.1', resolve) })
  return { url: `http://127.0.0.1:${(server.address() as AddressInfo).port}`, calls, close: () => { server.closeAllConnections(); server.close() } }
}

interface Run {
  /** Empty folder for the client's profile and workspace. */
  root: string
  /** Wormation's MCP address. */
  mcp: string
  token: string
  prompt: string
  /** Scripted model address, or the name of a real model from the developer's own account. */
  model: { scripted: string } | { name?: string }
}

/**
 * Run one agent without prompts. Only Wormation's MCP server is configured.
 * A scripted run uses a disposable profile. A real model needs the developer's
 * sign-in, so only the workspace is disposable then.
 */
export async function runAgent(agent: Agent, { root, mcp, token, prompt, model }: Run) {
  const work = join(root, 'work')
  mkdirSync(work, { recursive: true })
  const scripted = 'scripted' in model ? model.scripted : undefined
  const name = 'name' in model ? model.name : undefined
  const env: NodeJS.ProcessEnv = { PATH: process.env.PATH, HOME: scripted ? root : process.env.HOME, USER: process.env.USER, LANG: 'en_US.UTF-8', TERM: 'dumb', WORMATION_API_TOKEN: token }
  const write = (path: string, content: unknown) => {
    mkdirSync(join(root, path, '..'), { recursive: true })
    writeFileSync(join(root, path), typeof content === 'string' ? content : JSON.stringify(content), { mode: 0o600 })
  }
  let args: string[]
  if (agent === 'opencode') {
    if (scripted) for (const kind of ['CONFIG', 'STATE', 'CACHE', 'DATA']) env[`XDG_${kind}_HOME`] = join(root, kind.toLowerCase())
    env.SCRIPTED_KEY = 'unused'
    write('work/opencode.json', {
      mcp: { servers: { wormation: { type: 'remote', url: mcp, oauth: false, headers: { Authorization: 'Bearer {env:WORMATION_API_TOKEN}' } } } },
      // Deny the client's own file, shell and web tools.
      ...(!scripted && { permission: { '*': 'deny', 'execute': 'allow', 'wormation*': 'allow' } }),
      ...(scripted && { model: 'scripted/scripted', providers: { scripted: {
        env: ['SCRIPTED_KEY'], package: '@opencode/ai/providers/openai-compatible', settings: { baseURL: `${scripted}/v1` }, models: { scripted: {} },
      } } }),
    })
    // A running background service would not know the token.
    args = ['run', ...(scripted ? [] : ['--standalone']), '--auto', '--format', 'json', ...(name ? ['--model', name] : []), prompt]
  } else if (agent === 'vibe') {
    env.SCRIPTED_KEY = 'unused'
    // The sign-in comes from the system keyring, so real runs work with this profile too.
    env.VIBE_HOME = join(root, 'vibe')
    write('vibe/config.toml', [
      ...(scripted || name ? [`active_model = "${scripted ? 'scripted' : name}"`] : []),
      'enable_telemetry = false', 'enable_update_checks = false', 'enable_auto_update = false', 'enable_connectors = false',
      ...(scripted ? ['[[providers]]', 'name = "scripted"', `api_base = "${scripted}/v1"`, 'api_key_env_var = "SCRIPTED_KEY"',
        '[[models]]', 'name = "scripted"', 'provider = "scripted"', 'alias = "scripted"'] : []),
      '[[mcp_servers]]', 'name = "wormation"', 'transport = "streamable-http"', `url = "${mcp}"`,
      '[mcp_servers.auth]', 'type = "static"', 'api_key_env = "WORMATION_API_TOKEN"', 'api_key_header = "Authorization"', 'api_key_format = "Bearer {token}"',
    ].join('\n'))
    args = ['-p', prompt, '--output', 'json', '--auto-approve',
      ...['run_typescript', 'search_tool_functions', 'mcp_wormation*', 'wormation*'].flatMap(tool => ['--enabled-tools', tool])]
  } else if (agent === 'claude') {
    if (scripted) Object.assign(env, { CLAUDE_CONFIG_DIR: join(root, 'claude'), ANTHROPIC_BASE_URL: scripted, ANTHROPIC_API_KEY: 'unused' })
    env.CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC = '1'
    write('mcp.json', { mcpServers: { wormation: { type: 'http', url: mcp, headers: { Authorization: 'Bearer ${WORMATION_API_TOKEN}' } } } })
    args = ['-p', prompt, '--mcp-config', join(root, 'mcp.json'), '--strict-mcp-config', '--allowedTools', 'mcp__wormation',
      '--output-format', 'stream-json', '--verbose',
      ...(scripted ? [] : ['--tools', 'ToolSearch', '--setting-sources', '', '--disable-slash-commands', '--no-session-persistence', '--max-budget-usd', '1']), ...(name ? ['--model', name] : [])]
  } else {
    if (scripted) throw Error('Antigravity CLI has no custom model address')
    write('work/.agents/mcp_config.json', { mcpServers: { wormation: { serverUrl: mcp, headers: { Authorization: `Bearer ${token}` } } } })
    args = ['-p', prompt, '--settings', JSON.stringify({ permissions: { allow: ['mcp(wormation/*)'] } }),
      '--output-format', 'stream-json', ...(name ? ['--model', name] : [])]
  }
  return await new Promise<{ code: number | null, output: string }>((resolve, reject) => {
    const child = spawn(agent, args, { cwd: work, env, stdio: ['ignore', 'pipe', 'pipe'], timeout: 240_000 })
    let output = ''
    for (const stream of [child.stdout, child.stderr]) stream.on('data', (chunk: Buffer) => { output += chunk.toString() })
    child.on('error', reject)
    child.on('close', code => {
      // Vibe leaves read-only folders behind, which could not be deleted.
      execFileSync('chmod', ['-R', 'u+w', root])
      resolve({ code, output: output.replaceAll(token, '<token>') })
    })
  })
}

/** Antigravity CLI keeps what the model received in its own conversation folder. */
export function antigravityTranscript(output: string) {
  const id = /"conversation_id":\s*"([0-9a-f-]{36})"/.exec(output)?.[1]
  if (!id || !process.env.HOME) throw Error('Antigravity CLI reported no conversation')
  const file = join(process.env.HOME, '.gemini/antigravity-cli/brain', id, '.system_generated/logs/transcript_full.jsonl')
  return readFileSync(file, 'utf8').trim().split('\n').map(line => record(JSON.parse(line)))
    .filter(entry => entry.type === 'GENERIC').map(entry => text(entry.content))
}
