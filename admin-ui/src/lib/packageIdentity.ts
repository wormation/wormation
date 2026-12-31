/** A stable chart color per package, so it looks the same in lists, details and links. */
export function packageColor(packageName: string): string {
  // FNV-1a, folded so that names with a shared prefix or suffix still differ.
  let hash = 0x811c9dc5
  for (const character of packageName) hash = Math.imul(hash ^ (character.codePointAt(0) ?? 0), 0x01000193)
  return `var(--chart-${((hash ^ (hash >>> 15)) >>> 0) % 10 + 1})`
}
