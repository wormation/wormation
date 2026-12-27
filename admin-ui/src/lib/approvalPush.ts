// One opaque identifier per browser profile. Subscription secrets stay in
// the browser's push manager and are never copied to local storage.
const storageKey = 'wormation.approvalPush'
const accountKey = `${storageKey}.account`

export function pushDevice() {
  try { return localStorage.getItem(storageKey) ?? '' } catch { return '' }
}

export function pushProblem() {
  if (!window.isSecureContext) return 'Push requires HTTPS or localhost.'
  if (!('serviceWorker' in navigator) || !('PushManager' in window) || !('Notification' in window)) {
    if (/iPad|iPhone|iPod/.test(navigator.userAgent) || (navigator.platform === 'MacIntel' && navigator.maxTouchPoints > 1)) {
      return 'Use Add to Home Screen, then open Wormation from the Home Screen on a supported iPhone or iPad.'
    }
    return 'This browser does not support Web Push.'
  }
  if (Notification.permission === 'denied') return 'Notifications are blocked. Allow them in site settings and try again.'
  return ''
}

export async function currentSubscription() {
  if (!('serviceWorker' in navigator)) return
  const registration = await navigator.serviceWorker.getRegistration('/')
  return registration?.pushManager?.getSubscription()
}

export async function pushActive() {
  if (pushProblem() || Notification.permission !== 'granted') return false
  const subscription = await currentSubscription()
  return !!subscription && (!subscription.expirationTime || subscription.expirationTime > Date.now())
}

export async function reconcilePushAccount(user: string) {
  if (pushDevice() && localStorage.getItem(accountKey) !== user) await forgetPushDevice()
}

export async function subscribe(key: string, identity: string, signal: AbortSignal) {
  if (pushProblem()) throw new Error(pushProblem())
  if (await Notification.requestPermission() !== 'granted') throw new Error(pushProblem() || 'Permission was not granted. Push remains off.')
  const user = identity.split(':')[0]
  if (!user) throw new Error('Reload your profile and try again.')
  signal.throwIfAborted()
  await reconcilePushAccount(user)
  signal.throwIfAborted()
  if (pushDevice() && localStorage.getItem(accountKey) !== user) throw new Error('Clear site permissions and try again.')
  const deviceId = pushDevice() || crypto.randomUUID()
  localStorage.setItem(accountKey, user)
  localStorage.setItem(storageKey, deviceId)
  await navigator.serviceWorker.register('/approval-push.js')
  const registration = await navigator.serviceWorker.ready
  signal.throwIfAborted()
  const subscription = await registration.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: key })
  return { deviceId, subscription }
}

export async function forgetPushDevice() {
  try {
    const subscription = await currentSubscription()
    if (subscription && await subscription.unsubscribe() === false) return
    localStorage.removeItem(storageKey)
    localStorage.removeItem(accountKey)
  } catch {
    // The server binding has already been revoked. Keep the ID for cleanup.
  }
}
