import { create } from '@bufbuild/protobuf'
import { FlowNodeSchema, FlowSchema, type Flow, type FlowNode, type NodeType } from '@/gen/wormation/v1/flow_pb'
import { nextNodeId, parseConfig, port, toGraph } from './convert'
import { activeExpression } from './fields/expressionLanguage'
import { CACHE, GROUP, LOOP } from './frames'
import { ERROR, hasRuntimePorts, inputPorts, LINK_IN, LINK_OUT, MAIN, outputPorts, parameterExpression } from './schema'

export function isProcessingStep(type: NodeType | undefined) {
  return !!type && !type.trigger && !type.type.startsWith('trigger.')
    && ![GROUP, LOOP, CACHE, 'core.note', LINK_IN, LINK_OUT].includes(type.type)
}

// Match quoted strings as whole tokens so examples inside string literals are inert.
// Single-quoted strings use the same JSON escapes plus escaped apostrophes.
function nodeLiteral(token: string): string {
  const json = token.startsWith("'")
    ? `"${token.slice(1, -1).replace(/\\.|"/g, s => s === "\\'" ? "'" : s === '"' ? '\\"' : s)}"`
    : token
  const id: unknown = JSON.parse(json)
  if (typeof id !== 'string') throw new Error('Expected a node ID.')
  return id
}

export function checkReferences(node: FlowNode, id: string, operation: 'extracting' | 'wrapping' | 'unwrapping' = 'extracting') {
  if (node.type === 'core.note') return
  const config = parseConfig(node.configJson)
  const moving = node.id === id
  const label = node.name || node.id
  if (node.type === LOOP && config.mode === 'pagination' && config.source === id) {
    throw new Error(`“${label}” uses ${id} for pagination.`)
  }
  if (moving && (['core.stack', 'core.respond'].includes(node.type)
    || (node.type === 'core.variable' && config.scope !== 'tenant')
    || (node.type === 'core.deduplicate' && ['acrossRuns', 'valueChanges'].includes(String(config.scope)))
    || (node.type === 'ai.agent' && (String(config.sessionKey ?? '').trim() || parameterExpression(config, 'sessionKey'))))) {
    throw new Error(`“${label}” depends on the current flow or run. Keep it in this flow.`)
  }

  function visit(value: unknown, path: string) {
    if (typeof value === 'string' && value.includes('$')) {
      const unfinished = activeExpression(value, (start, end) => {
        const body = value.slice(start + 2, end - 2)
        // A literal ID may itself be parenthesized. Ignore ordinary quoted strings.
        const tokens = /(\$(?:\s*\()+\s*)?("(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*')|(?<![\w$.])\$(?:run|vars)\b/g
        for (const [token, call, literal] of body.matchAll(tokens)) {
          if (literal && !call) continue
          const target = literal ? nodeLiteral(literal) : undefined
          if (target === undefined ? !moving : moving === (target === id)) continue
          const reference = target === undefined ? token : `$('${target}')`
          if (operation !== 'extracting') {
            throw new Error(`Remove direct references to ${id} in “${label}” (${path}) before ${operation}.`)
          }
          throw new Error(`“${label}” uses ${reference} in ${path}. Pass the value as an input item before extracting.`)
        }
      })
      if (unfinished && (moving || value.includes(id))) {
        throw new Error(`Finish the expression in “${label}” (${path}) before ${operation}.`)
      }
    } else if (value && typeof value === 'object') {
      for (const [key, field] of Object.entries(value)) {
        if (node.type === 'core.code' && !path && key === 'source') continue
        if (node.type === 'core.mapFields' && (key === 'literal' || key === 'fallback')) continue
        visit(field, path ? `${path}.${key}` : key)
      }
    }
  }
  visit(config, '')
}

/** Plan a single waiting call. No changes are applied until the child is published. */
export function extractStep(parent: Flow, id: string, type: NodeType, trigger: NodeType, execute: NodeType, runtimePorts?: string[]) {
  const step = parent.nodes.find(n => n.id === id)
  if (!step || type.type !== step.type || !isProcessingStep(type) || step.disabled
    || toGraph(parent).nodes.find(n => n.id === id)?.parentId) {
    throw new Error(`Cannot extract “${id}”. Choose an enabled processing step outside groups and loops.`)
  }
  const steps = step.name.trim() || id
  const config = parseConfig(step.configJson)
  const incoming = parent.edges.filter(e => e.to === id)
  const outgoing = parent.edges.filter(e => e.from === id)
  const inputs = inputPorts(type, config)
  const outputs = outputPorts(type, config, undefined, runtimePorts).filter(p => p !== ERROR)
  if (hasRuntimePorts(type) && !runtimePorts) throw new Error(`Check the output ports of “${steps}” first.`)
  if (incoming.length !== 1 || outgoing.length > 1 || inputs.length !== 1 || outputs.length !== 1
    || inputs[0] !== MAIN || outputs[0] !== MAIN || incoming.some(e => port(e.toPort) !== MAIN)
    || outgoing.some(e => port(e.fromPort) !== MAIN)) {
    throw new Error(`“${steps}” needs one main input connection and at most one main output connection. Check its ports and remove any branches or error wires.`)
  }
  for (const node of parent.nodes) checkReferences(node, id)
  const triggerId = nextNodeId(trigger.type, [id])
  const loopId = nextNodeId(execute.type, parent.nodes.map(n => n.id))
  const { x, y } = step
  const child = create(FlowSchema, {
    name: steps, settings: { timezone: parent.settings?.timezone ?? 'UTC' },
    nodes: [
      { id: triggerId, type: trigger.type, behaviorVersion: trigger.behaviorVersion, x: x - 280, y },
      { ...step, pinDataJson: '' },
    ],
    edges: [{ from: triggerId, to: id }],
  })
  function replace(flowId: string): Flow {
    return create(FlowSchema, {
      ...parent,
      nodes: parent.nodes.map(n => n.id !== id ? n : create(FlowNodeSchema, {
        id: loopId, type: execute.type, behaviorVersion: execute.behaviorVersion, x, y,
        configJson: JSON.stringify({ flowId, mode: 'once', wait: true }),
      })),
      edges: parent.edges.map(e => ({
        ...e, from: e.from === id ? loopId : e.from, to: e.to === id ? loopId : e.to,
      })),
    })
  }
  return { child, replace, loopId, steps, pinned: !!step.pinDataJson }
}
