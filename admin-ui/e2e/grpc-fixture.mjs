// A small gRPC server for smoke flow 67 and grpc.spec.ts. Run it with Node to use it by hand.
import { createSecureServer, createServer } from 'node:http2'
import { argv } from 'node:process'
import { pathToFileURL } from 'node:url'

export const port = 18477
// The compiled orders.proto as a FileDescriptorSet.
const definition = Buffer.from('CqwBCgxvcmRlcnMucHJvdG8SB3Nob3AudjEiLwoFT3JkZXISDgoCaWQYASABKANSAmlkEhYKBnN0YXR1cxgCIAEoCVIGc3RhdHVzMloKBk9yZGVycxIlCgNHZXQSDi5zaG9wLnYxLk9yZGVyGg4uc2hvcC52MS5PcmRlchIpCgVXYXRjaBIOLnNob3AudjEuT3JkZXIaDi5zaG9wLnYxLk9yZGVyMAFiBnByb3RvMw==', 'base64')

const field = (number, bytes) => Buffer.concat([Buffer.from([number << 3 | 2]), varint(bytes.length), bytes])
function varint(value) {
  const bytes = []
  for (; value > 127; value >>= 7) bytes.push(value & 127 | 128)
  return Buffer.from([...bytes, value])
}
function frame(message) {
  const head = Buffer.alloc(5)
  head.writeUInt32BE(message.length, 1)
  return Buffer.concat([head, message])
}

/** Serves `shop.v1.Orders/Get`, which returns the order as ready, and reflection while `reflection` is set. */
export function serve(tls) {
  const state = { calls: [], reflection: true }
  const server = tls ? createSecureServer(tls) : createServer()
  const sessions = new Set()
  server.on('session', session => sessions.add(session.on('close', () => sessions.delete(session))))
  server.on('stream', (stream, headers) => {
    const path = headers[':path']
    const chunks = []
    const reply = (message, status = '0') => {
      stream.respond({ ':status': 200, 'content-type': 'application/grpc' }, { waitForTrailers: true })
      stream.on('wantTrailers', () => stream.sendTrailers({ 'grpc-status': status }))
      stream.end(message && frame(message))
    }
    stream.on('error', () => {})
    stream.on('data', chunk => chunks.push(chunk))
    stream.on('end', () => {
      const message = Buffer.concat(chunks).subarray(5)
      if (path === '/shop.v1.Orders/Get') {
        state.calls.push({ message, authorization: headers.authorization, note: headers['x-note'] })
        return reply(Buffer.concat([message, field(2, Buffer.from('ready'))]))
      }
      if (path === '/grpc.reflection.v1.ServerReflection/ServerReflectionInfo' && state.reflection) {
        const [question] = message.subarray(message[0] === 0x0a ? 2 + message[1] : 0)
        const services = field(6, field(1, field(1, Buffer.from('shop.v1.Orders'))))
        return reply(question >> 3 === 7 ? services : field(4, definition))
      }
      stream.respond({ ':status': 200, 'content-type': 'application/grpc', 'grpc-status': '12' }, { endStream: true })
    })
  })
  server.listen(port, '127.0.0.1')
  return { state, close: () => { sessions.forEach(session => session.destroy()); server.close() } }
}

if (argv[1] && import.meta.url === pathToFileURL(argv[1]).href) {
  serve()
  console.log(`gRPC fixture on http://127.0.0.1:${port}`)
}
