import { useEffect, useState } from 'react'
import { check, type Update } from '@tauri-apps/plugin-updater'
import { relaunch } from '@tauri-apps/plugin-process'
import { errorText } from '../api'

/** Checks GitHub Releases once at startup and offers the new version. */
export function UpdateNotice() {
  const [update, setUpdate] = useState<Update | null>(null)
  const [state, setState] = useState<'idle' | 'downloading' | 'error'>('idle')
  const [progress, setProgress] = useState<number | null>(null)
  const [error, setError] = useState<string | null>(null)

  useEffect(() => {
    // Offline, no release yet, or a dev build: stay quiet.
    check()
      .then((u) => u && setUpdate(u))
      .catch(() => {})
  }, [])

  if (!update) return null

  async function install(u: Update) {
    setState('downloading')
    let total = 0
    let done = 0
    try {
      await u.downloadAndInstall((e) => {
        if (e.event === 'Started') total = e.data.contentLength ?? 0
        if (e.event === 'Progress') {
          done += e.data.chunkLength
          if (total) setProgress(Math.round((done / total) * 100))
        }
      })
      await relaunch()
    } catch (e) {
      setState('error')
      setError(errorText(e))
    }
  }

  return (
    <div className="update">
      <span>Version {update.version} is available</span>
      {state === 'error' && <span className="inline-error">{error}</span>}
      <button className="primary" disabled={state === 'downloading'} onClick={() => install(update)}>
        {state === 'downloading' ? `Downloading${progress !== null ? ` ${progress}%` : '…'}` : 'Install and restart'}
      </button>
    </div>
  )
}
