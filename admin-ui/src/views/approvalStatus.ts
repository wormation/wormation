import { Ban, CircleCheck, CircleHelp, CirclePause, CircleX, TimerOff } from '@lucide/vue'
import type { Component } from 'vue'

import { ApprovalStatus, type RunApproval } from '@/gen/wormation/v1/run_pb'

const styles: Record<ApprovalStatus, { label: string; icon: Component; badge: string; color: string }> = {
  [ApprovalStatus.UNSPECIFIED]: { label: 'Unknown', icon: CircleHelp, badge: 'bg-muted text-muted-foreground', color: 'text-muted-foreground' },
  [ApprovalStatus.PENDING]: { label: 'Awaiting decision', icon: CirclePause, badge: 'bg-warning/20 text-foreground', color: 'text-warning' },
  [ApprovalStatus.APPROVED]: { label: 'Approved', icon: CircleCheck, badge: 'bg-success/15 text-success', color: 'text-success' },
  [ApprovalStatus.REJECTED]: { label: 'Rejected', icon: CircleX, badge: 'bg-destructive/15 text-destructive', color: 'text-destructive' },
  [ApprovalStatus.TIMEOUT]: { label: 'Timed out', icon: TimerOff, badge: 'bg-muted text-muted-foreground', color: 'text-muted-foreground' },
  [ApprovalStatus.CLOSED]: { label: 'Run closed', icon: Ban, badge: 'bg-muted text-muted-foreground', color: 'text-muted-foreground' },
  [ApprovalStatus.CUSTOM]: { label: 'Decided', icon: CircleCheck, badge: 'bg-info/15 text-info', color: 'text-info' },
}

export function approvalStatus(row: RunApproval) {
  return styles[row.status] ?? styles[ApprovalStatus.UNSPECIFIED]
}

/** Key of the outcome a closed request took. Empty while pending or if its run closed first. */
export function takenOutcome(row: RunApproval) {
  switch (row.status) {
    case ApprovalStatus.APPROVED: return 'approved'
    case ApprovalStatus.REJECTED: return 'rejected'
    case ApprovalStatus.TIMEOUT: return 'timeout'
    case ApprovalStatus.CUSTOM: return row.outcome
    default: return ''
  }
}

/** Long or multi-line values need the full width instead of a table cell. */
export function isLongText(value: string) {
  const text = value.trim()
  return text.length > 160 || text.includes('\n')
}

const dateTime = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'short' })
const time = new Intl.DateTimeFormat(undefined, { timeStyle: 'short' })
function format(formatter: Intl.DateTimeFormat, rfc3339: string) {
  const date = new Date(rfc3339)
  return Number.isFinite(date.getTime()) ? formatter.format(date) : ''
}
export const shortDateTime = (rfc3339: string) => format(dateTime, rfc3339)
export const shortTime = (rfc3339: string) => format(time, rfc3339)
