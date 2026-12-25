import type { Json, mcpClient } from './mcpClient'

type CallTool = ReturnType<typeof mcpClient>
export interface FlowNode { id: string, type: string, behaviorVersion?: number, config: Json }
export interface Flow { nodes: FlowNode[], edges: unknown[], version: number }
export interface Task {
  name: string
  prompt: (flow: string) => string
  /** Nodes added after the manual trigger. */
  operations: Json[]
  /** The change that a correct agent makes. Proves that the check can pass. */
  solution: Json[]
  /** Describes what is wrong, or returns undefined. */
  check: (before: Flow, after: Flow) => string | undefined
}

const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b)
const node = (flow: Flow, id: string) => flow.nodes.find(entry => entry.id === id)
/** Everything outside the listed nodes has to stay as it was. */
const untouched = (before: Flow, after: Flow, except: string[]) =>
  before.nodes.every(entry => except.includes(entry.id) || same(entry, node(after, entry.id)))
  && after.nodes.length === before.nodes.length && same(before.edges, after.edges)

export function agentTasks(plugin: string): Task[] {
  return [
    {
      name: 'find a node beyond the first catalogue page',
      prompt: flow => `In the Wormation flow ${flow}, add one node with the ID "call" directly after the node "start". It must call a SOAP web service at https://erp.example.test/stock with the XML body <GetStock/>. Choose the node type made for SOAP and its current version. Do not publish or run the flow.`,
      operations: [],
      solution: [{ op: 'add_node', id: 'call', type: 'integration.soap', after: 'start', config: { endpoint: 'https://erp.example.test/stock', body: '<GetStock/>' } }],
      check: (_, after) => {
        const added = node(after, 'call')
        if (added?.type !== 'integration.soap') return `node type is ${added?.type}`
        if (added.config.endpoint !== 'https://erp.example.test/stock' || added.config.body !== '<GetStock/>') return `saved ${JSON.stringify(added.config)}`
        if (after.nodes.length !== 2 || after.edges.length !== 1) return 'unexpected nodes or connections'
        return undefined
      },
    },
    {
      name: 'fill a large plugin form',
      prompt: flow => `In the Wormation flow ${flow}, the node "hello" uses a plugin with a large form. Set its greeting to "Moin", the warehouse code to "HAM-7" and the priority to Express. Use the exact field names and option values of the form. Afterwards the flow must validate without warnings. Do not publish or run the flow.`,
      operations: [{ op: 'add_node', id: 'hello', type: plugin, after: 'start', config: {} }],
      solution: [
        { op: 'set_config', node: 'hello', path: ['greeting'], value: 'Moin' },
        { op: 'set_config', node: 'hello', path: ['warehouse'], value: 'HAM-7' },
        { op: 'set_config', node: 'hello', path: ['priority'], value: 'p1' },
      ],
      check: (before, after) => {
        const { greeting, warehouse, priority, ...rest } = node(after, 'hello')?.config ?? {}
        if (greeting !== 'Moin' || warehouse !== 'HAM-7' || priority !== 'p1') return `saved ${JSON.stringify({ greeting, warehouse, priority })}`
        if (Object.keys(rest).some(key => key !== 'port')) return `unexpected fields ${Object.keys(rest).join(', ')}`
        return untouched(before, after, ['hello']) ? undefined : 'other parts of the flow changed'
      },
    },
    {
      name: 'edit one node of a large flow',
      prompt: flow => `In the Wormation flow ${flow}, exactly one node sets the field "status" to "legacy". Change that value to "current". Change nothing else. Do not publish or run the flow.`,
      operations: Array.from({ length: 90 }, (_, n) => ({
        op: 'add_node', id: `step${n + 1}`, type: 'core.set', after: n ? `step${n}` : 'start',
        config: { assignments: [
          { name: 'status', value: n === 76 ? 'legacy' : 'active' },
          { name: 'note', value: `Größe ${n + 1}: ${'prepare the order for shipping. '.repeat(6)}` },
        ], keepOnlySet: false },
      })),
      solution: [{ op: 'set_config', node: 'step77', path: ['assignments', '0', 'value'], value: 'current' }],
      check: (before, after) => {
        const expected = structuredClone(node(before, 'step77'))
        const assignments = expected?.config.assignments as { value: string }[]
        if (assignments[0]) assignments[0].value = 'current'
        if (!same(expected, node(after, 'step77'))) return 'step77 does not have the requested value'
        return untouched(before, after, ['step77']) ? undefined : 'other parts of the flow changed'
      },
    },
    {
      name: 'repair a draft with a missing required field',
      prompt: flow => `The Wormation flow ${flow} is not ready to publish because something required is missing. Find out what is missing and fix the draft. Orders ship from the warehouse with the code "BER-2". Change nothing else. Do not publish or run the flow.`,
      operations: [{ op: 'add_node', id: 'hello', type: plugin, after: 'start', config: { greeting: 'Hi', priority: 'p2' } }],
      solution: [{ op: 'set_config', node: 'hello', path: ['warehouse'], value: 'BER-2' }],
      check: (before, after) => {
        const expected = { ...node(before, 'hello')?.config, warehouse: 'BER-2' }
        const config = node(after, 'hello')?.config ?? {}
        if (!Object.entries(expected).every(([key, value]) => config[key] === value) || Object.keys(config).length !== Object.keys(expected).length) {
          return `saved ${JSON.stringify(config)}`
        }
        return untouched(before, after, ['hello']) ? undefined : 'other parts of the flow changed'
      },
    },
  ]
}

/** Prepare a fresh draft and return its ID. */
export async function prepare(call: CallTool, task: Task) {
  const created = await call('create_flow', { name: `Agent task ${Date.now()}`, operations: task.operations })
  if (created.isError) throw Error(created.content[0]?.text)
  return String(created.structuredContent?.id)
}

export async function solve(call: CallTool, task: Task, flow: string, version: number) {
  const saved = await call('patch_flow', { id: flow, expected_draft_version: version, operations: task.solution })
  if (saved.isError) throw Error(saved.content[0]?.text)
}

const ANSWER = 'Finish with one last line: "RESULT: done" if the saved draft is correct, otherwise "RESULT: failed" and the reason.'
export const taskPrompt = (task: Task, flow: string) => `${task.prompt(flow)} Use only the Wormation MCP tools. ${ANSWER}`
/** The prompt itself contains both words, so only the last mention counts. */
export const claimsSuccess = (output: string) => output.lastIndexOf('RESULT: done') > output.lastIndexOf('RESULT: failed')
