import { useEffect, useRef, useState } from 'react'

const COLS = 16
const ROW_H = 22
const OVERSCAN = 8

type Props = {
  bytes: Uint8Array
  saving: boolean
  onDirty: (d: boolean) => void
  onSave: (bytes: Uint8Array) => void
}

const hex2 = (n: number) => n.toString(16).toUpperCase().padStart(2, '0')
const ascii = (n: number) => (n >= 0x20 && n < 0x7f ? String.fromCharCode(n) : '·')

export function HexView({ bytes: original, saving, onDirty, onSave }: Props) {
  const [data, setData] = useState(() => original.slice())
  const [edited, setEdited] = useState<Set<number>>(new Set())
  const [cursor, setCursor] = useState<number | null>(null)
  const [nibble, setNibble] = useState<number | null>(null) // first typed hex digit
  const [scrollTop, setScrollTop] = useState(0)
  const [height, setHeight] = useState(480)
  const [goto, setGoto] = useState('')
  const box = useRef<HTMLDivElement>(null)

  const rows = Math.ceil(data.length / COLS)
  const first = Math.max(0, Math.floor(scrollTop / ROW_H) - OVERSCAN)
  const last = Math.min(rows, Math.ceil((scrollTop + height) / ROW_H) + OVERSCAN)
  const offsetDigits = Math.max(6, data.length.toString(16).length)

  useEffect(() => onDirty(edited.size > 0), [edited.size, onDirty])

  useEffect(() => {
    const el = box.current
    if (!el) return
    const ro = new ResizeObserver(() => setHeight(el.clientHeight))
    ro.observe(el)
    return () => ro.disconnect()
  }, [])

  function reveal(i: number) {
    const el = box.current
    if (!el) return
    const y = Math.floor(i / COLS) * ROW_H
    if (y < el.scrollTop) el.scrollTop = y
    else if (y + ROW_H > el.scrollTop + el.clientHeight) el.scrollTop = y + ROW_H - el.clientHeight
  }

  function move(i: number) {
    const c = Math.max(0, Math.min(data.length - 1, i))
    setCursor(c)
    setNibble(null)
    reveal(c)
  }

  function setByte(i: number, v: number) {
    const next = data.slice()
    next[i] = v
    setData(next)
    const e = new Set(edited)
    if (v === original[i]) e.delete(i)
    else e.add(i)
    setEdited(e)
  }

  function onKey(e: React.KeyboardEvent) {
    if (cursor === null) return
    const k = e.key
    const step: Record<string, number> = {
      ArrowLeft: -1,
      ArrowRight: 1,
      ArrowUp: -COLS,
      ArrowDown: COLS,
      PageUp: -COLS * 16,
      PageDown: COLS * 16,
    }
    if (k in step) {
      e.preventDefault()
      move(cursor + step[k])
    } else if (/^[0-9a-fA-F]$/.test(k)) {
      e.preventDefault()
      const d = parseInt(k, 16)
      if (nibble === null) {
        setNibble(d)
        setByte(cursor, (d << 4) | (data[cursor] & 0x0f))
      } else {
        setByte(cursor, (nibble << 4) | d)
        move(cursor + 1)
      }
    } else if (k === 'Escape') {
      setCursor(null)
      setNibble(null)
    }
  }

  function jump() {
    const n = parseInt(goto.replace(/^0x/i, ''), 16)
    if (!Number.isNaN(n) && n < data.length) {
      move(n)
      box.current?.focus()
    }
  }

  const visible = []
  for (let r = first; r < last; r++) {
    const start = r * COLS
    const cells = []
    const chars = []
    for (let c = 0; c < COLS; c++) {
      const i = start + c
      if (i >= data.length) break
      const cls = `${i === cursor ? 'cur' : ''} ${edited.has(i) ? 'edited' : ''}`
      cells.push(
        <span key={c} className={`b ${cls} ${c === 8 ? 'gap' : ''}`} onMouseDown={() => move(i)}>
          {hex2(data[i])}
        </span>,
      )
      chars.push(
        <span key={c} className={cls} onMouseDown={() => move(i)}>
          {ascii(data[i])}
        </span>,
      )
    }
    visible.push(
      <div key={r} className="hex-row" style={{ top: r * ROW_H }}>
        <span className="off">{start.toString(16).toUpperCase().padStart(offsetDigits, '0')}</span>
        <span className="bytes">{cells}</span>
        <span className="chars">{chars}</span>
      </div>,
    )
  }

  return (
    <div className="hex">
      <div className="hex-tools">
        <span>
          {data.length.toLocaleString()} bytes
          {cursor !== null && (
            <>
              {' · '}offset 0x{cursor.toString(16).toUpperCase()} ({cursor}) · value {data[cursor]}
            </>
          )}
        </span>
        <form
          onSubmit={(e) => {
            e.preventDefault()
            jump()
          }}
        >
          <input value={goto} onChange={(e) => setGoto(e.target.value)} placeholder="Go to offset (hex)" spellCheck={false} />
        </form>
      </div>
      <div ref={box} className="hex-scroll" tabIndex={0} onKeyDown={onKey} onScroll={(e) => setScrollTop(e.currentTarget.scrollTop)}>
        <div style={{ height: rows * ROW_H, position: 'relative' }}>{visible}</div>
      </div>
      <div className="form-actions">
        <button className="primary" disabled={!edited.size || saving} onClick={() => onSave(data)}>
          {saving ? 'Saving…' : edited.size ? `Write ${edited.size} byte${edited.size > 1 ? 's' : ''}` : 'Write'}
        </button>
        <button
          disabled={!edited.size}
          onClick={() => {
            setData(original.slice())
            setEdited(new Set())
          }}
        >
          Revert
        </button>
        <span className="hint">Click a byte, type hex digits, arrows to move. Raw writes skip decoding checks.</span>
      </div>
    </div>
  )
}
