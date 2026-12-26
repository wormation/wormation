import { reactive } from 'vue'

export type ConfirmOptions = {
  title: string
  message: string
  confirmLabel?: string
  cancelLabel?: string
  destructive?: boolean
}

type Choice = boolean | 'alternate'
type Pending = ConfirmOptions & { open: boolean; alternateLabel?: string; resolve?: (choice: Choice) => void }

/** Shared state rendered by <ConfirmHost/> in App.vue. */
export const confirmState = reactive<Pending>({ open: false, title: '', message: '' })

/** Asks the user to confirm; resolves to true when confirmed. */
export function useConfirm() {
  const choose = useConfirmChoice()
  return async (options: ConfirmOptions) => (await choose(options)) === true
}

export function useConfirmChoice() {
  return (options: ConfirmOptions & { alternateLabel?: string }) =>
    new Promise<Choice>((resolve) => {
      confirmState.resolve?.(false)
      Object.assign(confirmState, {
        confirmLabel: undefined, cancelLabel: undefined, alternateLabel: undefined, destructive: false,
      }, options, { open: true, resolve })
    })
}

export function settleConfirm(ok: Choice) {
  confirmState.open = false
  confirmState.resolve?.(ok)
  confirmState.resolve = undefined
}
