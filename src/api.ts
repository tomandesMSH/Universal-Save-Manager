import { invoke } from '@tauri-apps/api/core'

export type FileInfo = {
  path: string
  instance: string
  size: number
  modified: number | null
}

export type SaveInfo = {
  id: string
  label: string
  kind: 'bytes' | 'text' | 'json'
  pipeline: string[]
  patterns: string[]
  files: FileInfo[]
}

export type GameInfo = {
  id: string
  name: string
  steam_app_id: number | null
  version: string | null
  notes: string[]
  source: string
  saves: SaveInfo[]
  snapshot_count: number
  last_snapshot: number | null
  launch_option: string
}

export type PluginError = { source: string; message: string }

export type Overview = {
  games: GameInfo[]
  errors: PluginError[]
  plugins_dir: string
  data_dir: string
}

export type FieldValue = {
  label: string
  /** JSON path; empty for regex fields of text saves */
  path: string
  regex?: string
  /** path or regex: what an update names the field by */
  key: string
  type: 'int' | 'float' | 'bool' | 'string' | 'json' | 'choice'
  options?: Record<string, string>
  warning: string | null
  group: string | null
  value: string | null
}

export type LoadedSave = {
  path: string
  size: number
  raw_base64: string
  kind: 'bytes' | 'text' | 'json'
  text: string | null
  decode_error: string | null
  lossless: boolean | null
  lossless_note: string | null
  fields: FieldValue[]
  decoded_base64: string | null
}

export type SnapshotInfo = {
  id: string
  short_id: string
  parent_id: string | null
  label: string
  kind: 'manual' | 'pre-launch' | 'post-session' | 'pre-edit' | 'pre-restore' | string
  time: number
  changed: string[]
  note: string | null
  pinned: boolean
}

export type Change = {
  path: string
  kind: 'added' | 'removed' | 'changed'
  old: string | null
  new: string | null
}

export type FileDiff = {
  repo_path: string
  real_path: string
  save_id: string
  save_label: string
  status: 'added' | 'removed' | 'modified'
  changes: Change[] | null
  truncated: boolean
  bytes: {
    old_size: number
    new_size: number
    changed_bytes: number
    ranges: { offset: number; old_hex: string; new_hex: string }[]
  } | null
  note: string | null
}

export type Edit =
  | { mode: 'text'; text: string }
  | { mode: 'fields'; updates: { path: string; value: string }[] }
  | { mode: 'raw'; base64: string }
  | { mode: 'bytes'; base64: string }

export type WriteResult = { backup: SnapshotInfo | null; bytes_written: number }

export const api = {
  overview: () => invoke<Overview>('overview'),
  reloadPlugins: () => invoke<void>('reload_plugins'),
  loadSave: (game: string, save: string, path: string) =>
    invoke<LoadedSave>('load_save', { game, save, path }),
  writeSave: (game: string, save: string, path: string, edit: Edit) =>
    invoke<WriteResult>('write_save', { game, save, path, edit }),
  takeSnapshot: (game: string, label?: string) =>
    invoke<SnapshotInfo | null>('take_snapshot', { game, label: label ?? null }),
  listSnapshots: (game: string) => invoke<SnapshotInfo[]>('list_snapshots', { game }),
  exportSnapshot: (game: string, id: string, dest: string) => invoke<number>('export_snapshot', { game, id, dest }),
  importSnapshot: (game: string, src: string) => invoke<SnapshotInfo | null>('import_snapshot', { game, src }),
  setSnapshotMeta: (game: string, id: string, note: string | null, pinned: boolean) =>
    invoke<SnapshotInfo>('set_snapshot_meta', { game, id, note, pinned }),
  diff: (game: string, base: string | null, target: string | null) =>
    invoke<FileDiff[]>('diff_states', { game, base, target }),
  restore: (game: string, id: string) =>
    invoke<{ backup: SnapshotInfo | null; files: number }>('restore_snapshot', { game, id }),
  launch: (game: string) => invoke<SnapshotInfo | null>('launch_game', { game }),
  openPath: (path: string) => invoke<void>('open_path', { path }),
}

export function b64ToBytes(b64: string): Uint8Array {
  const bin = atob(b64)
  const out = new Uint8Array(bin.length)
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i)
  return out
}

export function bytesToB64(bytes: Uint8Array): string {
  let s = ''
  const chunk = 0x8000
  for (let i = 0; i < bytes.length; i += chunk) {
    s += String.fromCharCode(...bytes.subarray(i, i + chunk))
  }
  return btoa(s)
}

export function errorText(e: unknown): string {
  return typeof e === 'string' ? e : e instanceof Error ? e.message : JSON.stringify(e)
}

export function formatSize(n: number): string {
  if (n < 1024) return `${n} B`
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`
  return `${(n / 1024 / 1024).toFixed(1)} MB`
}

export function formatTime(secs: number): string {
  const d = new Date(secs * 1000)
  const diff = (Date.now() - d.getTime()) / 1000
  if (diff < 60) return 'just now'
  if (diff < 3600) return `${Math.floor(diff / 60)} min ago`
  if (diff < 86400 && d.getDate() === new Date().getDate()) {
    return `today ${d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })}`
  }
  return d.toLocaleString([], { dateStyle: 'medium', timeStyle: 'short' })
}

export const KIND_LABEL: Record<string, string> = {
  manual: 'Manual',
  'pre-launch': 'Before launch',
  'post-session': 'After session',
  'pre-edit': 'Before edit',
  'pre-restore': 'Before restore',
  imported: 'Imported',
}

export type CatalogItem = {
  id: string
  name: string
  version: string
  description: string | null
  steam_app_id: number | null
  file: string
  installed_version: string | null
  min_app_version: string | null
  compatible: boolean
  update_available: boolean
  detected: boolean
}

export type Catalog = { url: string; repo: string; items: CatalogItem[] }

export const catalogApi = {
  list: () => invoke<Catalog>('catalog_list'),
  install: (id: string) => invoke<{ id: string; name: string; version: string }>('catalog_install', { id }),
  uninstall: (id: string) => invoke<void>('plugin_uninstall', { id }),
  openUrl: (url: string) => invoke<void>('open_url', { url }),
}

// Catalog entries the user has already seen, to mark new games.
const SEEN_KEY = 'usm.seenPlugins'

export function seenPlugins(): Set<string> | null {
  const raw = localStorage.getItem(SEEN_KEY)
  return raw ? new Set(JSON.parse(raw) as string[]) : null
}

export function markPluginsSeen(ids: string[]) {
  const seen = seenPlugins() ?? new Set<string>()
  ids.forEach((id) => seen.add(id))
  localStorage.setItem(SEEN_KEY, JSON.stringify([...seen]))
}
