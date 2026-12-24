import type { DownloadTask, TelemetrySnapshot } from './types';

/* What both views agree on: what kind of file a download is, where a queued
   one stands, and how the list is ordered and grouped by day. */

/* What a download is, by extension: the library rail groups by this. */
export type Kind = 'video' | 'music' | 'archives' | 'apps' | 'documents' | 'images' | 'other';
export const KINDS: { id: Kind; label: string; exts: string[] }[] = [
  { id: 'video', label: 'Video', exts: ['mp4', 'mkv', 'webm', 'mov', 'avi', 'm4v', 'flv', 'wmv', 'ts', 'm2ts'] },
  { id: 'music', label: 'Music', exts: ['mp3', 'flac', 'wav', 'm4a', 'ogg', 'opus', 'aac', 'aiff'] },
  { id: 'archives', label: 'Archives', exts: ['zip', 'rar', '7z', 'gz', 'tgz', 'xz', 'tar', 'bz2', 'zst'] },
  { id: 'apps', label: 'Apps & ISOs', exts: ['exe', 'msi', 'dmg', 'pkg', 'deb', 'rpm', 'apk', 'appimage', 'iso', 'img'] },
  { id: 'documents', label: 'Documents', exts: ['pdf', 'doc', 'docx', 'xls', 'xlsx', 'ppt', 'pptx', 'txt', 'epub', 'md', 'csv', 'odt', 'rtf'] },
  { id: 'images', label: 'Images', exts: ['jpg', 'jpeg', 'png', 'gif', 'webp', 'svg', 'heic', 'avif', 'tiff'] },
  { id: 'other', label: 'Other', exts: [] },
];

export function kindOf(d: DownloadTask): Kind {
  const ext = d.filename.split('.').pop()?.toLowerCase() ?? '';
  const k = KINDS.find((x) => x.exts.includes(ext));
  if (k) return k.id;
  return d.kind === 'stream' ? 'video' : 'other';
}

/** Bytes a download holds on disk right now. */
export function bytesOf(d: DownloadTask): number {
  return d.status === 'completed' ? (d.totalBytes ?? d.downloadedBytes) : d.downloadedBytes;
}

export type Sort = 'newest' | 'oldest' | 'name' | 'size';
export const SORTS: { id: Sort; label: string }[] = [
  { id: 'newest', label: 'Newest first' },
  { id: 'oldest', label: 'Oldest first' },
  { id: 'name', label: 'Name' },
  { id: 'size', label: 'Largest first' },
];

export const pad2 = (n: number) => String(n).padStart(2, '0');

/** Active hours, as the engine reads them: local time, end hour exclusive, may wrap past midnight. */
export function scheduleState(start: number | null, end: number | null) {
  if (start === null || end === null) return { open: true, text: 'Runs any time', start: null };
  const h = new Date().getHours();
  const open = start <= end ? h >= start && h < end : h >= start || h < end;
  return {
    open,
    text: `Runs ${pad2(start)}:00–${pad2(end)}:00${open ? '' : ` · starts at ${pad2(start)}:00`}`,
    start,
  };
}

export function ordinal(n: number): string {
  const s = n % 100 >= 11 && n % 100 <= 13 ? 'th' : ['th', 'st', 'nd', 'rd'][n % 10] ?? 'th';
  return `${n}${s}`;
}

export function dayKey(iso: string): string {
  const d = new Date(iso);
  return `${d.getFullYear()}-${d.getMonth()}-${d.getDate()}`;
}

export function dayLabel(iso: string): string {
  const d = new Date(iso);
  const today = new Date();
  const yesterday = new Date();
  yesterday.setDate(today.getDate() - 1);
  if (dayKey(iso) === dayKey(today.toISOString())) return 'Today';
  if (dayKey(iso) === dayKey(yesterday.toISOString())) return 'Yesterday';
  return d.toLocaleDateString(undefined, {
    weekday: 'short',
    day: 'numeric',
    month: 'short',
    year: d.getFullYear() === today.getFullYear() ? undefined : 'numeric',
  });
}

export function clock(iso: string): string {
  return new Date(iso).toLocaleTimeString(undefined, { hour: '2-digit', minute: '2-digit' });
}

/** Per-kind count and bytes, for the library list and the storage strip. Empty kinds are left out. */
export function libraryStats(downloads: DownloadTask[]) {
  const stats = KINDS.map((k) => ({ ...k, count: 0, bytes: 0 }));
  let bytes = 0;
  for (const d of downloads) {
    const s = stats.find((x) => x.id === kindOf(d))!;
    s.count += 1;
    s.bytes += bytesOf(d);
    bytes += bytesOf(d);
  }
  return { stats: stats.filter((s) => s.count > 0), bytes };
}

const BY: Record<Sort, (a: DownloadTask, b: DownloadTask) => number> = {
  newest: (a, b) => b.createdAt.localeCompare(a.createdAt),
  oldest: (a, b) => a.createdAt.localeCompare(b.createdAt),
  name: (a, b) => a.filename.localeCompare(b.filename, undefined, { numeric: true, sensitivity: 'base' }),
  size: (a, b) => (b.totalBytes ?? b.downloadedBytes) - (a.totalBytes ?? a.downloadedBytes),
};

export function sortDownloads(list: DownloadTask[], sort: Sort): DownloadTask[] {
  return [...list].sort(BY[sort]);
}

/** Day groups while the list is in date order; one unlabelled group otherwise. */
export function groupByDay(rows: DownloadTask[], sort: Sort) {
  if (sort !== 'newest' && sort !== 'oldest') return [{ key: 'all', label: null as string | null, rows, bytes: sumBytes(rows) }];
  const out: { key: string; label: string | null; rows: DownloadTask[]; bytes: number }[] = [];
  for (const d of rows) {
    const key = dayKey(d.createdAt);
    if (out.length === 0 || out[out.length - 1].key !== key)
      out.push({ key, label: dayLabel(d.createdAt), rows: [], bytes: 0 });
    const g = out[out.length - 1];
    g.rows.push(d);
    g.bytes += bytesOf(d);
  }
  return out;
}

/** What a set of rows is worth on disk. A failed row that got 25 of 100 MB counts 25, not 100. */
export function sumBytes(rows: DownloadTask[]): number {
  return rows.reduce((n, d) => n + bytesOf(d), 0);
}

export function queueSchedule(snapshot: TelemetrySnapshot) {
  return scheduleState(snapshot.queueConfig.scheduleStartHour, snapshot.queueConfig.scheduleEndHour);
}

/** Where each queued download stands. The engine starts them oldest first (skipping a
    server already at its limit), only inside the active hours, and not while held. */
export function queueLines(downloads: DownloadTask[], schedule: ReturnType<typeof scheduleState>, held: boolean) {
  const line: Record<string, string> = {};
  downloads
    .filter((d) => d.status === 'queued')
    .sort((a, b) => a.createdAt.localeCompare(b.createdAt))
    .forEach((d, i) => {
      line[d.id] = held
        ? `Held · ${i === 0 ? 'next' : ordinal(i + 1)}`
        : !schedule.open && schedule.start !== null
          ? `Starts ${pad2(schedule.start)}:00`
          : i === 0 ? 'Next' : `${ordinal(i + 1)} in line`;
    });
  return line;
}
