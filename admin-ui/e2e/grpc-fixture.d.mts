export const port: number
export function serve(tls?: { cert: Buffer; key: Buffer }): {
  state: { calls: { message: Buffer; authorization?: string }[]; reflection: boolean }
  close: () => void
}
