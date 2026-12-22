import { create, toJsonString } from '@bufbuild/protobuf'

import { type Flow, FlowSchema } from '@/gen/wormation/v1/flow_pb'
import { downloadJson } from '@/lib/download'
import { fromGraph, toGraph } from './convert'
import { entries, record } from './fields/agentLibrary'

/** A file or clipboard selection cannot grant automatic HTTP or sub-flow calls. */
export function resetPreviewPolicy(copy: Flow) {
  for (const node of copy.nodes) {
    if (node.type !== 'ai.agent') continue
    const config: unknown = JSON.parse(node.configJson || '{}')
    if (!record(config)) continue
    const tools = entries(config.tools)
    if (!tools.some(tool => 'previewAutomatic' in tool)) continue
    for (const tool of tools) delete tool.previewAutomatic
    if (typeof config.tools === 'string') config.tools = JSON.stringify(tools)
    node.configJson = JSON.stringify(config)
  }
  return copy
}

/** Returns an importable file without references to the folder, the error flow or stored state. */
export function portableFlow(flow: Flow) {
  const { name, settings } = flow
  // The editor writes node settings through the graph. Do the same here so both exports match.
  const { nodes, edges } = toGraph(flow)
  const portable = create(FlowSchema, {
    name, ...fromGraph(nodes, edges), settings: settings && { ...settings, errorFlowId: '', folder: '' },
  })
  return {
    json: toJsonString(FlowSchema, resetPreviewPolicy(portable), { prettySpaces: 2 }),
    filename: `${name.replace(/[^a-z0-9._-]+/gi, '-') || 'flow'}.json`,
  }
}

export async function downloadFlow(flow: Flow) {
  const { json, filename } = portableFlow(flow)
  if (flow.nodes.some(n => {
    if (n.type !== 'ai.agent') return false
    const config: unknown = JSON.parse(n.configJson || '{}')
    return record(config) && entries(config.skills).length > 0
  })) {
    const { versionClient } = await import('@/api/client')
    const { bundleJson } = await versionClient.exportAgentDraft({ draft: flow })
    downloadJson(bundleJson, filename)
    return
  }
  downloadJson(json, filename)
}
