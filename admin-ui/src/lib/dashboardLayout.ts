import type { DashboardPanel } from './dashboards'

export type PanelDrop =
  | { kind: 'row'; index: number }
  | { kind: 'beside'; index: number; side: 'left' | 'right'; row: number[] }

export function aloneOnRow(panels: DashboardPanel[], index: number): boolean {
  const id = panels[index]?.row_id
  return !!id && panels[index - 1]?.row_id !== id && panels[index + 1]?.row_id !== id
}

// Indices refer to the layout at drag start. Remove the source only after
// choosing the insertion boundary and the destination row.
export function dropPanel(panels: DashboardPanel[], from: number, drop: PanelDrop): void {
  const moved = panels[from]
  if (!moved || drop.index < 0 || drop.index > panels.length) return
  let at = drop.index
  if (drop.kind === 'row') {
    moved.row_id = crypto.randomUUID()
  } else {
    const target = panels[drop.index]
    if (!target || target === moved) return
    if (drop.side === 'right') at++
    const neighbors = drop.row.filter(i => i !== from)
    const used = neighbors.reduce((sum, i) => i <= drop.index ? sum + (panels[i]?.width ?? 0) : sum, 0)
    if (used + moved.width > 12 && target.width + moved.width <= 12) {
      // Move the pair together rather than stranding one across a wrap.
      target.row_id = crypto.randomUUID()
      moved.row_id = target.row_id
    } else if (target.row_id) {
      moved.row_id = target.row_id
    } else if (from < (drop.row[0] ?? 0) ||
      (drop.side === 'left' && drop.index > 0 && drop.index === drop.row[0] && moved.width < target.width)) {
      // Removing an earlier panel or inserting a narrower one at a wrap can
      // pull the new neighbor into the preceding row.
      const id = crypto.randomUUID()
      for (const i of neighbors) {
        const panel = panels[i]
        if (panel) panel.row_id = id
      }
      moved.row_id = id
    } else {
      delete moved.row_id
    }
  }
  panels.splice(from, 1)
  panels.splice(from < at ? at - 1 : at, 0, moved)
}
