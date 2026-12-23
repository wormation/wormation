// A small event stream on loopback for smoke flow 72 and the browser test.
// It sends one order per second, remembers past events and ends each connection after five.
import { createServer } from 'node:http'
import { argv } from 'node:process'
import { pathToFileURL } from 'node:url'

export const port = 18483

export function serve() {
  const requests = []
  const server = createServer((request, response) => {
    let id = Number(request.headers['last-event-id'] ?? 0)
    requests.push(id)
    response.writeHead(200, { 'Content-Type': 'text/event-stream' })
    response.write(': connected\n\n')
    let left = 5
    const timer = setInterval(() => {
      id += 1
      response.write(`id: ${id}\nevent: ${id % 2 ? 'created' : 'updated'}\ndata: {"order":${id}}\n\n`)
      left -= 1
      if (!left) response.end()
    }, 1000)
    response.on('close', () => clearInterval(timer))
  }).listen(port, '127.0.0.1')
  return { requests, close: () => { server.closeAllConnections(); server.close() } }
}

if (argv[1] && import.meta.url === pathToFileURL(argv[1]).href) {
  serve()
  console.log(`SSE fixture on http://127.0.0.1:${port}`)
}
