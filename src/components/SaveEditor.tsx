import { writeText } from '@tauri-apps/plugin-clipboard-manager'
import { useEffect, useMemo, useRef, useState } from 'react'
import { ask } from '@tauri-apps/plugin-dialog'
import {
  api,
  b64ToBytes,
  bytesToB64,
  errorText,
  formatSize,
  formatTime,
  type Edit,
  type FieldValue,
  type GameInfo,
  type LoadedSave,
} from '../api'
import { HexView } from './HexView'
import { useContextMenu } from './ContextMenu'
import type { PushToast } from './Toasts'

type View = 'fields' | 'text' | 'decoded' | 'hex'

type Props = {
  game: GameInfo
  revision: number
  onChanged: () => void
  toast: PushToast
}

export function SaveEditor({ game, revision, onChanged, toast }: Props) {
  const firstWithFiles = game.saves.find((s) => s.files.length) ?? game.saves[0]
  const [saveId, setSaveId] = useState(firstWithFiles.id)
  const save = game.saves.find((s) => s.id === saveId) ?? firstWithFiles
  const [chosenPath, setPath] = useState<string | null>(null)
  // fall back to the first file when the choice isn't in the current save
  const path = save.files.some((f) => f.path === chosenPath) ? chosenPath : (save.files[0]?.path ?? null)
  // Every load is tagged with the request it answers. Until the answer for
  // the selected file arrives nothing is shown, so an editor can never hold
  // one file's content while another file is selected (and save it there).
  const request = `${save.id}|${path}|${revision}`
  const [result, setResult] = useState<{ for: string; seq: number; data: LoadedSave | null; error: string | null } | null>(null)
  const current = result?.for === request ? result : null
  const loaded = current?.data ?? null
  const error = current?.error ?? null
  const [view, setView] = useState<View>('fields')
  const [dirty, setDirty] = useState(false)
  const [saving, setSaving] = useState(false)
  const openMenu = useContextMenu()

  useEffect(() => {
    if (!path) return
    let stale = false
    const req = `${save.id}|${path}|${revision}`
    api
      .loadSave(game.id, save.id, path)
      .then((l) => {
        if (stale) return
        setResult((r) => ({ for: req, seq: (r?.seq ?? 0) + 1, data: l, error: null }))
        setDirty(false)
        setView((v) => {
          if (v === 'fields' && l.fields.length) return v
          if (v === 'text' && l.text !== null) return v
          if (v === 'decoded' && l.decoded_base64 !== null) return v
          if (v === 'hex') return v
          return l.fields.length ? 'fields' : l.text !== null ? 'text' : l.decoded_base64 !== null ? 'decoded' : 'hex'
        })
      })
      .catch((e) => {
        if (stale) return
        setResult((r) => ({ for: req, seq: (r?.seq ?? 0) + 1, data: null, error: errorText(e) }))
        setDirty(false)
      })
    return () => {
      stale = true
    }
  }, [game.id, save.id, path, revision])

  async function guard(): Promise<boolean> {
    if (!dirty) return true
    return ask('Discard unsaved changes?', { title: 'Unsaved changes', kind: 'warning' })
  }

  async function write(edit: Edit) {
    if (!path) return
    setSaving(true)
    try {
      const r = await api.writeSave(game.id, save.id, path, edit)
      if (r.bytes_written === 0) toast('No changes to write')
      else toast(r.backup ? `Saved. Previous state is snapshot ${r.backup.short_id}` : 'Saved')
      setDirty(false)
      onChanged()
    } catch (e) {
      toast(errorText(e), 'error')
    } finally {
      setSaving(false)
    }
  }

  const file = save.files.find((f) => f.path === path)

  return (
    <div className="editor">
      <div className="editor-bar">
        <label>
          <span>Save</span>
          <select
            value={save.id}
            onChange={async (e) => {
              const next = e.target.value // read before await: React resets the select meanwhile
              if (await guard()) setSaveId(next)
            }}
          >
            {game.saves.map((s) => (
              <option key={s.id} value={s.id}>
                {s.label} ({s.files.length})
              </option>
            ))}
          </select>
        </label>
        {save.files.length > 0 && (
          <label className="grow">
            <span>File</span>
            <select
              value={path ?? ''}
              onChange={async (e) => {
                const next = e.target.value
                if (await guard()) setPath(next)
              }}
            >
              {save.files.map((f) => (
                <option key={f.path} value={f.path}>
                  {f.instance}
                </option>
              ))}
            </select>
          </label>
        )}
        {file && (
          <div className="file-meta">
            {formatSize(file.size)}
            {file.modified && <> · modified {formatTime(file.modified)}</>}
            <button className="link" onClick={() => api.openPath(file.path)}>
              Show in folder
            </button>
          </div>
        )}
      </div>

      {save.files.length === 0 && (
        <div className="empty">
          <p>No files found for this save. Looked in:</p>
          {save.patterns.map((p) => (
            <code key={p} className="block">
              {p}
            </code>
          ))}
        </div>
      )}

      {error && <div className="banner error">{error}</div>}

      {path && !current && <p className="hint">Loading…</p>}

      {loaded && current && path && (
        <>
          <div className="status-row">
            <code
              className="mono path"
              title={loaded.path}
              onContextMenu={(e) =>
                openMenu(e, [
                  { label: 'Show in folder', onSelect: () => api.openPath(loaded.path) },
                  {
                    label: 'Copy path',
                    onSelect: () => writeText(loaded.path).then(() => toast('Path copied')),
                  },
                ])
              }
            >
              {loaded.path}
            </code>
            <span className="pipeline">{save.pipeline.length ? save.pipeline.join(' → ') : 'raw bytes'}</span>
            {loaded.lossless === true && (
              <span className="badge ok" title="Decoding and re-encoding this file gives back the exact same bytes">
                Round-trip exact
              </span>
            )}
            {loaded.lossless === false && (
              <span className="badge warn" title={loaded.lossless_note ?? ''}>
                Round-trip not exact
              </span>
            )}
          </div>
          {loaded.decode_error && (
            <div className="banner error">
              Could not decode this file: {loaded.decode_error}. The hex view still works.
            </div>
          )}
          {loaded.lossless === false && loaded.lossless_note && (
            <div className="banner warn">
              Saving will not reproduce the original file exactly ({loaded.lossless_note}). The current state is
              snapshotted before any write, so you can go back.
            </div>
          )}

          <div className="view-switch" role="tablist">
            {loaded.fields.length > 0 && (
              <button className={view === 'fields' ? 'active' : ''} onClick={async () => (await guard()) && setView('fields')}>
                Quick edit
              </button>
            )}
            {loaded.text !== null && (
              <button className={view === 'text' ? 'active' : ''} onClick={async () => (await guard()) && setView('text')}>
                {loaded.kind === 'json' ? 'JSON' : 'Text'}
              </button>
            )}
            {loaded.decoded_base64 !== null && (
              <button className={view === 'decoded' ? 'active' : ''} onClick={async () => (await guard()) && setView('decoded')}>
                Decoded hex
              </button>
            )}
            <button className={view === 'hex' ? 'active' : ''} onClick={async () => (await guard()) && setView('hex')}>
              {loaded.decoded_base64 !== null ? 'Raw hex' : 'Hex'}
            </button>
            {dirty && <span className="dirty">Unsaved changes</span>}
          </div>

          {view === 'fields' && loaded.fields.length > 0 && (
            <FieldsForm
              key={current.seq}
              fields={loaded.fields}
              saving={saving}
              onDirty={setDirty}
              onSave={(updates) => write({ mode: 'fields', updates })}
            />
          )}
          {view === 'text' && loaded.text !== null && (
            <TextEditor
              key={current.seq}
              initial={loaded.text}
              json={loaded.kind === 'json'}
              saving={saving}
              onDirty={setDirty}
              onSave={(text) => write({ mode: 'text', text })}
            />
          )}
          {view === 'decoded' && loaded.decoded_base64 !== null && (
            <HexView
              key={current.seq}
              bytes={b64ToBytes(loaded.decoded_base64)}
              saving={saving}
              onDirty={setDirty}
              onSave={(bytes) => write({ mode: 'bytes', base64: bytesToB64(bytes) })}
            />
          )}
          {view === 'hex' && (
            <HexView
              key={current.seq}
              bytes={b64ToBytes(loaded.raw_base64)}
              saving={saving}
              onDirty={setDirty}
              onSave={(bytes) => write({ mode: 'raw', base64: bytesToB64(bytes) })}
            />
          )}
        </>
      )}
    </div>
  )
}

