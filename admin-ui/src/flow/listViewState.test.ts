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
  const direct = { flat: false, browseSubfolders: false }
  const recursive = { flat: false, browseSubfolders: true }
  const root = create(FlowDirectoryFiltersSchema, { includeSubfolders: true, version: FlowVersionView.PUBLISHED, includeActivity: true })
  expect(directoryRequest(root, direct)).toMatchObject({ unfiled: true, includeSubfolders: false })
  expect(directoryRequest(root, recursive)).toMatchObject({ unfiled: false, includeSubfolders: true })
  expect(directoryRequest(root, { ...direct, flat: true }).unfiled).toBe(false)
  const folder = { ...root, folderId: id }
  expect(directoryRequest(folder, direct)).toMatchObject({ folderId: id, unfiled: false, includeSubfolders: false })
  expect(directoryRequest(folder, recursive)).toMatchObject({ folderId: id, unfiled: false, includeSubfolders: true })
  for (const criterion of [{ search: 'order' }, { tags: ['sale'] }, { active: false }, { activity: FlowActivityFilter.NEVER }]) {
    expect(directoryRequest({ ...root, ...criterion }, direct).unfiled).toBe(false)
    expect(directoryRequest({ ...root, ...criterion, includeSubfolders: false }, direct).unfiled).toBe(true)
    expect(directoryRequest({ ...folder, ...criterion }, direct).includeSubfolders).toBe(true)
    expect(directoryRequest({ ...folder, ...criterion, includeSubfolders: false }, direct).includeSubfolders).toBe(false)
  }
})

it('restores a saved folder and scope without the implicit root request filter', () => {
  for (const filters of [{ folderId: id, includeSubfolders: false }, { unfiled: true, includeSubfolders: true }, { includeSubfolders: true }]) {
    const state = create(FlowListStateSchema, { filters })
    const query = flowListQuery(state, false)
    expect(query.folder).toBe(filters.unfiled ? 'unfiled' : filters.folderId)
    expect(query.subfolders).toBe(filters.folderId ? 'no' : undefined)
  }
})

it('distinguishes explicit browsing choices from the search default in older views', () => {
  for (const location of [{}, { folderId: id }, { unfiled: true }]) {
    const filters = { ...location, includeSubfolders: true }
    const previous = create(FlowListStateSchema, { filters })
    expect(flowListQuery(previous, false).subfolders).toBeUndefined()
    for (const flat of [true, false]) {
      const recursive = create(FlowListStateSchema, { flat, filters, browseSubfolders: true })
      expect(flowListQuery(recursive, false).subfolders).toBe('yes')
      const direct = create(FlowListStateSchema, { flat, filters: { ...location, includeSubfolders: false } })
      expect(flowListQuery(direct, false).subfolders).toBe('no')
    }
  }
})
