import { create } from '@bufbuild/protobuf'
import { FlowSchema, type Flow, type NodeType, FlowEdgeSchema, FlowNodeSchema } from '@/gen/wormation/v1/flow_pb'
import { nextNodeId, parseConfig } from './convert'
import { duplicateGraph } from './editorCommands'
import { LOOP } from './frames'
import { LINK_OUT, existsLoopHint, rowExistsBranches } from './schema'

export const executeFlow = 'core.executeFlow'
export const loopDefaults = { mode: 'batches', batchSize: 1, batchFailure: 'stop', collectResults: false }

export function extractBody(parent: Flow, id: string, ids: Set<string>, trigger: NodeType, execute: NodeType) {
  const first = parent.edges.find(e => e.from === id && e.fromPort === 'body')
  const owner = parent.nodes.find(n => n.id === id)
  if (!owner || !first || !ids.has(first.to)) throw new Error('Add a step to this loop first.')
  if (owner.behaviorVersion === 2 && ['pagination', 'condition'].includes(String(parseConfig(owner.configJson).mode))) {
    throw new Error('Switch to For each before extracting a controlled loop.')
  }
  const loopId = nextNodeId(execute.type, parent.nodes.map(n => n.id))
  const triggerId = nextNodeId(trigger.type, ids)
  const internal = parent.nodes.filter(n => ids.has(n.id))
  const child = create(FlowSchema, {
    name: `${parent.name} – ${owner.name || owner.id}`,
    settings: { timezone: parent.settings?.timezone ?? 'UTC' },
    nodes: [{ id: triggerId, type: trigger.type, behaviorVersion: trigger.behaviorVersion, x: owner.x - 180, y: owner.y + 66 }, ...internal],
    edges: [{ from: triggerId, to: first.to }, ...parent.edges.filter(e => ids.has(e.from))],
  })
  const replace = (flowId: string) => {
    parent.nodes = parent.nodes.filter(n => !ids.has(n.id))
    parent.nodes.push(create(FlowNodeSchema, {
      id: loopId, type: execute.type, behaviorVersion: execute.behaviorVersion,
      configJson: JSON.stringify({ flowId, mode: 'once', wait: true }),
    }))
    parent.edges = parent.edges.filter(e => !ids.has(e.from) && !ids.has(e.to))
    parent.edges.push(create(FlowEdgeSchema, { from: id, fromPort: 'body', to: loopId }))
    return parent
  }
  return { child, replace, loopId, steps: internal.map(n => n.name || n.id).join(', ') }
}

/** The two ends of a link are an ordinary step only together. */
function keepLinksTogether(flow: Flow, ids: Set<string>) {
  const outs = new Set(flow.nodes.filter(n => n.type === LINK_OUT).map(n => n.id))
  if (flow.edges.some(e => outs.has(e.from) && ids.has(e.from) !== ids.has(e.to))) {
    throw new Error('Select both ends of each link, or neither.')
  }
}

