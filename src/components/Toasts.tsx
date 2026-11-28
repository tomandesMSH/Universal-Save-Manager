import { useCallback, useState } from 'react'

export type ToastKind = 'info' | 'error'
export type Toast = { id: number; text: string; kind: ToastKind }
export type PushToast = (text: string, kind?: ToastKind) => void

let next = 1

export function useToasts() {
  const [items, setItems] = useState<Toast[]>([])
  const push = useCallback<PushToast>((text, kind = 'info') => {
    const id = next++
    setItems((t) => [...t, { id, text, kind }])
    setTimeout(() => setItems((t) => t.filter((x) => x.id !== id)), kind === 'error' ? 9000 : 3500)
  }, [])
  return { items, push }
}

export function Toasts({ items }: { items: Toast[] }) {
  return (
    <div className="toasts" aria-live="polite">
      {items.map((t) => (
        <div key={t.id} className={`toast ${t.kind}`}>
          {t.text}
        </div>
      ))}
    </div>
  )
}
