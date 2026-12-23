import { create, equals } from '@bufbuild/protobuf'

import {
  InternalRowSortSchema, InternalSortDirection as Direction, type InternalColumn, type InternalRowSort,
} from '@/gen/wormation/v1/table_pb'
import { isCollection, Kind } from '@/tables/values'

export { Direction }
export const SORT_LIMIT = 3

export function isSortable(column: InternalColumn) {
  const kind = column.spec?.kind
  return kind !== undefined && !isCollection(kind) && ![Kind.UNSPECIFIED, Kind.JSON, Kind.COLOR, Kind.LINK].includes(kind)
}

export function sortLevel(columnId: string, direction = Direction.ASCENDING): InternalRowSort {
  return create(InternalRowSortSchema, { columnId, direction })
}

/** Ascending, then descending, then no sort. Replaces any other column. */
export function cycleSort(sort: InternalRowSort[], columnId: string): InternalRowSort[] {
  const direction = sort.length === 1 && sort[0]?.columnId === columnId ? sort[0].direction : Direction.UNSPECIFIED
  if (direction === Direction.DESCENDING) return []
  return [sortLevel(columnId, direction === Direction.ASCENDING ? Direction.DESCENDING : Direction.ASCENDING)]
}

export function sameSort(left: InternalRowSort[], right: InternalRowSort[]) {
  return left.length === right.length
    && left.every((level, index) => !!right[index] && equals(InternalRowSortSchema, level, right[index]))
}
