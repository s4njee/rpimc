import type { FileEntry } from '../api/generated/FileEntry';
import type { ShareEntry } from '../api/generated/ShareEntry';
import { clock } from '../movies/model';

/** Resume points nearer the start than this are not offered (as the player). */
const MIN_RESUME_S = 30;

/** A folder being shown: a share and the path below it ('' at its top). */
export interface Place {
  share: ShareEntry;
  path: string;
}

export const childPath = (path: string, name: string) => (path ? `${path}/${name}` : name);

/** Where Back goes, and the row to land on there; null place: the share list. */
export function parentOf(place: Place): { place: Place | null; name: string } {
  if (!place.path) return { place: null, name: place.share.id };
  const at = place.path.lastIndexOf('/');
  return { place: { share: place.share, path: at < 0 ? '' : place.path.slice(0, at) }, name: place.path.slice(at + 1) };
}

export const resumeAt = (f: FileEntry): number | null =>
  f.kind === 'video' && !f.watched && f.position_s >= MIN_RESUME_S ? f.position_s : null;

export function size(bytes: number): string {
  const gb = bytes / 1e9;
  if (gb >= 1) return `${gb.toFixed(1)} GB`;
  return `${Math.max(1, Math.round(bytes / 1e6))} MB`;
}

/** One line of the screen, whichever kind of thing it is. */
export interface Row {
  /** Stable across refreshes: the share's id or the entry's name. */
  key: string;
  icon: 'share' | 'folder' | 'video';
  title: string;
  meta: string;
  action: string;
  watched: boolean;
  /** Share watched, for a resume bar; null for none. */
  progress: number | null;
}

export function shareRow(s: ShareEntry): Row {
  return {
    key: s.id,
    icon: 'share',
    title: s.protocol === 'nfs' ? s.remote : s.name,
    meta: `${s.server} · ${s.protocol.toUpperCase()}`,
    action: 'Open',
    watched: false,
    progress: null,
  };
}

export function fileRow(f: FileEntry): Row {
  const at = resumeAt(f);
  const folder = f.kind === 'folder';
  return {
    key: f.name,
    icon: f.kind,
    title: f.name,
    meta: folder ? '' : size(f.size),
    action: folder ? 'Open' : at !== null ? `▶ Resume ${clock(at)}` : '▶ Play',
    watched: f.watched,
    progress: at !== null && f.duration_s ? Math.min(1, at / f.duration_s) : null,
  };
}
