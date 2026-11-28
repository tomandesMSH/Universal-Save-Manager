import { useCallback, useEffect, useState } from 'react'
import { api, catalogApi, errorText, formatTime, markPluginsSeen, seenPlugins, type GameInfo, type Overview } from './api'
import { SaveEditor } from './components/SaveEditor'
import { Snapshots } from './components/Snapshots'
import { LaunchSetup } from './components/LaunchSetup'
import { Toasts, useToasts } from './components/Toasts'
import { UpdateNotice } from './components/UpdateNotice'
import { PluginManager } from './components/PluginManager'
import { useContextMenu } from './components/ContextMenu'
import { ask } from '@tauri-apps/plugin-dialog'

type Tab = 'saves' | 'snapshots' | 'launch'

export default function App() {
  const [overview, setOverview] = useState<Overview | null>(null)
  const [loadError, setLoadError] = useState<string | null>(null)
  const [gameId, setGameId] = useState<string | null>(null)
  const [tab, setTab] = useState<Tab>('saves')
  const [busy, setBusy] = useState(false)
  const [managerOpen, setManagerOpen] = useState(false)
  // new games or plugin updates in the catalog since the user last looked
  const [news, setNews] = useState<{ added: number; updates: number }>({ added: 0, updates: 0 })

  const checkCatalog = useCallback(() => {
    catalogApi
      .list()
      .then((c) => {
        let seen = seenPlugins()
        if (!seen) {
          // first run: everything is new, nothing to point out yet
          markPluginsSeen(c.items.map((i) => i.id))
          seen = seenPlugins()!
        }
        setNews({
          added: c.items.filter((i) => !seen.has(i.id)).length,
          updates: c.items.filter((i) => i.update_available).length,
        })
      })
      .catch(() => {}) // offline: the + button just shows no dot
  }, [])

  useEffect(() => {
    checkCatalog()
  }, [checkCatalog])

  const newsTitle = [
    news.added && `${news.added} new game${news.added > 1 ? 's' : ''}`,
    news.updates && `${news.updates} update${news.updates > 1 ? 's' : ''}`,
  ]
    .filter(Boolean)
    .join(', ')
  // bumped whenever files on disk or snapshots change, so panels refetch
  const [revision, setRevision] = useState(0)
  const toasts = useToasts()
  const openMenu = useContextMenu()

  const refresh = useCallback(async () => {
    try {
      const o = await api.overview()
      setOverview(o)
      setLoadError(null)
      setGameId((cur) => {
        if (cur && o.games.some((g) => g.id === cur)) return cur
        const withFiles = o.games.find((g) => g.saves.some((s) => s.files.length))
        return (withFiles ?? o.games[0])?.id ?? null
      })
    } catch (e) {
      setLoadError(errorText(e))
    }
  }, [])

  useEffect(() => {
    void refresh()
  }, [refresh])

  const changed = useCallback(() => {
    setRevision((r) => r + 1)
    void refresh()
  }, [refresh])

  const game = overview?.games.find((g) => g.id === gameId) ?? null

  async function snapshotNow(g: GameInfo) {
    setBusy(true)
    try {
      const s = await api.takeSnapshot(g.id)
      toasts.push(s ? `Snapshot ${s.short_id} saved` : 'Nothing changed since the last snapshot')
      changed()
    } catch (e) {
      toasts.push(errorText(e), 'error')
    } finally {
      setBusy(false)
    }
  }

  async function launch(g: GameInfo) {
    setBusy(true)
    try {
      const s = await api.launch(g.id)
      toasts.push(s ? `Snapshot ${s.short_id} saved, starting ${g.name}` : `Saves unchanged, starting ${g.name}`)
      changed()
    } catch (e) {
      toasts.push(errorText(e), 'error')
    } finally {
      setBusy(false)
    }
  }

  const clearAdded = useCallback(() => setNews((n) => ({ ...n, added: 0 })), [])

  async function removeGame(g: GameInfo) {
    const ok = await ask(`Remove ${g.name}? Its snapshots stay on disk and come back if you add it again.`, {
      title: 'Remove game',
      kind: 'warning',
      okLabel: 'Remove',
      cancelLabel: 'Cancel',
    })
    if (!ok) return
    try {
      await catalogApi.uninstall(g.id)
      toasts.push(`${g.name} removed`)
      changed()
    } catch (e) {
      toasts.push(errorText(e), 'error')
    }
  }

  async function reloadPlugins() {
    try {
      await api.reloadPlugins()
      changed()
      toasts.push('Plugins reloaded')
    } catch (e) {
      toasts.push(errorText(e), 'error')
    }
  }

  return (
    <div className="shell">
      <aside className="sidebar">
        <div className="brand">
          <img src="/favicon.svg" alt="" width={22} height={22} />
          <span>Save Manager</span>
          <button
            className="add-game"
            onClick={() => setManagerOpen(true)}
            title={newsTitle ? `Add games: ${newsTitle}` : 'Add games'}
            aria-label={newsTitle ? `Add games, ${newsTitle}` : 'Add games'}
          >
            +{newsTitle && <span className="news-dot" aria-hidden />}
          </button>
        </div>
        <nav className="game-list" aria-label="Games">
          {overview?.games.map((g) => {
            const files = g.saves.reduce((n, s) => n + s.files.length, 0)
            return (
              <button
                key={g.id}
                className={`game-item ${g.id === gameId ? 'active' : ''}`}
                onClick={() => setGameId(g.id)}
                onContextMenu={(e) => {
                  const first = g.saves.flatMap((s) => s.files)[0]
                  openMenu(e, [
                    { label: 'Snapshot now', onSelect: () => snapshotNow(g), disabled: busy || !files },
                    { label: 'Open save folder', onSelect: () => api.openPath(first.path), disabled: !first },
                    'separator',
                    { label: 'Remove game', onSelect: () => removeGame(g), danger: true },
                  ])
                }}
              >
                <span className={`dot ${files ? 'on' : ''}`} aria-hidden />
                <span className="game-name">{g.name}</span>
                <span className="game-meta">{files ? `${files} file${files > 1 ? 's' : ''}` : 'not found'}</span>
              </button>
            )
          })}
          {overview && overview.games.length === 0 && (
            <p className="sidebar-empty">No games yet.</p>
          )}
        </nav>
        <div className="sidebar-foot">
          <UpdateNotice />
          {overview && overview.errors.length > 0 && (
            <details className="plugin-errors">
              <summary>{overview.errors.length} plugin{overview.errors.length > 1 ? 's' : ''} failed to load</summary>
              {overview.errors.map((e) => (
                <div key={e.source} className="plugin-error">
                  <code>{e.source}</code>
                  <p>{e.message}</p>
                </div>
              ))}
            </details>
          )}
          <button className="link" onClick={() => overview && api.openPath(overview.plugins_dir)}>
            Plugins folder
          </button>
          <button className="link" onClick={reloadPlugins}>
            Reload plugins
          </button>
        </div>
      </aside>

      <main className="main">
        {loadError && <div className="banner error">{loadError}</div>}
        {overview && !game && !loadError && (
          <div className="welcome">
            <h1>Add the games you play</h1>
            <p>
              Each game needs a small handler that knows where its saves are and how to read them. Pick yours from the
              catalog; games found on this PC are listed first.
            </p>
            <button className="primary" onClick={() => setManagerOpen(true)}>
              Add games
            </button>
          </div>
        )}
        {game && (
          <>
            <header className="game-header">
              <div>
                <h1>{game.name}</h1>
                <p className="sub">
                  {game.snapshot_count} snapshot{game.snapshot_count === 1 ? '' : 's'}
                  {game.last_snapshot && <> · last {formatTime(game.last_snapshot)}</>}
                  {game.version && <> · plugin v{game.version}</>}
                </p>
              </div>
              <div className="actions">
                <button disabled={busy} onClick={() => snapshotNow(game)}>
                  Snapshot now
                </button>
                {game.steam_app_id && (
                  <button className="primary" disabled={busy} onClick={() => launch(game)}>
                    Snapshot &amp; launch
                  </button>
                )}
              </div>
            </header>

            {game.notes.length > 0 && (
              <ul className="notes">
                {game.notes.map((n) => (
                  <li key={n}>{n}</li>
                ))}
              </ul>
            )}

            <div className="tabs" role="tablist">
              {(
                [
                  ['saves', 'Saves'],
                  ['snapshots', 'Snapshots'],
                  ['launch', 'Launch setup'],
                ] as const
              ).map(([t, label]) => (
                <button key={t} role="tab" aria-selected={tab === t} className={tab === t ? 'active' : ''} onClick={() => setTab(t)}>
                  {label}
                </button>
              ))}
            </div>

            <section className="panel">
              {tab === 'saves' && (
                <SaveEditor key={game.id} game={game} revision={revision} onChanged={changed} toast={toasts.push} />
              )}
              {tab === 'snapshots' && (
                <Snapshots key={game.id} game={game} revision={revision} onChanged={changed} toast={toasts.push} />
              )}
              {tab === 'launch' && <LaunchSetup game={game} toast={toasts.push} />}
            </section>
          </>
        )}
      </main>
      {managerOpen && (
        <PluginManager
          onClose={() => {
            setManagerOpen(false)
            checkCatalog()
          }}
          onSeen={clearAdded}
          onChanged={changed}
          toast={toasts.push}
        />
      )}
      <Toasts items={toasts.items} />
    </div>
  )
}
