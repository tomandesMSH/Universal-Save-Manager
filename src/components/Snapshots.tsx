import { writeText } from '@tauri-apps/plugin-clipboard-manager'
import { useEffect, useState } from 'react'
import { ask } from '@tauri-apps/plugin-dialog'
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
        </form>
        {list?.length === 0 && <p className="empty small">No snapshots yet.</p>}
        <ol>
          {list?.map((s) => (
            <li key={s.id}>
              <button
                className={`snap ${s.id === selected ? 'active' : ''}`}
                onClick={() => setSelected(s.id)}
                onContextMenu={(e) =>
                  openMenu(e, [
                    { label: 'Restore this snapshot', onSelect: () => restore(s), disabled: busy },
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
                <span className="snap-label">{s.label}</span>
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
              <button className="danger" disabled={busy} onClick={() => restore(snap)}>
                Restore this snapshot
              </button>
            </div>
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
