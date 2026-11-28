import { readText, writeText } from '@tauri-apps/plugin-clipboard-manager'
import { createContext, useCallback, useContext, useEffect, useLayoutEffect, useRef, useState } from 'react'
import type { ReactNode } from 'react'

export type MenuItem =
  | { label: string; onSelect: () => void; danger?: boolean; disabled?: boolean }
  | 'separator'

type OpenMenu = (e: React.MouseEvent, items: MenuItem[]) => void

const Ctx = createContext<OpenMenu>(() => {})

/** `onContextMenu={(e) => openMenu(e, [...])}` shows the app's own menu. */
export const useContextMenu = () => useContext(Ctx)

type TextField = HTMLInputElement | HTMLTextAreaElement

function textField(t: EventTarget | null): TextField | null {
  if (!(t instanceof HTMLElement)) return null
  const el = t.closest('input, textarea')
  if (el instanceof HTMLTextAreaElement) return el
  if (el instanceof HTMLInputElement && ['text', 'search', ''].includes(el.type)) return el
  return null
}

/** Cut / copy / paste for a text field, without the browser's extras. */
function editItems(el: TextField): MenuItem[] {
  const ro = el.readOnly || el.disabled
  const hasSel = (el.selectionStart ?? 0) !== (el.selectionEnd ?? 0)
  const run = (cmd: string, arg?: string) => {
    el.focus()
    document.execCommand(cmd, false, arg)
  }
  return [
    { label: 'Undo', onSelect: () => run('undo'), disabled: ro },
    'separator',
    { label: 'Cut', onSelect: () => run('cut'), disabled: ro || !hasSel },
    { label: 'Copy', onSelect: () => run('copy'), disabled: !hasSel },
    {
      label: 'Paste',
      disabled: ro,
      // insertText goes through the normal input event, so React sees it
      onSelect: () => readText().then((t) => run('insertText', t)),
    },
    'separator',
    { label: 'Select all', onSelect: () => el.select() },
  ]
}

export function ContextMenuProvider({ children }: { children: ReactNode }) {
  const [menu, setMenu] = useState<{ x: number; y: number; items: MenuItem[] } | null>(null)
  const ref = useRef<HTMLDivElement>(null)
  const [pos, setPos] = useState<{ left: number; top: number } | null>(null)

  const open = useCallback<OpenMenu>((e, items) => {
    e.preventDefault()
    e.stopPropagation()
    setPos(null)
    setMenu({ x: e.clientX, y: e.clientY, items })
  }, [])

  // The browser's own menu (Back, Refresh, Print, Import passwords...) makes
  // no sense in a desktop app. Text fields get a plain edit menu, selected
  // text gets Copy, everything else only what a component offers.
  useEffect(() => {
    const onMenu = (e: MouseEvent) => {
      e.preventDefault()
      const field = textField(e.target)
      const selection = window.getSelection()?.toString() ?? ''
      let items: MenuItem[] | null = null
      if (field) items = editItems(field)
      else if (selection) {
        items = [{ label: 'Copy', onSelect: () => void writeText(selection) }]
      }
      if (items) {
        setPos(null)
        setMenu({ x: e.clientX, y: e.clientY, items })
      }
    }
    // Refresh would drop unsaved edits; print has nothing to print.
    const onKey = (e: KeyboardEvent) => {
      const k = e.key.toLowerCase()
      if (k === 'f5' || ((e.ctrlKey || e.metaKey) && (k === 'r' || k === 'p'))) e.preventDefault()
    }
    window.addEventListener('contextmenu', onMenu)
    window.addEventListener('keydown', onKey)
    return () => {
      window.removeEventListener('contextmenu', onMenu)
      window.removeEventListener('keydown', onKey)
    }
  }, [])

  useEffect(() => {
    if (!menu) return
    const close = () => setMenu(null)
    const onKey = (e: KeyboardEvent) => e.key === 'Escape' && close()
    const onDown = (e: MouseEvent) => {
      if (!ref.current?.contains(e.target as Node)) close()
    }
    window.addEventListener('mousedown', onDown)
    window.addEventListener('keydown', onKey)
    window.addEventListener('blur', close)
    window.addEventListener('resize', close)
    window.addEventListener('wheel', close, { passive: true })
    return () => {
      window.removeEventListener('mousedown', onDown)
      window.removeEventListener('keydown', onKey)
      window.removeEventListener('blur', close)
      window.removeEventListener('resize', close)
      window.removeEventListener('wheel', close)
    }
  }, [menu])

  // keep the menu inside the window
  useLayoutEffect(() => {
    if (!menu || !ref.current) return
    const r = ref.current.getBoundingClientRect()
    setPos({
      left: Math.min(menu.x, window.innerWidth - r.width - 6),
      top: Math.min(menu.y, window.innerHeight - r.height - 6),
    })
  }, [menu])

  return (
    <Ctx.Provider value={open}>
      {children}
      {menu && (
        <div
          ref={ref}
          className="ctx-menu"
          role="menu"
          style={{ left: pos?.left ?? menu.x, top: pos?.top ?? menu.y, visibility: pos ? 'visible' : 'hidden' }}
          onContextMenu={(e) => e.preventDefault()}
        >
          {menu.items.map((item, i) =>
            item === 'separator' ? (
              <div key={i} className="ctx-sep" role="separator" />
            ) : (
              <button
                key={i}
                role="menuitem"
                className={item.danger ? 'danger' : ''}
                disabled={item.disabled}
                // keep focus and selection in the text field the menu acts on
                onMouseDown={(e) => e.preventDefault()}
                onClick={() => {
                  setMenu(null)
                  item.onSelect()
                }}
              >
                {item.label}
              </button>
            ),
          )}
        </div>
      )}
    </Ctx.Provider>
  )
}
