import type { FileDiff } from '../api'

function fileName(p: string) {
  return p.split(/[\\/]/).pop() ?? p
}

export function DiffView({ files, emptyText }: { files: FileDiff[]; emptyText: string }) {
  if (!files.length) return <p className="empty small">{emptyText}</p>
  return (
    <div className="diff">
      {files.map((f) => (
        <details key={f.repo_path} className="diff-file" open={files.length <= 3}>
          <summary>
            <span className={`status s-${f.status}`}>{f.status}</span>
            <span className="diff-name">{fileName(f.real_path)}</span>
            <span className="diff-save">{f.save_label}</span>
            <span className="diff-count">
              {f.changes
                ? `${f.changes.length}${f.truncated ? '+' : ''} change${f.changes.length === 1 ? '' : 's'}`
                : f.bytes
                  ? `${f.bytes.changed_bytes} byte${f.bytes.changed_bytes === 1 ? '' : 's'}`
                  : ''}
            </span>
          </summary>
          <p className="diff-path mono">{f.real_path}</p>
          {f.note && <p className="hint">{f.note}. Showing bytes instead.</p>}
          {f.changes && (
            <table className="changes">
              <thead>
                <tr>
                  <th>Path</th>
                  <th>Before</th>
                  <th>After</th>
                </tr>
              </thead>
              <tbody>
                {f.changes.map((c, i) => (
                  <tr key={i} className={`c-${c.kind}`}>
                    <td className="mono">{c.path}</td>
                    <td className="mono old">{c.old ?? ''}</td>
                    <td className="mono new">{c.new ?? ''}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
          {f.truncated && <p className="hint">Only the first 2000 changes are shown.</p>}
          {f.bytes && (
            <>
              <p className="hint">
                {f.bytes.old_size.toLocaleString()} → {f.bytes.new_size.toLocaleString()} bytes
              </p>
              <table className="changes">
                <thead>
                  <tr>
                    <th>Offset</th>
                    <th>Before</th>
                    <th>After</th>
                  </tr>
                </thead>
                <tbody>
                  {f.bytes.ranges.map((r) => (
                    <tr key={r.offset}>
                      <td className="mono">0x{r.offset.toString(16).toUpperCase()}</td>
                      <td className="mono old">{r.old_hex}</td>
                      <td className="mono new">{r.new_hex}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </>
          )}
        </details>
      ))}
    </div>
  )
}
