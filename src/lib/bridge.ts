/**
 * Tauri IPC boundary.
 *
 * Every function here maps one-to-one to a `#[tauri::command]` in
 * `src-tauri/src/commands.rs`. There is no mock fallback: when the desktop
 * backend is not attached (for example when the Vite preview is opened in a
 * plain browser), calls fail with an explicit "backend unavailable" error so
 * the UI never displays invented data.
 */

export const isTauri = (): boolean =>
  typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

export class BackendUnavailableError extends Error {
  constructor() {
    super(
      "Elora's Rust backend is not connected. Launch the desktop app with `npm run tauri dev` (or the built Elora executable) to use real storage data."
    );
    this.name = "BackendUnavailableError";
  }
}

async function invoke<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  if (!isTauri()) {
    throw new BackendUnavailableError();
  }
  const { invoke: tauriInvoke } = await import("@tauri-apps/api/core");
  try {
    return await tauriInvoke<T>(command, args);
  } catch (error) {
    if (typeof error === "string") {
      throw new Error(error);
    }
    if (error instanceof Error) {
      throw error;
    }
    throw new Error(String(error));
  }
}

// ---------------------------------------------------------------------------
// View models (mirror src-tauri/src/dto.rs)
// ---------------------------------------------------------------------------

export type BackendInfo = {
  name: string;
  platform: string;
  removalSupported: boolean;
  note: string;
};

export type CategoryView = {
  key: string;
  name: string;
  bytes: number;
  fileCount: number;
};

export type RootView = {
  id: number;
  scope: string;
  files: number;
  dirs: number;
  bytes: number;
};

export type VolumeView = {
  id: number;
  label: string;
  fileSystem: string;
  media: string;
  confidence: string;
  scanPolicy: string;
  online: boolean;
  readOnly: boolean;
  mountPoint: string | null;
  totalBytes: number;
  availableBytes: number | null;
  usedBytes: number | null;
  lastScannedAt: number | null;
  indexGeneration: number;
  filesIndexed: number;
  indexedBytes: number;
  roots: RootView[];
};

export type VolumeSampleView = {
  capturedAt: number;
  totalBytes: number;
  availableBytes: number;
};

export type Dashboard = {
  generatedAt: number;
  volumes: VolumeView[];
  primaryVolumeId: number | null;
  categories: CategoryView[];
  samples: VolumeSampleView[];
  totalFilesIndexed: number;
  totalIndexedBytes: number;
};

export type HistoryEntry = {
  id: number;
  volumeId: number;
  volumeLabel: string;
  rootId: number;
  rootScope: string;
  startedAt: number;
  finishedAt: number | null;
  recordedAt: number;
  fileCount: number;
  bytes: number;
  skippedDirs: number;
  status: string;
};

export type BrowseEntry = {
  name: string;
  path: string;
  isDir: boolean;
  size: number | null;
  modified: number | null;
  kind: string;
};

export type BrowseView = {
  path: string;
  parent: string | null;
  entries: BrowseEntry[];
  volumeId: number | null;
  relativeScope: string | null;
};

export type ScanProgressView = {
  volumeId: number;
  files: number;
  dirs: number;
  bytes: number;
  skipped: number;
};

export type ScanResult = {
  volumeId: number;
  volumeLabel: string;
  mountPoint: string;
  scope: string;
  rootId: number;
  scanId: number;
  firstScan: boolean;
  files: number;
  dirs: number;
  totalBytes: number;
  skippedDirs: number;
  skippedFiles: number;
  skippedPaths: string[];
  changes: { added: number; removed: number; modified: number };
  durationMs: number;
  cancelled: boolean;
};

export type AnalysisProgressView = {
  phase: string;
  rootId: number | null;
  scope: string | null;
  stage: string | null;
  filesDone: number;
  filesTotal: number;
  bytesRead: number;
};

export type FreshnessView = {
  lastScannedAt: number | null;
  ageSecs: number | null;
  stale: boolean;
};

export type TotalsView = {
  fileCount: number;
  dirCount: number;
  bytes: number;
};

export type DirectorySizeView = { path: string; bytes: number; files: number };

export type OutlierView = {
  kind: string;
  path: string;
  bytes: number;
  category: string | null;
  robustScore: number;
};

export type GrowthView = {
  bytesPerDay: number | null;
  spanSecs: number;
  sampleCount: number;
  partial: boolean;
  unknownReason: string | null;
  hasSkippedDirs: boolean;
};

export type ForecastView = {
  state: string;
  daysToFull: number | null;
  forecastAt: number | null;
  basis: string | null;
  bytesPerDay: number | null;
  availableBytes: number | null;
  sampleAt: number | null;
  confidence: number;
  partial: boolean;
  stale: boolean;
};

export type EvidenceView =
  | { kind: "size_bytes"; bytes: number }
  | { kind: "category"; category: string }
  | { kind: "modified_at"; seconds: number }
  | { kind: "age_secs"; seconds: number }
  | { kind: "scan_age_secs"; seconds: number }
  | { kind: "hash"; hash: string }
  | { kind: "copy_count"; count: number }
  | { kind: "aliases"; count: number }
  | { kind: "keeper"; path: string }
  | { kind: "file_count"; count: number };

