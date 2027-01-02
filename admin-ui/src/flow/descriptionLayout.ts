import { absolute, GROUP, ownsBody, type Tile } from './frames'

type Box = { x: number; y: number; width: number; height: number }
export type Attachment = Box & { line: { x1: number; y1: number; x2: number; y2: number } }

function overlap(a: Box, b: Box) {
  const width = Math.min(a.x + a.width, b.x + b.width) - Math.max(a.x, b.x)
  const height = Math.min(a.y + a.height, b.y + b.height) - Math.max(a.y, b.y)
  return Math.max(0, width) * Math.max(0, height)
}

/** Score candidates in flow coordinates, then render relative to the owning tile. */
export function descriptionLayout(nodes: Map<string, Tile>) {
  const result = new Map<string, Attachment>()
  const attached = [...nodes.values()].filter(n => !n.hidden && n.data.description?.display === 'sticky' && n.data.description.text.trim())
  if (!attached.length) return result
  const boxes = new Map<string, Box>()
  for (const n of nodes.values()) {
    if (!n.hidden) boxes.set(n.id, {
      ...absolute(n, nodes),
      width: n.measured?.width ?? n.width ?? 108,
      height: n.measured?.height ?? n.height ?? 148,
    })
  }
  const placed: Box[] = []
  const width = 216
  const height = 112
  const gap = 40
  for (const node of attached) {
    const owner = boxes.get(node.id)
    if (!owner) continue
    const frame = node.data.type === GROUP || ownsBody(node.data.type)
    const cx = owner.width / 2
    const cy = frame ? 27 : owner.height / 2
    const candidates = [
      { x: cx - width / 2, y: -gap - height, line: { x1: cx, y1: 0, x2: cx, y2: -gap } },
      { x: owner.width + gap, y: cy - height / 2, line: { x1: owner.width, y1: cy, x2: owner.width + gap, y2: cy } },
      { x: -gap - width, y: cy - height / 2, line: { x1: 0, y1: cy, x2: -gap, y2: cy } },
    ]
    if (!frame) candidates.push({
      x: cx - width / 2, y: owner.height + gap,
      line: { x1: cx, y1: owner.height, x2: cx, y2: owner.height + gap },
    })
    let best = Infinity
    for (const candidate of candidates) {
      const box = { x: owner.x + candidate.x, y: owner.y + candidate.y, width, height }
      let score = 0
      for (const [id, other] of boxes) {
        // The frame interior can contain a card, but the header must remain usable.
        score += overlap(box, id === node.parentId ? { ...other, height: 54 } : other)
        if (score >= best) break
      }
      for (const other of placed) score += overlap(box, other)
      if (score < best) {
        result.set(node.id, { ...candidate, width, height })
        best = score
      }
      if (!score) break
    }
    const chosen = result.get(node.id)
    if (chosen) placed.push({ x: owner.x + chosen.x, y: owner.y + chosen.y, width, height })
  }
  return result
}
