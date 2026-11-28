import { writeText } from '@tauri-apps/plugin-clipboard-manager'
import type { GameInfo } from '../api'
import type { PushToast } from './Toasts'

export function LaunchSetup({ game, toast }: { game: GameInfo; toast: PushToast }) {
  async function copy() {
    await writeText(game.launch_option)
    toast('Launch option copied')
  }

  return (
    <div className="launch">
      <h2>Snapshot on every launch</h2>
      <p>
        Put this in the game's Steam launch options (Library → right-click {game.name} → Properties → General →
        Launch options). Steam then starts Save Manager in front of the game: it snapshots the saves, runs the game,
        waits for it to close and snapshots again. Nothing opens on screen.
      </p>
      <div className="copy-row">
        <code className="launch-option">{game.launch_option}</code>
        <button onClick={copy}>Copy</button>
      </div>
      <p className="hint">
        The path points at this copy of the app. If you move or reinstall it, copy the option again. If a snapshot
        fails, the game still starts; the reason goes to <code>launch.log</code> in the data folder.
      </p>

      <h2>Without Steam</h2>
      <p>For a game started some other way, wrap its executable the same way:</p>
      <code className="launch-option block">
        {game.launch_option.replace('%command%', '"C:\\path\\to\\game.exe"')}
      </code>

      <h2>Where saves are looked for</h2>
      <table className="patterns">
        <tbody>
          {game.saves.map((s) => (
            <tr key={s.id}>
              <th>{s.label}</th>
              <td>
                {s.patterns.map((p) => (
                  <code key={p}>{p}</code>
                ))}
              </td>
              <td className="pipeline">{s.pipeline.length ? s.pipeline.join(' → ') : 'raw bytes'}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  )
}
