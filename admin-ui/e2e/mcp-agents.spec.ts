import { execFileSync } from 'node:child_process'
import { createHash, randomBytes } from 'node:crypto'
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { createClient } from '@connectrpc/connect'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { PluginService } from '../src/gen/wormation/v1/plugin_pb'
import { agents, antigravityTranscript, recordingProxy, runAgent, scriptedModel, type Agent } from './mcpAgents'
import { failures, largestResults, mcpClient, searches } from './mcpClient'
import { agentTasks, claimsSuccess, prepare, solve, taskPrompt, type Flow } from './mcpTasks'
import { createTestTransport } from './transport'

// Release checks with the installed coding agents. See "Test the coding agents"
// in docs/modules/development/pages/contribute.adoc.
//   E2E_MCP_AGENTS=opencode,vibe,claude just test-e2e mcp-agents.spec.ts
// Those three use a scripted model. agy and E2E_MCP_TASKS=5 use real models
// from the signed-in accounts and spend tokens.
const selected = (process.env.E2E_MCP_AGENTS ?? '').split(',').filter((name): name is Agent => agents.some(agent => agent === name))
const runs = Number(process.env.E2E_MCP_TASKS ?? 0)
const modelOf = (agent: Agent) => process.env[`E2E_MCP_MODEL_${agent.toUpperCase()}`]
const version = (agent: Agent) => execFileSync(agent, ['--version'], { encoding: 'utf8', env: { ...process.env, NO_COLOR: '1' } }).replace(/\u001b\[\d+m/g, '').trim()

test.use({ trace: 'off' })
test.skip(!selected.length, 'Set E2E_MCP_AGENTS to the installed coding agents')
test.describe.configure({ mode: 'serial' })

let token = ''
let mcp = ''
let runtime = ''
let plugin = ''
let session: { headers: { Authorization: string } }
const results = resolve(import.meta.dirname, '../../target/mcp-agents')

test.beforeAll(async ({ baseURL }) => {
  const container = process.env.E2E_POSTGRES
  if (!baseURL || !container || !process.env.E2E_RUNTIME) throw Error('Missing fixture')
  runtime = process.env.E2E_RUNTIME
  mcp = `${baseURL}/mcp`
  token = `wmt_${[...randomBytes(43)].map(byte => 'abcdefghijklmnopqrstuvwxyz012345'[byte % 32]).join('')}`
  const hash = createHash('sha256').update(token).digest('hex')
  // Without runs:read, so that a missing permission can be tested.
  execFileSync('docker', ['exec', container, 'psql', '-XAtq', '-v', 'ON_ERROR_STOP=1', '-U', 'wormation', '-c',
    `INSERT INTO api_tokens (tenant_id, user_id, name, token_hash, scopes)
     SELECT tenant_id, user_id, 'agents', '\\x${hash}', '{flows:read,flows:write}' FROM memberships LIMIT 1`])
  const transport = createTestTransport(baseURL)
  const login = await createClient(AuthService, transport).login({ email: 'smoke@example.test', password: 'browser-smoke-password' })
  session = { headers: { Authorization: `Bearer ${login.token}` } }
  const plugins = createClient(PluginService, transport)
  const uploaded = (await plugins.uploadPlugin({
    component: readFileSync(join(runtime, 'large-form.wasm')),
    manifestJson: JSON.stringify({ id: 'large-form', version: '1.0.0', kinds: ['example.hello'], hosts: [] }),
  }, session)).plugin
  if (!uploaded?.kinds[0]) throw Error('Missing plugin')
  await plugins.setPluginActivation({ package: uploaded.package, version: '1.0.0', enabled: true, hosts: [] }, session)
  plugin = uploaded.kinds[0]
  mkdirSync(results, { recursive: true })
})

for (const agent of selected) {
  test(`${agent} passes every result and error to its model`, async () => {
    test.setTimeout(300_000)
    const call = mcpClient(mcp, token)
    const flow = await call('create_flow', { name: 'Largest results' })
    const large = await largestResults(call, String(flow.structuredContent?.id))
    // Both limits are really reached, and none is exceeded.
    for (const { bytes, characters } of large) {
      expect(bytes).toBeLessThanOrEqual(8192)
      expect(characters).toBeLessThanOrEqual(14_000)
    }
    expect(Math.max(...large.map(({ bytes }) => bytes))).toBeGreaterThan(7500)
    expect(Math.max(...large.map(({ characters }) => characters))).toBeGreaterThan(13_000)

    const calls = [...large.map(result => result.call), ...failures.map(failure => failure.call)]
    const root = mkdtempSync(join(runtime, `${agent}-`))
    let seen: string[]
    if (agent === 'agy') {
      const list = calls.map(([name, args], index) => `${index + 1}. ${name} ${JSON.stringify(args)}`).join('\n')
      const run = await runAgent(agent, { root, mcp, token, model: { name: modelOf(agent) },
        prompt: `Test of the MCP server "wormation". Make exactly these tool calls, one at a time and in this order, with exactly these arguments. Do not repair arguments, retry, read files or use other tools. Then answer: done.\n${list}` })
      expect(run.code, run.output.slice(-2000)).toBe(0)
      const transcript = antigravityTranscript(run.output)
      const matches = (entry: string, parts: string[]) => parts.filter(part => entry.includes(part)).length
      const best = (parts: string[]) => transcript.reduce((a, b) => matches(b, parts) > matches(a, parts) ? b : a, '')
      seen = [...large.map(({ markers }) => best(markers)), ...failures.map(({ text }) => best([text]))]
    } else {
      const model = await scriptedModel(calls, Object.keys(searches))
      try {
        const run = await runAgent(agent, { root, mcp, token, prompt: 'Call the tools.', model: { scripted: model.url } })
        expect(run.code, run.output.slice(-2000)).toBe(0)
      } finally { model.close() }
      seen = model.seen()
      const found = model.found()
      Object.entries(searches).forEach(([query, tool], index) => { expect(found.searches[index], query).toContain(tool) })
      for (const part of ['expected_draft_version', 'set_node_id', 'remove_node', 'parallel_nodes']) expect(found.details).toContain(part)
    }
    large.forEach(({ name, markers }, index) => {
      expect(markers.filter(marker => !seen[index]?.includes(marker)), `${name} arrives whole`).toEqual([])
    })
    failures.forEach(({ text }, index) => { expect(seen[large.length + index]).toContain(text) })
    writeFileSync(join(results, `delivery-${agent}.json`), JSON.stringify({
      agent, version: version(agent), largest: large.map(({ name, bytes, characters }) => ({ name, bytes, characters })),
    }, null, 2))
    rmSync(root, { recursive: true, force: true })
  })
}

/** Read the draft like the editor does, independent of the MCP tools. */
async function draft(baseURL: string, id: string): Promise<Flow> {
  const { flow } = await createClient(FlowService, createTestTransport(baseURL)).getFlow({ id }, session)
  if (!flow) throw Error('Missing flow')
  return {
    version: Number(flow.draftVersion),
    nodes: flow.nodes.map(node => ({ id: node.id, type: node.type, behaviorVersion: node.behaviorVersion, config: JSON.parse(node.configJson || '{}') as Flow['nodes'][number]['config'] })),
    edges: flow.edges.map(({ from, fromPort, to, toPort }) => ({ from, fromPort, to, toPort })),
  }
}

test('each task check rejects the untouched draft and accepts the solution', async ({ baseURL }) => {
  if (!baseURL) throw Error('Missing fixture')
  const call = mcpClient(mcp, token)
  for (const task of agentTasks(plugin)) {
    const id = await prepare(call, task)
    const before = await draft(baseURL, id)
    expect(task.check(before, before), task.name).toBeTruthy()
    await solve(call, task, id, before.version)
    expect(task.check(before, await draft(baseURL, id)), task.name).toBeUndefined()
  }
  // The premises of the tasks: several parts, and a warning that names the field.
  const form = await call('describe_node_type', { type: plugin })
  expect(form.structuredContent?.next_cursor).toBeTruthy()
  expect(JSON.stringify(form.structuredContent)).not.toContain('warehouse')
  const repair = agentTasks(plugin)[3]
  if (!repair) throw Error('Missing task')
  const broken = await call('create_flow', { name: 'Broken', operations: repair.operations })
  expect(JSON.stringify(broken.structuredContent?.warnings)).toContain('required field `warehouse` (Warehouse code)')
})

test('agents complete the authoring tasks with real models', async ({ baseURL }) => {
  test.skip(!runs, 'Set E2E_MCP_TASKS to the number of runs per task')
  test.setTimeout(runs * 4 * 300_000)
  if (!baseURL) throw Error('Missing fixture')
  const call = mcpClient(mcp, token)
  // Agents work side by side on their own drafts. Every outcome is recorded before anything fails.
  const reports = await Promise.all(selected.map(async agent => {
    const tasks = []
    for (const [index, task] of agentTasks(plugin).entries()) {
      const outcomes = []
      for (let run = 1; run <= runs; run++) {
        const id = await prepare(call, task)
        const before = await draft(baseURL, id)
        const root = mkdtempSync(join(runtime, `${agent}-`))
        const proxy = await recordingProxy(mcp)
        const started = Date.now()
        const { code, output } = await runAgent(agent, { root, mcp: `${proxy.url}/mcp`, token, prompt: taskPrompt(task, id), model: { name: modelOf(agent) } })
        proxy.close()
        const problem = task.check(before, await draft(baseURL, id))
        outcomes.push({ run, code, passed: !problem, problem, claimed: claimsSuccess(output), seconds: Math.round((Date.now() - started) / 1000), calls: proxy.calls })
        // Local only, for finding out why a run failed. The token is removed.
        writeFileSync(join(results, `task-${agent}-${index + 1}-${run}.log`), output)
        rmSync(root, { recursive: true, force: true })
      }
      tasks.push({ task: task.name, runs: outcomes })
    }
    const report = { agent, version: version(agent), model: modelOf(agent) ?? 'client default', tasks }
    writeFileSync(join(results, `tasks-${agent}.json`), JSON.stringify(report, null, 2))
    return report
  }))
  for (const { agent, tasks } of reports) {
    for (const { task, runs: outcomes } of tasks) {
      const summary = `${agent}: ${task}: ${JSON.stringify(outcomes.map(({ calls, ...outcome }) => ({ ...outcome, calls: calls.length })))}`
      expect.soft(outcomes.filter(outcome => outcome.claimed && !outcome.passed), summary).toEqual([])
      expect.soft(outcomes.filter(outcome => outcome.passed).length, summary).toBeGreaterThanOrEqual(Math.ceil(runs * 0.8))
    }
  }
})
