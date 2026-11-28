import { writeText } from '@tauri-apps/plugin-clipboard-manager'
import { useEffect, useState } from 'react'
import { ask, open, save } from '@tauri-apps/plugin-dialog'
import { api, errorText, formatTime, KIND_LABEL, type FileDiff, type GameInfo, type SnapshotInfo } from '../api'
import { DiffView } from './DiffView'
import { useContextMenu } from './ContextMenu'
import type { PushToast } from './Toasts'

type Mode = 'own' | 'live'

type Props = {
  game: GameInfo
  revision: number
  onChanged: () => void
  toast: PushToast
}

export function Snapshots({ game, revision, onChanged, toast }: Props) {
  const [list, setList] = useState<SnapshotInfo[] | null>(null)
  const [selected, setSelected] = useState<string | null>(null)
  const [mode, setMode] = useState<Mode>('own')
  const [diff, setDiff] = useState<FileDiff[] | null>(null)
  const [diffError, setDiffError] = useState<string | null>(null)
  const [label, setLabel] = useState('')
  const [busy, setBusy] = useState(false)
  const [query, setQuery] = useState('')
  const [kind, setKind] = useState('')
  const [pinnedOnly, setPinnedOnly] = useState(false)
  const [editingNote, setEditingNote] = useState<string | null>(null)
  const [noteText, setNoteText] = useState('')
  const openMenu = useContextMenu()

  useEffect(() => {
    api
      .listSnapshots(game.id)
      .then((l) => {
        setList(l)
        setSelected((cur) => (cur && l.some((s) => s.id === cur) ? cur : (l[0]?.id ?? null)))
      })
      .catch((e) => toast(errorText(e), 'error'))
  }, [game.id, revision, toast])

  const snap = list?.find((s) => s.id === selected) ?? null
  const kinds = [...new Set(list?.map((s) => s.kind) ?? [])]
  const q = query.trim().toLowerCase()
  const visible = (list ?? []).filter(
    (s) =>
      (!pinnedOnly || s.pinned) &&
      (!kind || s.kind === kind) &&
      (!q || [s.label, s.note ?? '', s.short_id, ...s.changed].some((t) => t.toLowerCase().includes(q))),
  )
  const filtering = pinnedOnly || !!kind || !!q

  async function saveMeta(s: SnapshotInfo, note: string | null, pinned: boolean) {
    try {
      const updated = await api.setSnapshotMeta(game.id, s.id, note, pinned)
      setList((l) => l?.map((x) => (x.id === updated.id ? updated : x)) ?? l)
      return true
    } catch (e) {
      toast(errorText(e), 'error')
      return false
    }
  }

  function startNote(s: SnapshotInfo) {
    setSelected(s.id)
    setNoteText(s.note ?? '')
    setEditingNote(s.id)
  }

  useEffect(() => {
    if (!snap) {
      setDiff(null)
      return
    }
    let stale = false
    setDiff(null)
    setDiffError(null)
    const req = mode === 'own' ? api.diff(game.id, snap.parent_id, snap.id) : api.diff(game.id, snap.id, null)
    req
      .then((d) => !stale && setDiff(d))
      .catch((e) => !stale && setDiffError(errorText(e)))
    return () => {
      stale = true
    }
  }, [game.id, snap, mode, revision])

  async function take() {
    setBusy(true)
    try {
      const s = await api.takeSnapshot(game.id, label)
      toast(s ? `Snapshot ${s.short_id} saved` : 'Nothing changed since the last snapshot')
      setLabel('')
      onChanged()
    } catch (e) {
      toast(errorText(e), 'error')
    } finally {
      setBusy(false)
    }
  }

  async function exportZip(s: SnapshotInfo) {
    const day = new Date(s.time * 1000).toISOString().slice(0, 10)
    const dest = await save({
      title: 'Export snapshot',
      defaultPath: `${game.id}-${day}-${s.short_id}.zip`,
      filters: [{ name: 'Snapshot archive', extensions: ['zip'] }],
    })
    if (!dest) return
    setBusy(true)
    try {
      const n = await api.exportSnapshot(game.id, s.id, dest)
      toast(`Exported ${n} file${n === 1 ? '' : 's'}`)
    } catch (e) {
      toast(errorText(e), 'error')
    } finally {
      setBusy(false)
    }
  }

  async function importZip() {
    const src = await open({
      title: `Import a ${game.name} snapshot`,
      multiple: false,
      directory: false,
      filters: [{ name: 'Snapshot archive', extensions: ['zip'] }],
    })
    if (!src) return
    setBusy(true)
    try {
      const s = await api.importSnapshot(game.id, src)
      if (s) {
        toast(`Imported as snapshot ${s.short_id}. Restore it to write the files to disk.`)
        setQuery('')
        setKind('')
        setPinnedOnly(false)
        setSelected(s.id)
        onChanged()
      } else {
        toast('That export is identical to the latest snapshot')
      }
    } catch (e) {
      toast(errorText(e), 'error')
    } finally {
      setBusy(false)
    }
  }

  async function restore(s: SnapshotInfo) {
    const ok = await ask(
      `Write the files from snapshot ${s.short_id} (${formatTime(s.time)}) back to disk?\n\n` +
        `The current files are snapshotted first, so this can be undone. Close ${game.name} before restoring.`,
      { title: 'Restore snapshot', kind: 'warning', okLabel: 'Restore', cancelLabel: 'Cancel' },
    )
    if (!ok) return
    setBusy(true)
    try {
      const r = await api.restore(game.id, s.id)
      toast(
        `Restored ${r.files} file${r.files === 1 ? '' : 's'}` +
          (r.backup ? `. Previous state is snapshot ${r.backup.short_id}` : ''),
      )
      onChanged()
    } catch (e) {
      toast(errorText(e), 'error')
    } finally {
      setBusy(false)
    }
  }

  return (
    <div className="snapshots">
      <div className="snap-list">
        <form
          className="snap-new"
          onSubmit={(e) => {
            e.preventDefault()
            void take()
          }}
        >
          <input value={label} onChange={(e) => setLabel(e.target.value)} placeholder="Label (optional)" />
          <button disabled={busy}>Snapshot</button>
          <button type="button" disabled={busy} onClick={() => void importZip()} title="Add a snapshot from an exported .zip">
            Import
          </button>
        </form>
        {!!list?.length && (
          <div className="snap-filter">
            <input
              type="search"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder="Filter by label, note or file"
              onKeyDown={(e) => e.key === 'Escape' && setQuery('')}
            />
            <select value={kind} onChange={(e) => setKind(e.target.value)} title="Kind">
              <option value="">All kinds</option>
              {kinds.map((k) => (
                <option key={k} value={k}>
                  {KIND_LABEL[k] ?? k}
                </option>
              ))}
            </select>
            <label className="check" title="Only pinned snapshots">
              <input type="checkbox" checked={pinnedOnly} onChange={(e) => setPinnedOnly(e.target.checked)} />
              Pinned
            </label>
          </div>
        )}
        {list?.length === 0 && <p className="empty small">No snapshots yet.</p>}
        {filtering && list && visible.length === 0 && <p className="empty small">No snapshot matches the filter.</p>}
        <ol>
          {visible.map((s) => (
            <li key={s.id}>
              <button
                className={`snap ${s.id === selected ? 'active' : ''}`}
                onClick={() => setSelected(s.id)}
                onContextMenu={(e) =>
                  openMenu(e, [
                    { label: 'Restore this snapshot', onSelect: () => restore(s), disabled: busy },
                    'separator',
                    { label: s.pinned ? 'Unpin' : 'Pin', onSelect: () => void saveMeta(s, s.note, !s.pinned) },
                    { label: s.note ? 'Edit note' : 'Add note', onSelect: () => startNote(s) },
                    { label: 'Export as .zip…', onSelect: () => void exportZip(s), disabled: busy },
                    {
                      label: 'Compare with current files',
                      onSelect: () => {
                        setSelected(s.id)
                        setMode('live')
                      },
                    },
                    'separator',
                    {
                      label: 'Copy snapshot ID',
                      onSelect: () => writeText(s.id).then(() => toast('Snapshot ID copied')),
                    },
                  ])
                }
              >
                <span className={`kind k-${s.kind}`}>{KIND_LABEL[s.kind] ?? s.kind}</span>
                <span className="snap-label">
                  {s.pinned && (
                    <span className="pin" title="Pinned">
                      ●
                    </span>
                  )}
                  {s.label}
                </span>
                {s.note && <span className="snap-note">{s.note}</span>}
                <span className="snap-meta">
                  {formatTime(s.time)} · {s.changed.length} file{s.changed.length === 1 ? '' : 's'} ·{' '}
                  <span className="mono">{s.short_id}</span>
                </span>
              </button>
            </li>
          ))}
        </ol>
      </div>

      <div className="snap-detail">
        {snap ? (
          <>
            <div className="snap-head">
              <div>
                <h2>{snap.label}</h2>
                <p className="sub">
                  {new Date(snap.time * 1000).toLocaleString()} · <span className="mono">{snap.id.slice(0, 12)}</span>
                </p>
              </div>
              <div className="snap-actions">
                <button disabled={busy} onClick={() => void exportZip(snap)} title="Save this snapshot as a .zip">
                  Export
                </button>
                <button onClick={() => void saveMeta(snap, snap.note, !snap.pinned)}>
                  {snap.pinned ? 'Unpin' : 'Pin'}
                </button>
                <button className="danger" disabled={busy} onClick={() => restore(snap)}>
                  Restore this snapshot
                </button>
              </div>
            </div>
            {editingNote === snap.id ? (
              <form
                className="snap-note-edit"
                onSubmit={async (e) => {
                  e.preventDefault()
                  if (await saveMeta(snap, noteText, snap.pinned)) setEditingNote(null)
                }}
              >
                <textarea
                  autoFocus
                  value={noteText}
                  rows={3}
                  placeholder="What is in this snapshot? e.g. before the final boss"
                  onChange={(e) => setNoteText(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === 'Escape') setEditingNote(null)
                    if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) e.currentTarget.form?.requestSubmit()
                  }}
                />
                <div className="form-actions">
                  <button type="submit" className="primary">
                    Save note
                  </button>
                  <button type="button" onClick={() => setEditingNote(null)}>
                    Cancel
                  </button>
                  <span className="hint">Ctrl+Enter to save. An empty note removes it.</span>
                </div>
              </form>
            ) : snap.note ? (
              <p className="snap-note-view" onDoubleClick={() => startNote(snap)} title="Double-click to edit">
                {snap.note}{' '}
                <button className="link" onClick={() => startNote(snap)}>
                  Edit
                </button>
              </p>
            ) : (
              <button className="link add-note" onClick={() => startNote(snap)}>
                + Add a note
              </button>
            )}
            <div className="view-switch">
              <button className={mode === 'own' ? 'active' : ''} onClick={() => setMode('own')}>
                {snap.parent_id ? 'Changes since previous snapshot' : 'Contents'}
              </button>
              <button className={mode === 'live' ? 'active' : ''} onClick={() => setMode('live')}>
                This snapshot → current files
              </button>
            </div>
            {diffError && <div className="banner error">{diffError}</div>}
            {!diff && !diffError && <p className="hint">Comparing…</p>}
            {diff && <DiffView files={diff} emptyText={mode === 'live' ? 'Current files are identical to this snapshot.' : 'No changes.'} />}
          </>
        ) : (
          <p className="empty">
            Snapshots are taken before every edit, restore and launch. Take one now to start the history.
          </p>
        )}
      </div>
    </div>
  )
}
