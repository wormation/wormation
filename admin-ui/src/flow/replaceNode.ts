import type { NodeType } from '@/gen/wormation/v1/flow_pb'

import { connectionAvailable } from './connections'
import { graphEdge, port, type NodeData } from './convert'
import { GROUP, ownsBody, type Wire } from './frames'
import { defaultConfig, ERROR, hiddenFromPicker, inputPorts, LINK_IN, LINK_OUT, MAIN, outputPorts } from './schema'

export function replaceable(kind: string) {
  return kind !== GROUP && !ownsBody(kind) && kind !== 'core.note'
}

export function replacementChoices(types: NodeType[], kind: string, trigger: boolean | undefined, inLoop: boolean) {
  const identity = (type: string) => type.startsWith('tenantpkg.') ? type.split('@')[0] : type
  return types.filter(type => {
    if (!replaceable(type.type) || hiddenFromPicker(type) || identity(type.type) === identity(kind)) return false
    if (trigger !== undefined && type.trigger !== trigger) return false
    if (!inLoop) return true
    // One end of a link cannot take a step's place in the chain.
    if (type.type === LINK_OUT || type.type === LINK_IN) return false
    const config = defaultConfig(type)
    return !type.trigger && inputPorts(type, config).includes(MAIN) && outputPorts(type, config).includes(MAIN)
  })
}

export function freshData(previous: NodeData, type: NodeType): NodeData {
  return {
    definitionIndex: previous.definitionIndex,
    ...(previous.description && { description: previous.description }),
    type: type.type, behaviorVersion: type.behaviorVersion, config: defaultConfig(type), disabled: false,
  }
}

function primary(outputs: string[]) {
  return outputs.includes(MAIN) ? MAIN : outputs.find(p => p !== ERROR)
}

/** Rebuild incident wires in draft order. Check endpoints before generating IDs:
 * connectionAvailable treats a stored edge with the same ID as itself. */
export function replacementEdges(
  id: string, edges: Wire[], oldOutputs: string[], inputs: string[], outputs: string[], allowed: (edge: Wire) => boolean = () => true,
) {
  const kept: Wire[] = []
  const lost: Wire[] = []
  const before = primary(oldOutputs)
  const after = primary(outputs)
  for (const edge of edges) {
    const { source, target } = edge
    if (source !== id && target !== id) {
      kept.push(edge)
      continue
    }
    let from: string | undefined = port(edge.sourceHandle)
    let to: string | undefined = port(edge.targetHandle)
    if (source === id && !outputs.includes(from)) from = from === before ? after : undefined
    if (target === id) {
      const available = (input: string) =>
        connectionAvailable({ source, target, sourceHandle: from ?? null, targetHandle: input }, kept)
      if (!inputs.includes(to) || !available(to)) to = inputs.find(available)
    }
    const next = from && to ? graphEdge(source, from, target, to) : undefined
    // Leave out the ID here: connectionAvailable would skip a stored edge with the same one.
    if (next && allowed(next) && connectionAvailable({ source, target, sourceHandle: next.sourceHandle ?? null, targetHandle: next.targetHandle ?? null }, kept)) {
      kept.push(next)
    } else lost.push(edge)
  }
  return { kept, lost }
}
