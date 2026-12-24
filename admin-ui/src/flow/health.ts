import type { RouteLocationRaw } from 'vue-router'

import {
  FlowProblemKind,
  PublishedDependencyRelation as Relation,
  PublishedDependencyStatus as Dependency,
  PublishedTriggerStatus as Trigger,
  type FlowHealth,
  type FlowHealthActivity,
  type FlowProblem,
} from '@/gen/wormation/v1/flow_pb'

export const triggerLabels: Record<Trigger, string> = {
  [Trigger.UNSPECIFIED]: 'Unknown',
  [Trigger.READY]: 'Ready',
  [Trigger.ON_DEMAND]: 'On demand',
  [Trigger.INACTIVE]: 'Inactive',
  [Trigger.UNREGISTERED]: 'Not registered',
  [Trigger.AWAITING_POLL]: 'Awaiting first poll',
  [Trigger.POLLING]: 'Polling',
  [Trigger.OVERDUE]: 'Overdue',
  [Trigger.FAILED]: 'Poll failed',
  [Trigger.CONNECTING]: 'Connecting',
  [Trigger.DISCONNECTED]: 'Disconnected',
}

export const dependencyLabels: Record<Dependency, string> = {
  [Dependency.UNSPECIFIED]: 'Unknown',
  [Dependency.READY]: 'Ready',
  [Dependency.DYNAMIC]: 'Chosen at run time',
  [Dependency.INVALID]: 'Invalid target',
  [Dependency.MISSING]: 'Missing target',
  [Dependency.UNPUBLISHED]: 'Unpublished target',
  [Dependency.INACTIVE]: 'Inactive target',
  [Dependency.MISSING_TRIGGER]: 'Required trigger missing',
  [Dependency.ARCHIVED]: 'Archived target',
}

export const relationLabels: Record<Relation, string> = {
  [Relation.UNSPECIFIED]: 'Flow reference',
  [Relation.EXECUTE_FLOW]: 'Execute Flow',
  [Relation.AGENT_TOOL]: 'Agent tool',
  [Relation.ERROR_FLOW]: 'Error flow',
  [Relation.PACKAGE_ENTRY]: 'Package entry',
}

const triggerNames: Record<string, string> = {
  'trigger.start': 'Manual',
  'trigger.cron': 'Schedule',
  'trigger.webhook': 'Webhook',
  'trigger.subflow': 'Sub-flow',
  'trigger.error': 'Error flow',
  'trigger.githubIssues': 'GitHub Issues',
  'trigger.rss': 'RSS',
  'trigger.imap': 'IMAP',
  'trigger.mqtt': 'MQTT',
  'trigger.sse': 'SSE',
  'trigger.rabbitmq': 'RabbitMQ',
}

export function triggerName(nodeType: string): string {
  const name = nodeType.split('.').pop() ?? nodeType
  return triggerNames[nodeType] ?? name.charAt(0).toUpperCase() + name.slice(1)
}

export function sum(values: readonly number[] = []): number {
  return values.reduce((total, value) => total + value, 0)
}

export function activityText(activity: FlowHealthActivity | undefined): string {
  const failed = sum(activity?.failed)
  const total = failed + sum(activity?.succeeded)
  if (!total) return 'No executions in 24 h'
  return failed ? `${failed} of ${total} failed in 24 h` : `${total} succeeded in 24 h`
}

const relative = new Intl.RelativeTimeFormat('en', { numeric: 'auto' })

export function relativeTime(timestamp: string, now = Date.now()): string {
  const seconds = (Date.parse(timestamp) - now) / 1000
  const size = Math.abs(seconds)
  if (size < 60) return seconds > 0 ? 'in less than a minute' : 'just now'
  if (size < 3600) return relative.format(Math.trunc(seconds / 60), 'minute')
  if (size < 86400) return relative.format(Math.trunc(seconds / 3600), 'hour')
  return relative.format(Math.trunc(seconds / 86400), 'day')
}

