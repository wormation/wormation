import { create, toJsonString } from '@bufbuild/protobuf'

import { type Flow, FlowSchema } from '@/gen/wormation/v1/flow_pb'
import { downloadJson } from '@/lib/download'
import { fromGraph, toGraph } from './convert'

/** Returns an importable file without references to the folder, the error flow or stored state. */
export function portableFlow(flow: Flow) {
  const { name, settings } = flow
  // The editor writes node settings through the graph. Do the same here so both exports match.
  const { nodes, edges } = toGraph(flow)
  const portable = create(FlowSchema, {
    name, ...fromGraph(nodes, edges), settings: settings && { ...settings, errorFlowId: '', folder: '' },
  })
  return {
    json: toJsonString(FlowSchema, portable, { prettySpaces: 2 }),
    filename: `${name.replace(/[^a-z0-9._-]+/gi, '-') || 'flow'}.json`,
  }
}

export function downloadFlow(flow: Flow) {
  const { json, filename } = portableFlow(flow)
  downloadJson(json, filename)
}
