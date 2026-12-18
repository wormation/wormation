import type { Transport } from '@connectrpc/connect'
import { createGrpcWebTransport } from '@connectrpc/connect-web'

/** Fixture clients preserve node behavior versions just like the editor. */
export function createTestTransport(baseUrl: string): Transport {
  return createGrpcWebTransport({
    baseUrl,
    interceptors: [(next) => (request) => {
      request.header.set('x-wormation-node-versions', '1')
      return next(request)
    }],
  })
}