/** Options sorted by number when the keys are numbers; a current value the
 *  plugin doesn't list is kept as "<value> (unknown)" so nothing is lost. */
function choiceOptions(f: FieldValue, current: string): [string, string][] {
  const entries = Object.entries(f.options ?? {})
  const numeric = entries.every(([k]) => k.trim() !== '' && !Number.isNaN(Number(k)))
  entries.sort(numeric ? (a, b) => Number(a[0]) - Number(b[0]) : (a, b) => a[1].localeCompare(b[1]))
  const known = entries.some(([k]) => k === current || (numeric && Number(k) === Number(current)))
  const list: [string, string][] = entries.map(([k, label]) => [k, numeric ? `${label} (${k})` : label])
  if (current !== '' && !known) list.unshift([current, `${current} (unknown)`])
  return list
}

function choiceKey(f: FieldValue): string | undefined {
  if (f.type !== 'choice' || f.value === null) return undefined
  const hit = Object.keys(f.options ?? {}).find((k) => k === f.value || Number(k) === Number(f.value))
  return hit
}

/** Lowercase without diacritics, so "zivoty" finds "Životy". */
function fold(s: string): string {
  return s.normalize('NFD').replace(/[̀-ͯ]/g, '').toLowerCase()
}

function validField(f: FieldValue, v: string): boolean {
  const t = v.trim()
  if (f.type === 'int') return /^-?\d+$/.test(t)
  if (f.type === 'float') return /^-?(\d+\.?\d*|\.\d+)([eE][-+]?\d+)?$/.test(t)
  return true
}

