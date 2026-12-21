import { create } from '@bufbuild/protobuf'
import { expect, it } from 'vitest'

import { FlowActivityFilter, FlowDirectoryFiltersSchema, FlowListStateSchema, FlowVersionView } from '@/gen/wormation/v1/flow_pb'
import { directoryRequest, flowListQuery, folderSelection } from './listViewState'

const id = 'a1000000-0000-0000-0000-000000000000'

it('distinguishes root, unfiled, named and malformed locations', () => {
  expect(folderSelection(undefined).kind).toBe('root')
  expect(folderSelection('unfiled').kind).toBe('unfiled')
  expect(folderSelection(id.toUpperCase())).toEqual({ kind: 'folder', id })
  for (const value of [null, '', [id, id], 'Sales/Europe']) expect(folderSelection(value).kind).toBe('invalid')
})

it('keeps display options separate from recursive criteria', () => {
  const root = create(FlowDirectoryFiltersSchema, { includeSubfolders: true, version: FlowVersionView.PUBLISHED, includeActivity: true })
  expect(directoryRequest(root, false)).toMatchObject({ unfiled: true, includeSubfolders: false })
  expect(directoryRequest(root, true).unfiled).toBe(false)
  const folder = { ...root, folderId: id }
  expect(directoryRequest(folder, false)).toMatchObject({ folderId: id, unfiled: false, includeSubfolders: false })
  for (const criterion of [{ search: 'order' }, { tags: ['sale'] }, { active: false }, { activity: FlowActivityFilter.NEVER }]) {
    expect(directoryRequest({ ...root, ...criterion }, false).unfiled).toBe(false)
    expect(directoryRequest({ ...folder, ...criterion }, false).includeSubfolders).toBe(true)
    expect(directoryRequest({ ...folder, ...criterion, includeSubfolders: false }, false).includeSubfolders).toBe(false)
  }
})

it('restores a saved folder and scope without the implicit root request filter', () => {
  for (const filters of [{ folderId: id, includeSubfolders: false }, { unfiled: true }, {}]) {
    const state = create(FlowListStateSchema, { filters })
    const query = flowListQuery(state, false)
    expect(query.folder).toBe(filters.unfiled ? 'unfiled' : filters.folderId)
    expect(query.subfolders).toBe(filters.folderId ? 'no' : undefined)
  }
})
