const decimal = new Intl.NumberFormat(undefined, { maximumFractionDigits: 1 })

export function formatBytes(bytes: bigint): string {
  let value = Number(bytes)
  let unit = 'B'
  for (const largerUnit of ['KiB', 'MiB', 'GiB', 'TiB', 'PiB', 'EiB']) {
    if (value < 1024) break
    value /= 1024
    unit = largerUnit
  }
  return `${decimal.format(value)} ${unit}`
}