export function inlineSubflow(parent: Flow, id: string, child: Flow, loop: NodeType) {
  const call = parent.nodes.find(n => n.id === id)
  const config = parseConfig(call?.configJson ?? '')
  const trigger = child.nodes.find(n => n.type === 'trigger.subflow')
  if (!call || !trigger || config.flowId !== child.id || config.wait === false
    || (Array.isArray(config.mapping) && config.mapping.length) || config.$expressions
    || !['once', 'batches', 'perItem'].includes(String(config.mode ?? 'once'))) {
    throw new Error('Use a fixed sub-flow without input mapping that waits for completion.')
  }
  const copy = duplicateGraph(child, parent.nodes.map(n => n.id))
  const entry = copy.nodes.find(n => n.type === 'trigger.subflow')
  if (!entry || copy.nodes.filter(n => n.type.startsWith('trigger.')).length !== 1) throw new Error('Choose a flow with one Sub-flow trigger.')
  const body = copy.nodes.filter(n => n !== entry && !['core.group', 'core.note'].includes(n.type))
  if (!body.length || copy.edges.length !== body.length) throw new Error('Choose a connected, linear sub-flow.')
  const seen = new Set([entry.id])
  const used = new Set<string>()
  for (const edge of copy.edges) {
    const key = `${edge.from}/${edge.fromPort || 'main'}`
    if (used.has(key) || seen.has(edge.to) || (edge.toPort || 'main') !== 'main' || !['main', 'body'].includes(edge.fromPort || 'main')) {
      throw new Error('The sub-flow contains branches or shared inputs.')
    }
    used.add(key)
    seen.add(edge.to)
  }
  const nested = parent.edges.find(e => e.to === id && e.fromPort === 'body')
  if (nested && config.mode === 'once' && !parent.edges.some(e => e.from === id)) {
    parent.nodes = parent.nodes.filter(n => n !== call)
    parent.edges = parent.edges.filter(e => e.to !== id && e.from !== id)
    for (const e of copy.edges) if (e.from === entry.id) { e.from = nested.from; e.fromPort = 'body' }
  } else {
    call.type = LOOP
    call.behaviorVersion = loop.behaviorVersion
    call.configJson = JSON.stringify({
      batchSize: config.mode === 'batches' ? config.batchSize ?? 100 : 1,
      execution: config.mode === 'perItem' ? 'parallel' : 'sequential',
      batchFailure: config.batchFailure ?? 'stop',
    })
    for (const e of copy.edges) if (e.from === entry.id) { e.from = id; e.fromPort = 'body' }
  }
  parent.nodes.push(...body)
  parent.edges.push(...copy.edges)
  return parent
}

/** Finds the first step of a linear chain, or names what keeps it out of a loop. */
export function chainStart(flow: Flow, selected: Flow['nodes'], incoming: Flow['edges'], inner: Flow['edges'], exiting: Flow['edges'], container = 'a loop') {
  const label = (id: string) => `“${flow.nodes.find(n => n.id === id)?.name || id}”`
  const excluded = selected.find(n => n.type.startsWith('trigger.') || n.type === 'core.note' || n.type === 'core.group')
  if (excluded) throw new Error(`Deselect ${label(excluded.id)}. ${container === 'a loop' ? 'A loop' : container} cannot contain triggers, notes or groups.`)
  for (const e of [...inner, ...exiting]) {
    if (e.fromPort === 'body') throw new Error(`Select ${label(e.from)} without the steps inside it.`)
    if ((e.fromPort || 'main') !== 'main') {
      throw new Error(`${label(e.from)} connects to ${label(e.to)} through its “${e.fromPort}” output. Steps in ${container} can only use the main output.`)
    }
  }
  for (const e of [...incoming, ...inner]) {
    if ((e.toPort || 'main') !== 'main') {
      throw new Error(`${label(e.from)} connects to the “${e.toPort}” input of ${label(e.to)}. Steps in ${container} can only use the main input.`)
    }
  }
  for (const n of selected) {
    if ([...inner, ...exiting].filter(e => e.from === n.id).length > 1) {
      throw new Error(`${label(n.id)} connects to several steps. Steps in ${container} can have only one outgoing connection.`)
    }
    if ([...incoming, ...inner].filter(e => e.to === n.id).length > 1) {
      throw new Error(`${label(n.id)} has several incoming connections. Steps in ${container} can have only one.`)
    }
  }
  // With at most one edge in and out per step, each start is a separate chain.
  const [first, second] = selected.filter(n => !inner.some(e => e.to === n.id))
  if (!first) throw new Error('Select one linear chain of steps.')
  if (second) throw new Error(`${label(first.id)} and ${label(second.id)} are not connected within the selection. Select one continuous chain.`)
  return first
}

