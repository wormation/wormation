import type { Flow } from '@/gen/wormation/v1/flow_pb'

export const MAX_NODE_ID = 64

/** Why a new node ID cannot be used, or undefined. The server applies the same rules. */
export function nodeIdProblem(id: string, current: string, taken: Iterable<string>): string | undefined {
  if (!id) return 'Enter an ID.'
  if (id === current) return 'Enter a different ID.'
  if (!/^[A-Za-z]/.test(id)) return 'Start with a letter.'
  if (!/^[A-Za-z0-9_-]+$/.test(id)) return 'Use only letters, digits, _ and -.'
  if (id.length > MAX_NODE_ID) return `Use at most ${MAX_NODE_ID} characters.`
  if (new Set(taken).has(id)) return `Another node already uses ${id}.`
}

/** Nodes whose ID changed: same place in the definition, type and position. */
export function renamedNodes(base: Pick<Flow, 'nodes'>, preview: Pick<Flow, 'nodes'>) {
  const before = new Set(base.nodes.map(node => node.id))
  const after = new Map(preview.nodes.map(node => [node.id, node]))
  const added = preview.nodes.filter(node => !before.has(node.id))
  return base.nodes.flatMap((node) => {
    if (after.has(node.id)) return []
    const matches = added.filter(other => other.type === node.type && other.x === node.x && other.y === node.y)
    return matches.length === 1 && matches[0] ? [{ from: node.id, to: matches[0].id }] : []
  })
}
