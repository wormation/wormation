import { create } from '@bufbuild/protobuf'
import type { InjectionKey, Ref } from 'vue'
import { FlowSchema, type FlowSettings } from '@/gen/wormation/v1/flow_pb'
import type { NodeData } from '../convert'
import { isDatabaseNode } from '../schema'

export interface SqlRunContext {
  flowId: string
  flowName: string
  settings: FlowSettings
  nodeId: string
  data: NodeData
  triggerVersion?: number
  packageMember: boolean
  busy: boolean
}

export const sqlRunContext: InjectionKey<Readonly<Ref<SqlRunContext | undefined>>> = Symbol('SQL test')

export function sqlRunBlocker(context: SqlRunContext, sql: string, input: string) {
  const { data } = context
  if (context.packageMember) return 'Use the package test to run this node.'
  if (context.busy) return 'Wait for the canvas run to finish.'
  if (data.disabled || data.pinData) return 'Enable and unpin this node to execute SQL.'
  if (!isDatabaseNode(data.type)
    || !['query', 'execute'].includes(String(data.config.operation ?? 'query'))) return 'Select a Run SQL operation.'
  if (!data.config.credential) return 'Select a database credential to execute SQL.'
  if (!sql.trim()) return 'Enter a SQL statement.'
  try {
    const item: unknown = JSON.parse(input)
    if (item && typeof item === 'object' && !Array.isArray(item)) return ''
  } catch {
    // Report syntax errors and non-object input at the field.
  }
  return 'Test input must be one JSON object.'
}

/** A manual trigger supplies one item. Never run other canvas steps or error workflows. */
export function sqlRunRequest(context: SqlRunContext, sql: string, inputJson: string) {
  const { flowId, flowName, nodeId, data, settings, triggerVersion } = context
  const triggerNodeId = nodeId === 'sqlTestInput' ? 'sqlTestStart' : 'sqlTestInput'
  return {
    flowId, triggerNodeId, targetNodeId: nodeId, inputJson,
    draft: create(FlowSchema, {
      id: flowId, name: flowName,
      settings: {
        environment: settings.environment, timeoutMs: settings.timeoutMs,
        dataPolicy: settings.dataPolicy, maxConcurrentRuns: settings.maxConcurrentRuns,
      },
      nodes: [
        { id: triggerNodeId, type: 'trigger.start', behaviorVersion: triggerVersion, configJson: '{}' },
        {
          id: nodeId, type: data.type, behaviorVersion: data.behaviorVersion, name: data.name, x: 290,
          configJson: JSON.stringify({ ...data.config, sql }),
          settings: { timeoutMs: data.settings?.timeoutMs },
        },
      ],
      edges: [{ from: triggerNodeId, to: nodeId }],
    }),
  }
}
