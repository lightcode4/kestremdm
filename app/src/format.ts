import type { DownloadTask } from './types';

export const MIB = 1024 * 1024;

export function formatBytes(bytes: number): string {
  if (bytes === 0) return '0 B';
  const units = ['B', 'KB', 'MB', 'GB', 'TB'];
  const i = Math.floor(Math.log(bytes) / Math.log(1024));
  const v = bytes / Math.pow(1024, i);
  // "256.00 MB" reads like a debug dump; drop the padding but keep the detail.
  const n = i >= 2 ? v.toFixed(2).replace(/\.?0+$/, '') : String(Math.round(v));
  return `${n} ${units[i]}`;
}

export function formatSpeed(bps: number): string {
  return `${(bps / MIB).toFixed(1)} MB/s`;
}

/** Remaining time at the current rate, in the same compact style as the speed. */
export function formatEta(seconds: number): string {
  if (!Number.isFinite(seconds) || seconds <= 0) return '—';
  if (seconds < 60) return `${Math.ceil(seconds)}s`;
  if (seconds < 3600) return `${Math.floor(seconds / 60)}m ${String(Math.ceil(seconds % 60)).padStart(2, '0')}s`;
  return `${Math.floor(seconds / 3600)}h ${String(Math.floor((seconds % 3600) / 60)).padStart(2, '0')}m`;
}

export function progressPct(task: DownloadTask): number {
  if (task.status === 'completed') return 100;
  if (!task.totalBytes || task.totalBytes === 0) return 0;
  return Math.min(100, (task.downloadedBytes / task.totalBytes) * 100);
}

/** Links that go to yt-dlp, so a quality has to be chosen first. */
export function looksLikeStream(url: string): boolean {
  const lower = url.toLowerCase();
  return (
    lower.includes('youtube.com') ||
    lower.includes('youtu.be') ||
    lower.includes('vimeo.com') ||
    lower.includes('twitch.tv') ||
    lower.includes('.m3u8') ||
    lower.includes('.mpd')
  );
}
