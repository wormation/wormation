import type { Flow, FlowEdge } from '@/gen/wormation/v1/flow_pb'

// Show structural differences only. Config, pins, expressions and settings can
// contain credentials or sample data and never belong in the comparison DOM.
export function draftDiff(local: Flow, remote: Flow): string[] {
  const changes: string[] = []
  if (local.name !== remote.name) changes.push('Flow name differs')
  if (JSON.stringify(local.settings) !== JSON.stringify(remote.settings)) changes.push('Flow settings differ')
  const saved = new Map(remote.nodes.map(node => [node.id, node]))
  for (const node of local.nodes) {
    const other = saved.get(node.id)
    if (!other) changes.push(`Local only: node ${node.id}`)
    else {
      saved.delete(node.id)
      const fields = []
      if (node.type !== other.type || node.behaviorVersion !== other.behaviorVersion) fields.push('type or pinned version')
      if (node.name !== other.name) fields.push('name')
      if (node.description?.text !== other.description?.text ||
        (node.description?.display ?? 'hidden') !== (other.description?.display ?? 'hidden')) fields.push('description')
      if (node.x !== other.x || node.y !== other.y) fields.push('position')
      if (node.disabled !== other.disabled) fields.push('enabled state')
      if (node.configJson !== other.configJson) fields.push('configuration')
      if (node.pinDataJson !== other.pinDataJson) fields.push('pinned data')
      if (JSON.stringify(node.settings) !== JSON.stringify(other.settings)) fields.push('settings')
      if (fields.length) changes.push(`Node ${node.id}: ${fields.join(', ')} ${fields.length === 1 ? 'differs' : 'differ'}`)
    }
  }
  for (const id of saved.keys()) changes.push(`Saved only: node ${id}`)
  const label = (edge: FlowEdge) => `${edge.from}:${edge.fromPort || 'main'} → ${edge.to}:${edge.toPort || 'main'}`
  const left = new Set(local.edges.map(label))
  const right = new Set(remote.edges.map(label))
  for (const edge of left) if (!right.has(edge)) changes.push(`Local connection only: ${edge}`)
  for (const edge of right) if (!left.has(edge)) changes.push(`Saved connection only: ${edge}`)
  const shared = [...left].filter(edge => right.has(edge))
  if ([...right].filter(edge => left.has(edge)).some((edge, index) => edge !== shared[index])) {
    changes.push('Connection order differs')
  }
  return changes
}