export function wrapLoop(parent: Flow, ids: Set<string>, loop: NodeType): Flow {
  keepLinksTogether(parent, ids)
  const selected = parent.nodes.filter(n => ids.has(n.id))
  const incoming = parent.edges.filter(e => !ids.has(e.from) && ids.has(e.to))
  const exiting = parent.edges.filter(e => ids.has(e.from) && !ids.has(e.to) && e.fromPort !== 'body')
  const inner = parent.edges.filter(e => ids.has(e.from) && ids.has(e.to))
  const branching = selected.find(n => rowExistsBranches(n.type, parseConfig(n.configJson)))
  if (branching) throw new Error(existsLoopHint(branching.type))
  const first = chainStart(parent, selected, incoming, inner, exiting)
  const id = nextNodeId(LOOP, parent.nodes.map(n => n.id))
  return create(FlowSchema, {
    id: parent.id, name: parent.name, settings: parent.settings, enabled: parent.enabled,
    nodes: [{ id, type: LOOP, behaviorVersion: loop.behaviorVersion, x: first.x - 50, y: first.y - 66, configJson: '{}' },
      ...parent.nodes.map(n => n.id === exiting[0]?.to ? { ...n, x: Math.max(n.x, first.x + 400 + (ids.size - 1) * 182) } : n)],
    edges: [{ from: id, fromPort: 'body', to: first.id }, ...parent.edges.map(e => ({
      ...e, from: e === exiting[0] ? id : e.from, to: e === incoming[0] ? id : e.to,
    }))],
  })
}

export function extractLoop(parent: Flow, ids: Set<string>, trigger: NodeType, execute: NodeType) {
  keepLinksTogether(parent, ids)
  const selected = parent.nodes.filter(n => ids.has(n.id))
  const entering = parent.edges.filter(e => !ids.has(e.from) && ids.has(e.to))
  const leaving = parent.edges.filter(e => ids.has(e.from) && !ids.has(e.to))
  const internal = parent.edges.filter(e => ids.has(e.from) && ids.has(e.to))
  const first = selected.find(n => n.id === entering[0]?.to)
  const invalid = new Error('Select one connected chain with one main input, no branches and at most one main exit.')
  if (!first || entering.length !== 1 || leaving.length > 1 || internal.length !== selected.length - 1
    || selected.some(n => n.type.startsWith('trigger.') || n.type === 'core.note')
    || [...entering, ...internal, ...leaving].some(e => (e.fromPort || 'main') !== 'main' || (e.toPort || 'main') !== 'main')) {
    throw invalid
  }
  const order = new Set<string>()
  let cursor = first.id
  while (!order.has(cursor)) {
    order.add(cursor)
    const next = internal.find(e => e.from === cursor)
    if (!next) break
    cursor = next.to
  }
  if (order.size !== selected.length || (leaving[0] && leaving[0].from !== cursor)) throw invalid

  for (const node of parent.nodes) {
    const text = node.configJson.replaceAll('\\"', '"')
    for (const match of text.matchAll(/\$\(\s*["']([^"']+)["']\s*\)/g)) {
      if (match[1] && ids.has(node.id) !== ids.has(match[1])) {
        throw new Error(`Remove the reference from ${node.id} to ${match[1]} across the loop boundary.`)
      }
    }
    if (node.id === leaving[0]?.to && /\$(json|input|item)\b/.test(text)) {
      throw new Error(`Disconnect ${node.id} and remap its input to the loop summary after extraction.`)
    }
  }
  const { x, y } = first
  const triggerId = nextNodeId(trigger.type, ids)
  const loopId = nextNodeId(execute.type, parent.nodes.map(n => n.id))
  const child = create(FlowSchema, {
    name: `${parent.name} – ${loopId}`,
    settings: { timezone: parent.settings?.timezone ?? 'UTC' },
    nodes: [{ id: triggerId, type: trigger.type, behaviorVersion: trigger.behaviorVersion, x: first.x - 280, y: first.y }, ...selected],
    edges: [{ from: triggerId, to: first.id }, ...internal],
  })
  function replace(flowId: string): Flow {
    return create(FlowSchema, {
      id: parent.id, name: parent.name, settings: parent.settings, enabled: parent.enabled,
      nodes: [...parent.nodes.filter(n => !ids.has(n.id)), {
        id: loopId, type: execute.type, behaviorVersion: execute.behaviorVersion, name: 'Loop over items',
        configJson: JSON.stringify({ ...loopDefaults, flowId }), x, y,
      }],
      edges: parent.edges.filter(e => !ids.has(e.from) || !ids.has(e.to)).map(e => ({
        ...e, from: ids.has(e.from) ? loopId : e.from, to: ids.has(e.to) ? loopId : e.to,
      })),
    })
  }
  return { child, replace, loopId, steps: [...order].join(' → ') }
}
