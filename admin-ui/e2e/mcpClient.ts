import type { Call } from './mcpAgents'

export type Json = Record<string, unknown>
export interface ToolResult {
  content: { type: string, text: string }[]
  structuredContent?: Json
  isError?: boolean
}

/** Call Wormation's MCP server directly, without an agent. */
export function mcpClient(url: string, token: string) {
  return async (...[name, args]: Call): Promise<ToolResult> => {
    const response = await fetch(url, {
      method: 'POST',
      headers: {
        'Content-Type': 'application/json', 'Accept': 'application/json, text/event-stream',
        'Authorization': `Bearer ${token}`, 'MCP-Protocol-Version': '2025-06-18',
      },
      body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'tools/call', params: { name, arguments: args } }),
    })
    const reply = await response.json() as { result?: ToolResult, error?: unknown }
    if (!reply.result) throw Error(`${name}: ${JSON.stringify(reply.error)}`)
    return reply.result
  }
}

/** Both sizes that the server limits (`crates/mcp/src/budget.rs`). */
export const size = (value: unknown) => ({
  bytes: Buffer.byteLength(JSON.stringify(value)),
  characters: [...JSON.stringify(value, null, 2)].length,
})

type CallTool = ReturnType<typeof mcpClient>
const scope = { live: false }

/**
 * Store variables whose results are as large as the server allows: one limited
 * by bytes, one by formatted characters and one with multibyte text. Every
 * entry has a marker, so a cut anywhere is visible.
 */
export async function largestResults(call: CallTool, flow: string) {
  const entry = {
    bytes: (marker: string) => ({ marker, text: 'x'.repeat(300) }),
    characters: (marker: string) => ({ marker, a: [{ b: [1] }] }),
    multibyte: (marker: string) => ({ marker, text: 'Größe 👩‍💻 "ü"\n'.repeat(8) }),
  }
  const results: { name: string, call: Call, markers: string[], bytes: number, characters: number }[] = []
  for (const [name, build] of Object.entries(entry)) {
    const value = (count: number) => Array.from({ length: count }, (_, n) => build(`M${name[0]}${String(n).padStart(4, '0')}`))
    const read: Call = ['get_workflow_variable', { scope: { ...scope, flow_id: flow }, name }]
    let revision: string | undefined
    const fits = async (count: number) => {
      const saved = await call('set_workflow_variable', { scope: { ...scope, flow_id: flow }, name, value_json: JSON.stringify(value(count)), revision })
      // Values above the storage limit are above the result limit too.
      if (saved.isError) return undefined
      const result = await call(...read)
      revision = String(result.structuredContent?.revision ?? revision)
      return result.structuredContent?.complete === undefined ? result : undefined
    }
    let low = 1
    let high = 400
    while (high - low > 1) {
      const middle = (low + high) >> 1
      if (await fits(middle)) low = middle
      else high = middle
    }
    const result = await fits(low)
    if (!result) throw Error(`No complete result for ${name}`)
    results.push({ name, call: read, markers: value(low).map(({ marker }) => marker), ...size(result.structuredContent) })
  }
  return results
}

/** Ordinary search terms and the authoring tool that they must find. */
export const searches: Record<string, string> = {
  'list node types': 'list_node_types',
  'describe node type fields': 'describe_node_type',
  'create flow': 'create_flow',
  'edit flow nodes': 'patch_flow',
  'validate flow': 'validate_flow',
}

/** Errors an agent can correct, with the part of the text that helps it. */
export const failures: { call: Call, text: string }[] = [
  { call: ['get_flow', { id: 'not-a-uuid' }], text: 'expected a UUID' },
  { call: ['list_node_types', { limit: 0 }], text: 'limit must be positive' },
  { call: ['get_run', { id: '00000000-0000-4000-8000-000000000000' }], text: 'runs:read' },
  { call: ['list_node_types', { cursor: 'part.0' }], text: 'omit cursor to start again' },
]
