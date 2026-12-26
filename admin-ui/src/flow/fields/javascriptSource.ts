export const MAX_SOURCE_BYTES = 64 * 1024
const encoder = new TextEncoder()
export const sourceBytes = (source: string) => encoder.encode(source).length
