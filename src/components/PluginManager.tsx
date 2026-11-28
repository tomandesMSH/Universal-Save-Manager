import { useCallback, useEffect, useMemo, useState } from 'react'
import { ask } from '@tauri-apps/plugin-dialog'
import { catalogApi, errorText, markPluginsSeen, seenPlugins, type Catalog, type CatalogItem } from '../api'
import type { PushToast } from './Toasts'

type Props = {
  onClose: () => void
  onSeen: () => void
  onChanged: () => void
  toast: PushToast
}

/** Lists the game handlers published in the plugins repository. */
export function PluginManager({ onClose, onSeen, onChanged, toast }: Props) {
  const [catalog, setCatalog] = useState<Catalog | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState<string | null>(null)
  const [query, setQuery] = useState('')
  const [onlyDetected, setOnlyDetected] = useState(false)
  const [loading, setLoading] = useState(false)
  // what was new when the window opened; marked seen right away so the
  // sidebar dot clears, but the badges stay until the window closes
  const [unseen, setUnseen] = useState<Set<string>>(new Set())

  const load = useCallback(() => {
    setLoading(true)
    catalogApi
      .list()
      .then((c) => {
        setCatalog(c)
        setError(null)
        const seen = seenPlugins()
        if (seen) setUnseen((u) => new Set([...u, ...c.items.filter((i) => !seen.has(i.id)).map((i) => i.id)]))
        markPluginsSeen(c.items.map((i) => i.id))
        onSeen()
      })
      .catch((e) => setError(errorText(e)))
      .finally(() => setLoading(false))
  }, [onSeen])

  useEffect(load, [load])

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => e.key === 'Escape' && onClose()
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [onClose])

  const items = useMemo(() => {
    const q = query.trim().toLowerCase()
    return (catalog?.items ?? [])
      .filter((i) => !onlyDetected || i.detected)
      .filter((i) => !q || i.name.toLowerCase().includes(q) || i.id.includes(q))
      // new games first, then games found on this PC, then by name
      .sort(
        (a, b) =>
          Number(unseen.has(b.id)) - Number(unseen.has(a.id)) ||
          Number(b.detected) - Number(a.detected) ||
          a.name.localeCompare(b.name),
      )
  }, [catalog, query, onlyDetected, unseen])

  const detectedCount = catalog?.items.filter((i) => i.detected).length ?? 0

  async function install(item: CatalogItem) {
    setBusy(item.id)
    try {
      const e = await catalogApi.install(item.id)
      toast(item.installed_version ? `${e.name} updated to ${e.version}` : `${e.name} added`)
      onChanged()
      load()
    } catch (err) {
      toast(errorText(err), 'error')
    } finally {
      setBusy(null)
    }
  }

  async function remove(item: CatalogItem) {
    const ok = await ask(`Remove ${item.name}? Its snapshots stay on disk and come back if you add it again.`, {
      title: 'Remove game',
      kind: 'warning',
      okLabel: 'Remove',
      cancelLabel: 'Cancel',
    })
    if (!ok) return
    setBusy(item.id)
    try {
      await catalogApi.uninstall(item.id)
      toast(`${item.name} removed`)
      onChanged()
      load()
    } catch (err) {
      toast(errorText(err), 'error')
    } finally {
      setBusy(null)
    }
  }

  return (
    <div className="modal-backdrop" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="modal" role="dialog" aria-modal="true" aria-labelledby="pm-title">
        <header className="modal-head">
          <div>
            <h2 id="pm-title">Add games</h2>
            <p className="sub">
              Handlers for each game's save files, from the community plugin repository.
              {catalog && detectedCount > 0 && <> {detectedCount} of them found on this PC.</>}
            </p>
          </div>
          <button className="link close" onClick={onClose} aria-label="Close">
            ✕
          </button>
        </header>

        <div className="pm-tools">
          <input autoFocus value={query} onChange={(e) => setQuery(e.target.value)} placeholder="Search games" />
          <label className="check">
            <input type="checkbox" checked={onlyDetected} onChange={(e) => setOnlyDetected(e.target.checked)} />
            Only games on this PC
          </label>
          <button disabled={loading} onClick={load}>
            {loading ? 'Checking…' : 'Refresh'}
          </button>
        </div>

        <div className="pm-list">
          {error && (
            <div className="banner error">
              Could not load the catalog: {error}
              <button className="link" onClick={load}>
                Try again
              </button>
            </div>
          )}
          {!catalog && !error && <p className="hint">Loading catalog…</p>}
          {catalog && items.length === 0 && <p className="empty small">No games match.</p>}
          {items.map((i) => (
            <div key={i.id} className="pm-item">
              <div className="pm-info">
                <div className="pm-name">
                  {i.name}
                  {unseen.has(i.id) && <span className="badge new">New</span>}
                  {i.detected && <span className="badge ok">On this PC</span>}
                </div>
                {i.description && <p className="pm-desc">{i.description}</p>}
                <p className="pm-meta">
                  v{i.version}
                  {i.installed_version && i.update_available && <> · installed v{i.installed_version}</>}
                </p>
              </div>
              <div className="pm-actions">
                {!i.compatible && (!i.installed_version || i.update_available) && (
                  <span className="pm-installed" title="This plugin uses features of a newer app version">
                    Requires app {i.min_app_version}
                  </span>
                )}
                {i.compatible && !i.installed_version && (
                  <button className="primary" disabled={busy !== null} onClick={() => install(i)}>
                    {busy === i.id ? 'Adding…' : 'Add'}
                  </button>
                )}
                {i.compatible && i.update_available && (
                  <button className="primary" disabled={busy !== null} onClick={() => install(i)}>
                    {busy === i.id ? 'Updating…' : 'Update'}
                  </button>
                )}
                {i.installed_version && !i.update_available && <span className="pm-installed">Added</span>}
                {i.installed_version && i.update_available && !i.compatible && <span className="pm-installed">· Added</span>}
                {i.installed_version && (
                  <button className="link" disabled={busy !== null} onClick={() => remove(i)}>
                    Remove
                  </button>
                )}
              </div>
            </div>
          ))}
        </div>

        <footer className="modal-foot">
          <span className="hint">Game missing? Plugins are small TOML files anyone can write.</span>
          {catalog && (
            <button className="link" onClick={() => catalogApi.openUrl(catalog.repo)}>
              Plugin repository
            </button>
          )}
        </footer>
      </div>
    </div>
  )
}
