// A small SOAP service for smoke flow 71 and soap.spec.ts. Run it with Node to use it by hand.
import { createServer } from 'node:http'
import { argv } from 'node:process'
import { pathToFileURL } from 'node:url'

export const port = 18482
const versions = { '1.1': 'http://schemas.xmlsoap.org/soap/envelope/', '1.2': 'http://www.w3.org/2003/05/soap-envelope' }

/** `/orders` returns an order, or a fault with HTTP 200 for the ID `missing`. `/secure` needs a UsernameToken. */
export function serve() {
  const calls = []
  const server = createServer((request, response) => {
    let text = ''
    request.setEncoding('utf8').on('data', chunk => { text += chunk }).on('end', () => {
      calls.push(text)
      const version = text.includes(versions['1.2']) ? '1.2' : '1.1'
      const reply = (status, body) => response
        .writeHead(status, { 'Content-Type': version === '1.1' ? 'text/xml; charset=utf-8' : 'application/soap+xml; charset=utf-8' })
        .end(`<?xml version="1.0"?><s:Envelope xmlns:s="${versions[version]}" xmlns:o="urn:orders"><s:Body>${body}</s:Body></s:Envelope>`)
      const fault = (status, reason) => reply(status, version === '1.1'
        ? `<s:Fault><faultcode>s:Client</faultcode><faultstring>${reason}</faultstring></s:Fault>`
        : `<s:Fault><s:Code><s:Value>s:Sender</s:Value></s:Code><s:Reason><s:Text xml:lang="en">${reason}</s:Text></s:Reason></s:Fault>`)
      const id = /<o:id>([^<]*)<\/o:id>/.exec(text)?.[1]
      const secure = request.url === '/secure'
      if (secure && !(text.includes('>fixture</wsse:Username>') && text.includes('>fixture-password</wsse:Password>'))) return fault(500, 'not authorized')
      if (!id || id === 'missing') return fault(200, 'no such order')
      reply(200, `<o:Order><o:id>${id}</o:id><o:status>${secure ? 'confirmed' : 'ready'}</o:status></o:Order>`)
    })
  }).listen(port, '127.0.0.1')
  return { calls, close: () => { server.closeAllConnections(); server.close() } }
}

if (argv[1] && import.meta.url === pathToFileURL(argv[1]).href) {
  serve()
  console.log(`SOAP fixture on http://127.0.0.1:${port}`)
}
