export type DownloadStatus =
  | 'queued'
  | 'active'
  | 'paused'
  | 'verifying'
  | 'completed'
  | 'failed';

export type DownloadKind = 'http' | 'stream' | 'torrent';

export interface SegmentState {
  index: number;
  startByte: number;
  endByte: number;
  downloadedBytes: number;
  speedBps: number;
  completed: boolean;
  retries: number;
  stolen: boolean;
  ttfbMs: number | null;
  lastError: string | null;
  netMs: number;
  diskMs: number;
  throttleMs: number;
}

export type Bottleneck =
  | 'speedCap'
  | 'callMode'
  | 'disk'
  | 'serverPushback'
  | 'singleConnection'
  | 'perConnectionCap'
  | 'slowServer'
  | 'network'
  | 'measuring';

export interface Diagnosis {
  bottleneck: Bottleneck;
  headline: string;
  facts: string[];
  activeConnections: number;
  throttledConnections: number;
  medianTtfbMs: number | null;
  networkPct: number;
  diskPct: number;
  throttlePct: number;
}

export interface RoutingRule {
  id: string;
  name: string;
  enabled: boolean;
  domainContains: string | null;
  extensions: string[];
  destinationDir: string;
  autoExtract: boolean;
  trashArchive: boolean;
  postCommand: string | null;
}

export interface RssFeed {
  id: string;
  name: string;
  url: string;
  filterContains: string | null;
  enabled: boolean;
  lastChecked: string | null;
}

export interface GrabbedLink {
  url: string;
  filename: string;
  extension: string;
  category: string;
}

export interface UrlProbeResult {
  url: string;
  filename: string;
  host: string;
  totalBytes: number | null;
  resumable: boolean;
  contentType: string | null;
  isStream: boolean;
}

export interface UpdateCheckResult {
  currentVersion: string;
  latestVersion: string;
  updateAvailable: boolean;
  releaseUrl: string;
}

/**
 * What "system" resolved to. Read from the OS when Settings opens: `url` is what
 * will be used, `pac` is a setting we can see but cannot execute.
 */
export interface DetectedProxy {
  url: string | null;
  bypass: string | null;
  pac: string | null;
  /** Where the answer came from, e.g. "macOS network settings". */
  source: string;
}

export interface DiskUsage {
  /** Bytes the volume will still accept. */
  free: number;
  /** Bytes the volume holds in total. */
  total: number;
  /** The folder the numbers describe (the download root or a rule's destination). */
  path: string;
}

export interface QueueConfig {
  maxConcurrentDownloads: number;
  maxPerHost: number;
  scheduleStartHour: number | null;
  scheduleEndHour: number | null;
}

export interface DownloadTask {
  /** This download's own route: absent = Settings, "direct" = no proxy at all. */
  proxy?: string | null;
  id: string;
  url: string;
  mirrors: string[];
  filename: string;
  host: string;
  destination: string;
  fileExists: boolean;
  totalBytes: number | null;
  downloadedBytes: number;
  speedBps: number;
  resumable: boolean;
  status: DownloadStatus;
  kind: DownloadKind;
  segments: SegmentState[];
  formatId: string | null;
  matchedRuleId: string | null;
  pipelineNote: string | null;
  peers: number | null;
  sha256: string | null;
  expectedSha256: string | null;
  error: string | null;
  createdAt: string;
  updatedAt: string;
}

export interface StreamFormat {
  formatId: string;
  label: string;
  ext: string;
  resolution: string | null;
  filesizeApprox: number | null;
}

export interface StreamProbeResult {
  url: string;
  title: string;
  host: string;
  durationSecs: number | null;
  formats: StreamFormat[];
}

export interface SidecarStatus {
  ytDlpAvailable: boolean;
  ytDlpPath?: string | null;
  ffmpegAvailable: boolean;
  ffmpegPath?: string | null;
  torrentBackend: string | null;
}

/** One decision the throughput probe made on a host. `from` and `to` are
 * connection counts; `engage` is the probe starting, `keep` the smaller pool
 * winning, `revert` the larger pool winning. */
export interface ProbeEventView {
  kind: "engage" | "keep" | "revert";
  from: number;
  to: number;
  bwBps: number;
}

/** What the throughput probe is doing on a host: it halves the socket count for
 * 700 ms and keeps the smaller pool when the rate holds. */
export interface ProbeView {
  phase: "warm" | "baseline" | "probing" | "trusted";
  yieldCap: number;
  probes: number;
  ceiling: number;
  max: number;
  bwBps: number;
  /** Newest last, at most four. */
  history: ProbeEventView[];
}

/** How many sockets the engine will open to one host right now, and how many are
 * open. Present only for hosts that have been tried. */
export interface HostBudgetView {
  limit: number;
  inFlight: number;
  probe?: ProbeView;
}

export interface TelemetrySnapshot {
  totalSpeedBps: number;
  activeDownloads: number;
  activeSockets: number;
  speedLimitBps: number | null;
  userSpeedLimitBps: number | null;
  callMode: boolean;
  autoCallMode: boolean;
  detectedCallApp: string | null;
  bridgePort: number;
  bridgeListening: boolean;
  bridgeError: string | null;
  /** Saved settings could not be loaded at startup; the engine is on defaults. */
  settingsError?: string | null;
  /** Stop Queue: queued downloads wait until released. Running ones carry on. */
  queueHeld?: boolean;
  /** null/"system" = follow the OS; otherwise the proxy URL every request uses. */
  proxy?: string | null;
  /** Browser yt-dlp borrows cookies from, or null for none. */
  streamCookieBrowser?: string | null;
  /** Playlist URLs mean the whole list. */
  streamPlaylist?: boolean;
  bridgeToken: string;
  sidecars: SidecarStatus;
  queueConfig: QueueConfig;
  rules: RoutingRule[];
  rssFeeds: RssFeed[];
  downloads: DownloadTask[];
  diagnoses: Record<string, Diagnosis>;
  hostBudgets?: Record<string, HostBudgetView>;
}

/** Result of one real request through a route (`test_route`). */
export interface RouteTest {
  /** What the route resolved to; `system` has already been read from the OS. */
  via: string;
  /** The host that was contacted, so it is clear who saw the request. */
  target: string;
  ok: boolean;
  status: number | null;
  ms: number;
  error: string | null;
}
