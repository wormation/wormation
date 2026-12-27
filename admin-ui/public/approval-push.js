// Only handle Web Push. All pages and API calls keep their normal network path.
const uuid = /^[\da-f]{8}-(?:[\da-f]{4}-){3}[\da-f]{12}$/i
function destination(message) {
  if (message?.test === true) return '/profile#notifications'
  if (typeof message?.run === 'string' && uuid.test(message.run)
    && typeof message.approval === 'string' && uuid.test(message.approval)) {
    return `/approvals?run=${message.run}&request=${message.approval}`
  }
  return '/approvals'
}

self.addEventListener('push', event => {
  let message
  try { message = event.data?.json() } catch { /* Show a generic notice. */ }
  event.waitUntil(self.registration.showNotification('Wormation', {
    body: message?.test === true ? 'Test notification received.'
      : message?.reminder === true ? 'An approval deadline is approaching.' : 'An approval needs your review.',
    icon: '/icon-192.png',
    data: message,
    tag: destination(message),
  }))
})

self.addEventListener('notificationclick', event => {
  event.notification.close()
  const url = new URL(destination(event.notification.data), self.location.origin).href
  event.waitUntil(self.clients.matchAll({ type: 'window', includeUncontrolled: true }).then(windows => {
    const match = windows.find(client => client.url === url)
    return match ? match.focus() : self.clients.openWindow(url)
  }))
})