function FieldsForm({
  fields,
  saving,
  onDirty,
  onSave,
}: {
  fields: FieldValue[]
  saving: boolean
  onDirty: (d: boolean) => void
  onSave: (updates: { path: string; value: string }[]) => void
}) {
  const [values, setValues] = useState<Record<string, string>>({})
  const changed = Object.entries(values).filter(([p, v]) => fields.find((f) => f.key === p)?.value !== v)
  const invalid = changed.some(([p, v]) => !validField(fields.find((f) => f.key === p)!, v))

  useEffect(() => onDirty(changed.length > 0), [changed.length, onDirty])

  const [query, setQuery] = useState('')
  const search = useRef<HTMLInputElement>(null)
  const terms = fold(query).split(/\s+/).filter(Boolean)

  // Ctrl+F jumps to the search box while the fields view is open.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'f') {
        e.preventDefault()
        search.current?.focus()
        search.current?.select()
      }
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [])

  const groups = useMemo(() => {
    const m = new Map<string, FieldValue[]>()
    for (const f of fields) {
      const g = f.group ?? ''
      m.set(g, [...(m.get(g) ?? []), f])
    }
    return [...m.entries()]
  }, [fields])

  const matches = (f: FieldValue) => {
    if (!terms.length) return true
    const hay = fold(`${f.label} ${f.group ?? ''} ${f.key}`)
    return terms.every((t) => hay.includes(t))
  }
  const isEdited = (f: FieldValue) => values[f.key] !== undefined && values[f.key] !== f.value
  const shown = groups
    .map(([group, list]) => [group, list.filter((f) => matches(f) || isEdited(f))] as const)
    .filter(([, list]) => list.length > 0)
  const shownCount = shown.reduce((n, [, list]) => n + list.length, 0)

  return (
    <form
      className="fields"
      onSubmit={(e) => {
        e.preventDefault()
        if (!invalid) onSave(changed.map(([path, value]) => ({ path, value })))
      }}
    >
      {fields.length > 6 && (
        <div className="field-search">
          <input
            ref={search}
            type="search"
            value={query}
            placeholder="Search fields (Ctrl+F)"
            spellCheck={false}
            onChange={(e) => setQuery(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Escape') {
                e.preventDefault()
                setQuery('')
              }
              // Enter in the search box must not submit the form
              if (e.key === 'Enter') e.preventDefault()
            }}
          />
          {terms.length > 0 && (
            <span className="hint">
              {shownCount} of {fields.length} fields
            </span>
          )}
        </div>
      )}
      {terms.length > 0 && shownCount === 0 && <p className="empty small">No field matches "{query}".</p>}
      {shown.map(([group, list]) => (
        <fieldset key={group}>
          {group && <legend>{group}</legend>}
          <div className="field-grid">
            {list.map((f) => {
              const v = values[f.key] ?? choiceKey(f) ?? f.value ?? ''
              const missing = f.value === null
              const isChanged = values[f.key] !== undefined && values[f.key] !== f.value
              const bad = isChanged && !validField(f, v)
              return (
                <label key={f.key} className={`field ${isChanged ? 'changed' : ''} ${bad ? 'bad' : ''}`}>
                  <span className="field-label">
                    {f.label}
                    {f.warning && (
                      <span className="warn-mark" title={f.warning}>
                        !
                      </span>
                    )}
                  </span>
                  {f.type === 'choice' ? (
                    <select
                      disabled={missing}
                      value={v}
                      onChange={(e) => setValues({ ...values, [f.key]: e.target.value })}
                    >
                      {choiceOptions(f, v).map(([key, label]) => (
                        <option key={key} value={key}>
                          {label}
                        </option>
                      ))}
                    </select>
                  ) : f.type === 'bool' ? (
                    <input
                      type="checkbox"
                      disabled={missing}
                      checked={v === 'true'}
                      onChange={(e) => setValues({ ...values, [f.key]: String(e.target.checked) })}
                    />
                  ) : (
                    <input
                      type="text"
                      inputMode={f.type === 'int' || f.type === 'float' ? 'decimal' : undefined}
                      disabled={missing}
                      value={missing ? '' : v}
                      placeholder={missing ? 'not in this file' : undefined}
                      spellCheck={false}
                      onChange={(e) => setValues({ ...values, [f.key]: e.target.value })}
                    />
                  )}
                  {f.path && <span className="field-path">{f.path}</span>}
                  {f.warning && isChanged && <span className="field-warning">{f.warning}</span>}
                  {isChanged && terms.length > 0 && !matches(f) && (
                    <span className="hint">Shown because it has unsaved changes</span>
                  )}
                </label>
              )
            })}
          </div>
        </fieldset>
      ))}
      <div className="form-actions">
        <button type="submit" className="primary" disabled={!changed.length || invalid || saving}>
          {saving ? 'Saving…' : changed.length ? `Save ${changed.length} change${changed.length > 1 ? 's' : ''}` : 'Save'}
        </button>
        <button type="button" disabled={!changed.length} onClick={() => setValues({})}>
          Revert
        </button>
      </div>
    </form>
  )
}

