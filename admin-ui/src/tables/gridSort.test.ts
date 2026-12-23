import { create } from '@bufbuild/protobuf'
import { describe, expect, it } from 'vitest'

import { InternalColumnKind as Kind, InternalColumnSchema } from '@/gen/wormation/v1/table_pb'
import { cycleSort, Direction, isSortable, sameSort, sortLevel } from './gridSort'

describe('grid sort', () => {
  it('cycles one column and replaces other levels', () => {
    const up = cycleSort([], 'a')
    expect(up).toEqual([sortLevel('a')])
    const down = cycleSort(up, 'a')
    expect(down).toEqual([sortLevel('a', Direction.DESCENDING)])
    expect(cycleSort(down, 'a')).toEqual([])
    expect(cycleSort(down, 'b')).toEqual([sortLevel('b')])
    expect(cycleSort([sortLevel('a'), sortLevel('b')], 'a')).toEqual([sortLevel('a')])
  })
  it('compares levels in order', () => {
    const levels = [sortLevel('a'), sortLevel('b', Direction.DESCENDING)]
    expect(sameSort(levels, [...levels])).toBe(true)
    expect(sameSort(levels, [...levels].reverse())).toBe(false)
    expect(sameSort(levels, levels.slice(0, 1))).toBe(false)
  })
  it('excludes types without a useful order', () => {
    const sortable = (kind: Kind) => isSortable(create(InternalColumnSchema, { spec: { kind } }))
    for (const kind of [Kind.JSON, Kind.TAGS, Kind.MULTI_SELECT, Kind.COLOR, Kind.LINK]) expect(sortable(kind)).toBe(false)
    for (const kind of [Kind.TEXT, Kind.SINGLE_SELECT, Kind.BOOLEAN, Kind.UUID]) expect(sortable(kind)).toBe(true)
  })
})
