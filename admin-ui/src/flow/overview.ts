export type Tone = 'danger' | 'warning' | 'success' | 'neutral'

export const toneColors: Record<Tone, string> = {
  danger: 'text-destructive',
  warning: 'text-warning',
  success: 'text-success',
  neutral: 'text-muted-foreground',
}
