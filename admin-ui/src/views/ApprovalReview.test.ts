import { create } from '@bufbuild/protobuf'
import { Code, ConnectError } from '@connectrpc/connect'
import { enableAutoUnmount, flushPromises, mount, RouterLinkStub } from '@vue/test-utils'
import { afterEach, expect, it, vi } from 'vitest'
import { runClient } from '@/api/client'
import {
  ApprovalStatus, GetApprovalReviewResponseSchema, ListApprovalsResponseSchema, RunApprovalSchema,
  type RunApproval,
} from '@/gen/wormation/v1/run_pb'
import ApprovalReview from './ApprovalReview.vue'

vi.mock('@/api/client', () => ({
  errorMessage: String,
  runClient: { getApprovalReview: vi.fn(), listApprovals: vi.fn(), submitApprovalDecision: vi.fn(), decideApproval: vi.fn() },
}))
enableAutoUnmount(afterEach)
afterEach(() => vi.resetAllMocks())

const load = vi.mocked(runClient.getApprovalReview)
const assignment = create(RunApprovalSchema, {
  id: 'one', runId: 'purchase', mode: 'trigger', prompt: 'Review PR-1044', status: ApprovalStatus.PENDING,
  behaviorVersion: 2, flowVersion: 7n, publishedVersion: 6n,
})
function detail(approval: RunApproval = assignment) {
  return create(GetApprovalReviewResponseSchema, {
    approval, description: '<a>Customer 000742</a>', previewError: 'Snapshot missing',
    outcomes: [
      { key: 'approved', label: 'Approve', fields: [{ key: 'reason', label: 'Reason', kind: 'text' }] },
      { key: 'timeout', label: 'Timeout' },
    ],
  })
}
async function show(initial: RunApproval = assignment) {
  const view = mount(ApprovalReview, {
    props: { initial, offset: 30, filtered: true },
    global: { stubs: { RouterLink: RouterLinkStub } },
  })
  await flushPromises()
  return view
}

it('uses the recorded revision through rollback and warns about an unavailable preview', async () => {
  load.mockResolvedValue(detail())
  const view = await show()
  expect(view.text()).toContain('This request follows v7. New requests use v6.')
  expect(view.text()).toContain('<a>Customer 000742</a>')
  expect(view.html()).toContain('&lt;a&gt;')
  expect(view.text()).toContain('Snapshot missing')
  expect(view.text()).not.toContain('No connected step')
  expect(view.findAll('input[type=radio]')).toHaveLength(1)
  await view.get('input[type=radio]').setValue()
  await view.get('#answer-reason').setValue('private')
  load.mockResolvedValueOnce(detail({ ...assignment, status: ApprovalStatus.TIMEOUT }))
  await view.get('form').trigger('submit')
  await flushPromises()
  expect(view.text()).toContain('Timed out')
  expect(view.find('input').exists()).toBe(false)
  expect(runClient.submitApprovalDecision).not.toHaveBeenCalled()
})

it('clears inaccessible context and never downgrades a v2 review to a legacy decision', async () => {
  load.mockResolvedValueOnce(detail()).mockRejectedValueOnce(new ConnectError('Denied', Code.PermissionDenied))
  const view = await show()
  await view.get('input[type=radio]').setValue()
  await view.get('form').trigger('submit')
  await flushPromises()
  expect(view.emitted('unavailable')).toHaveLength(1)
  expect(view.text()).not.toContain('000742')
  load.mockRejectedValueOnce(new ConnectError('Unavailable', Code.Unimplemented))
  const unavailable = await show()
  expect(unavailable.get('[role=alert]').text()).toContain('Unavailable')
  expect(runClient.listApprovals).not.toHaveBeenCalled()
  expect(runClient.decideApproval).not.toHaveBeenCalled()
})