const triggerProblems: Partial<Record<Trigger, string>> = {
  [Trigger.UNREGISTERED]: 'is not registered and cannot start the flow. Switch the flow off and on again.',
  [Trigger.OVERDUE]: 'did not run on time. Check that Wormation has a running server and worker.',
  [Trigger.FAILED]: 'could not read its source. Check the address and credential.',
  [Trigger.DISCONNECTED]: 'lost its connection. Check the address and credential.',
}

const targetProblems: Partial<Record<Dependency, string>> = {
  [Dependency.INVALID]: 'has no valid target. Select one in the node.',
  [Dependency.MISSING]: 'no longer exists. Select another target.',
  [Dependency.UNPUBLISHED]: 'is not published.',
  [Dependency.INACTIVE]: 'is switched off.',
  [Dependency.ARCHIVED]: 'is archived. Restore it or select another target.',
}

function dependencyText(problem: FlowProblem): string {
  const { relation, dependencyStatus: status, targetName } = problem
  const kind = relation === Relation.PACKAGE_ENTRY ? 'package entry' : 'flow'
  const text = status === Dependency.MISSING_TRIGGER
    ? `has no ${relation === Relation.ERROR_FLOW ? 'Error' : 'Sub-flow'} trigger.`
    : targetProblems[status] ?? 'cannot be used.'
  if (relation === Relation.ERROR_FLOW) {
    return `The error flow${targetName ? ` “${targetName}”` : ''} ${text} Failures are not handled.`
  }
  const node = problem.nodeName || problem.nodeId
  if (status === Dependency.INVALID) return `“${node}” ${text}`
  return `The ${kind}${targetName ? ` “${targetName}”` : ''} called by “${node}” ${text}`
}

/** One sentence that names the cause. The error message is shown separately. */
export function problemText(flow: FlowHealth, problem: FlowProblem): string {
  const node = problem.nodeName || problem.nodeId
  switch (problem.kind) {
    case FlowProblemKind.EXECUTIONS_FAILING: {
      const count = problem.failures === 1 ? 'The last execution'
        : problem.failures >= 20 ? 'At least the last 20 executions' : `The last ${problem.failures} executions`
      const older = problem.version && problem.version !== flow.version
        ? ` This was version ${problem.version}. Version ${flow.version} has not finished an execution yet.` : ''
      return `${count} failed${node ? `, most recently at “${node}”` : ''}.${older}`
    }
    case FlowProblemKind.EXECUTIONS_RECOVERED: {
      const failed = sum(flow.activity?.failed)
      return `${failed === 1 ? '1 execution' : `${failed} executions`} failed in 24 h${node ? `, most recently at “${node}”` : ''}. The latest execution succeeded.`
    }
    case FlowProblemKind.TRIGGER:
      return `${triggerName(problem.nodeType)} trigger${node ? ` “${node}”` : ''} ${triggerProblems[problem.triggerStatus] ?? 'has a problem.'}`
    case FlowProblemKind.DEPENDENCY:
      return dependencyText(problem)
    default:
      return 'Unknown problem.'
  }
}

/** The place where the problem can be examined or fixed. */
export function problemAction(flow: FlowHealth, problem: FlowProblem): { label: string; to: RouteLocationRaw } {
  if (problem.runId) {
    return { label: 'Open execution', to: { name: 'flow', params: { id: flow.id }, query: { run: problem.runId } } }
  }
  const fixTarget = [Dependency.UNPUBLISHED, Dependency.INACTIVE, Dependency.MISSING_TRIGGER].includes(problem.dependencyStatus)
  if (problem.targetId && fixTarget) {
    return { label: 'Open target flow', to: { name: 'flow', params: { id: problem.targetId } } }
  }
  if (problem.nodeId) {
    const label = problem.kind === FlowProblemKind.TRIGGER ? 'Open trigger' : 'Open node'
    return { label, to: { name: 'flow', params: { id: flow.id }, query: { focusNode: problem.nodeId } } }
  }
  return { label: 'Open flow', to: { name: 'flow', params: { id: flow.id } } }
}