export type RecommendationView = {
  key: string;
  ruleId: string;
  volumeId: number;
  title: string;
  path: string;
  relatedPaths: string[];
  duplicateHash: string | null;
  reclaimableBytes: number;
  confidence: number;
  risk: number;
  score: number;
  stale: boolean;
  evidence: EvidenceView[];
  selectable: boolean;
  note: string | null;
};

export type DuplicateCopyView = {
  path: string;
  alsoLinked: string[];
  modified: number | null;
  action: string;
  selectable: boolean;
  reason: string | null;
  size: number;
};

export type DuplicateGroupView = {
  volumeId: number;
  rootId: number;
  rootScope: string;
  hash: string;
  size: number;
  reclaimableBytes: number;
  keeper: string | null;
  copies: DuplicateCopyView[];
  note: string | null;
};

export type VolumeAnalysisView = {
  volume: VolumeView;
  freshness: FreshnessView;
  analyzed: boolean;
  skipReason: string | null;
  totals: TotalsView | null;
  categories: CategoryView[];
  largestDirectories: DirectorySizeView[];
  outliers: OutlierView[];
  growth: GrowthView | null;
  forecast: ForecastView | null;
  recommendations: RecommendationView[];
  duplicateGroups: DuplicateGroupView[];
};

export type AnalysisView = {
  generatedAt: number;
  includeDuplicates: boolean;
  volumes: VolumeAnalysisView[];
  recommendationCount: number;
};

export type CleanupSelection = {
  volumeId: number;
  kind: "recommendation" | "duplicate_copy";
  ruleId?: string;
  path?: string;
  duplicateHash?: string;
  groupHash?: string;
  copyPath?: string;
};

export type CleanupRequest = {
  volumeId: number;
  mode: "recycle_bin" | "permanent_delete";
  selections: CleanupSelection[];
};

export type CleanupPlanItemView = {
  index: number;
  originKind: string;
  originDetail: string;
  paths: string[];
  relativePaths: string[];
  size: number | null;
  modified: number | null;
  contentHash: string | null;
  keeper: string | null;
  status: string;
  blockReason: string | null;
};

export type CleanupPlanView = {
  volumeId: number;
  mountPoint: string;
  mode: string;
  indexGeneration: number;
  ready: boolean;
  status: string;
  skipReason: string | null;
  scopes: string[];
  selectedCount: number;
  itemCount: number;
  items: CleanupPlanItemView[];
};

export type PathResultView = {
  path: string;
  outcome: string;
  destination: string | null;
  message: string | null;
};

export type ItemResultView = {
  index: number;
  verdict: string;
  blockReason: string | null;
  refusal: string | null;
  observedSize: number | null;
  observedModified: number | null;
  paths: PathResultView[];
};

export type CleanupSummaryView = {
  verified: number;
  completed: number;
  partial: number;
  failed: number;
  blocked: number;
  skipped: number;
};

export type CleanupResult = {
  dryRun: boolean;
  operationId: string;
  mode: string;
  refusal: string | null;
  affectedBytes: number;
  items: ItemResultView[];
  plan: CleanupPlanView;
  backend: BackendInfo;
  auditPath: string | null;
  summary: CleanupSummaryView;
};

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

export const getBackendStatus = () => invoke<BackendInfo>("get_backend_status");
export const getDashboard = () => invoke<Dashboard>("get_dashboard");
export const getHistory = () => invoke<HistoryEntry[]>("get_history");
export const browseDirectory = (path?: string) =>
  invoke<BrowseView>("browse_directory", { path: path ?? null });
export const startScan = (path?: string) =>
  invoke<ScanResult>("start_scan", { path: path ?? null });
export const cancelScan = () => invoke<null>("cancel_scan");
export const runAnalysis = (includeDuplicates: boolean) =>
  invoke<AnalysisView>("run_analysis", { includeDuplicates });
export const cancelAnalysis = () => invoke<null>("cancel_analysis");
export const getCachedAnalysis = () =>
  invoke<AnalysisView | null>("get_cached_analysis");
export const previewCleanup = (request: CleanupRequest) =>
  invoke<CleanupResult>("preview_cleanup", { request });
export const executeCleanup = (request: CleanupRequest) =>
  invoke<CleanupResult>("execute_cleanup", { request });

// ---------------------------------------------------------------------------
// Events
// ---------------------------------------------------------------------------

export async function listenScanProgress(
  handler: (progress: ScanProgressView) => void
): Promise<() => void> {
  if (!isTauri()) {
    return () => {};
  }
  const { listen } = await import("@tauri-apps/api/event");
  return listen<ScanProgressView>("scan-progress", (event) => handler(event.payload));
}

export async function listenAnalysisProgress(
  handler: (progress: AnalysisProgressView) => void
): Promise<() => void> {
  if (!isTauri()) {
    return () => {};
  }
  const { listen } = await import("@tauri-apps/api/event");
  return listen<AnalysisProgressView>("analysis-progress", (event) => handler(event.payload));
}