it('blocks a submission above 8 KiB before confirmation and clears the answers on cancel', async () => {
  const review = create(GetApprovalReviewResponseSchema, {
    approval: assignment,
    outcomes: [{ key: 'approved', label: 'Approve', fields: Array.from({ length: 4 }, (_, i) =>
      ({ key: `note_${i}`, label: `Note ${i}`, kind: 'longText' })) }],
  })
  load.mockResolvedValue(review)
  const view = await show()
  await view.get('input[type=radio]').setValue()
  for (const field of view.findAll('textarea')) await field.setValue('é'.repeat(1024))
  await view.get('form').trigger('submit')
  expect(view.get('[role=alert]').text()).toContain('8 KiB')
  expect(load).toHaveBeenCalledTimes(1)
  await view.get('button[type=button]').trigger('click')
  await view.get('input[type=radio]').setValue()
  expect(view.findAll('textarea').map(t => t.element.value)).toEqual(['', '', '', ''])
  expect(view.find('[role=alert]').exists()).toBe(false)
})

it('refreshes a legacy assignment on its original page when the review RPC is missing', async () => {
  const legacy = create(RunApprovalSchema, { id: 'old', runId: 'manual', status: ApprovalStatus.PENDING })
  load.mockRejectedValueOnce(new ConnectError('Unavailable', Code.Unimplemented))
  vi.mocked(runClient.listApprovals).mockResolvedValueOnce(create(ListApprovalsResponseSchema, { approvals: [legacy] }))
  const view = await show(legacy)
  expect(runClient.listApprovals).toHaveBeenCalledWith({ runId: 'manual', offset: 30 }, expect.anything())
  expect(view.text()).toContain('Request revision unknown. Publication unknown.')
  expect(view.findAll('input[type=radio]')).toHaveLength(2)
})

it.each([
  [7n, 7n, false, 'This is the published version.'],
  [0n, undefined, true, 'Manual run. Unsaved draft. No published version.'],
  [0n, 3n, false, 'Manual run. Request revision unknown. New requests use v3.'],
] as const)('reports manual revision %s with publication %s', async (flowVersion, publishedVersion, unsavedDraft, expected) => {
  const manual = { ...assignment, mode: 'manual', flowVersion, publishedVersion, unsavedDraft }
  load.mockResolvedValueOnce(detail(manual))
  expect((await show(manual)).text()).toContain(expected)
})

it('leads a closed review with its result and folds away the other outcomes', async () => {
  const closed = create(RunApprovalSchema, {
    ...assignment, status: ApprovalStatus.CUSTOM, outcome: 'informal', decidedBy: 'user-1', decidedAt: '2026-12-31T12:32:26Z',
  })
  load.mockResolvedValue(create(GetApprovalReviewResponseSchema, {
    approval: closed, itemCount: 1,
    details: [{ label: 'Subject', value: 'Fan shop' }, { label: 'Text', value: 'Hi,\n\nis the shop open?\n\n' }],
    outcomes: [
      { key: 'rejected', label: 'Reject', destinations: [{ nodeId: 'n1', name: 'Archive' }] },
      { key: 'informal', label: 'Approved - informal', destinations: [{ nodeId: 'n2', name: 'Draft' }] },
      { key: 'timeout', label: 'Timeout', destinations: [{ nodeId: 'n3', name: 'Archive' }] },
    ],
  }))
  const view = await show(closed)
  expect(view.get('[role=status]').text()).toBe('Approved - informal')
  expect(view.text()).toContain('by another reviewer')
  expect(view.text()).not.toContain('user-1')
  expect(view.text()).toContain('Approved - informal → Draft')
  // Two steps share a name, so their IDs tell them apart.
  expect(view.get('details').text()).toContain('Archive (n1)')
  expect(view.get('details').text()).toContain('Archive (n3)')
  expect(view.text()).not.toContain('The details show the first one')
  expect(view.find('form').exists()).toBe(false)
  await view.setProps({ userId: 'user-1' })
  expect(view.text()).toContain('by you')
})