function TextEditor({
  initial,
  json,
  saving,
  onDirty,
  onSave,
}: {
  initial: string
  json: boolean
  saving: boolean
  onDirty: (d: boolean) => void
  onSave: (text: string) => void
}) {
  const [text, setText] = useState(initial)
  // A textarea hands back "\n" even when the file uses "\r\n"; put the
  // file's own line endings back so they count as unchanged and get saved.
  const crlf = initial.includes('\r\n')
  const value = crlf ? text.replace(/\r?\n/g, '\r\n') : text
  const dirty = value !== initial
  // Only used to validate syntax; the text itself is what gets sent, so large
  // integers never pass through a JS number.
  const parseError = useMemo(() => {
    if (!json || !dirty) return null
    try {
      JSON.parse(text)
      return null
    } catch (e) {
      return errorText(e)
    }
  }, [text, json, dirty])

  useEffect(() => onDirty(dirty), [dirty, onDirty])

  return (
    <div className="text-editor">
      <textarea
        value={text}
        spellCheck={false}
        onChange={(e) => setText(e.target.value)}
        onKeyDown={(e) => {
          if ((e.ctrlKey || e.metaKey) && e.key === 's') {
            e.preventDefault()
            if (dirty && !parseError) onSave(value)
          }
        }}
      />
      <div className="form-actions">
        <button className="primary" disabled={!dirty || !!parseError || saving} onClick={() => onSave(value)}>
          {saving ? 'Saving…' : 'Save'}
        </button>
        <button disabled={!dirty} onClick={() => setText(initial)}>
          Revert
        </button>
        {parseError && <span className="inline-error">{parseError}</span>}
        {!parseError && <span className="hint">Ctrl+S to save. Written in the file's original form.</span>}
      </div>
    </div>
  )
}
