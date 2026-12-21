import { DataPolicy } from '@/gen/wormation/v1/flow_pb'

// `label` names a policy on its own, as in run history. `choice` completes “Keep node data for”.
export const dataPolicies = [
  { policy: DataPolicy.UNSPECIFIED, label: 'Use tenant default', choice: 'Tenant default', detail: 'Follow the policy configured for this tenant.' },
  { policy: DataPolicy.FULL, label: 'Keep all data', choice: 'All runs', detail: 'Keep node data from successful and unsuccessful runs.' },
  { policy: DataPolicy.ON_ERROR, label: 'Keep data on error', choice: 'Failed or cancelled runs', detail: 'Discard node data after a successful run. Keep it for failed or cancelled runs.' },
  { policy: DataPolicy.NONE, label: 'Discard after every run', choice: 'No runs', detail: 'Keep status and item counts. Discard node data when the run finishes.' },
]

export function dataPolicyLabel(policy: DataPolicy): string | undefined {
  return dataPolicies.find((item) => item.policy === policy)?.label
}
