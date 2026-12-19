import { useCallback, useEffect, useMemo, useState } from "react";
import type { LucideIcon } from "lucide-react";
import {
  Activity, AlertTriangle, ArrowDownRight, ArrowLeft, ArrowUpRight, BarChart3, CheckCircle2,
  ChevronDown, ChevronRight, CircleHelp, Clock3, Database, FileSearch, Folder, FolderOpen,
  HardDrive, History, LayoutDashboard, Moon, MoreHorizontal, Play, RefreshCw, Search, Settings2,
  ShieldCheck, Sparkles, Sun, Trash2, X
} from "lucide-react";
import {
  BackendUnavailableError, browseDirectory, cancelAnalysis, cancelScan, executeCleanup,
  getBackendStatus, getCachedAnalysis, getDashboard, getHistory, isTauri, listenAnalysisProgress,
  listenScanProgress, previewCleanup, runAnalysis, startScan
} from "./lib/bridge";
import type {
  AnalysisProgressView, AnalysisView, BackendInfo, BrowseView, CleanupRequest, CleanupResult,
  CleanupSelection, Dashboard, DuplicateGroupView, EvidenceView, HistoryEntry, RecommendationView,
  ScanProgressView, VolumeAnalysisView, VolumeView
} from "./lib/bridge";
import {
  BLOCK_REASON_LABELS, CATEGORY_COLORS, REFUSAL_LABELS, RULE_LABELS, RULE_TITLES,
  SKIP_REASON_LABELS, basename, errorMessage, formatBytes, formatDate, formatDateTime,
  formatDuration, formatNumber, formatRelativeAge, humanizeCode
} from "./lib/format";
import { useI18n } from "./lib/I18nContext";
import { LanguageSwitch } from "./lib/LanguageSwitch";

type Page = "Overview" | "Drives" | "Analysis" | "Recommendations" | "History" | "Cleanup";

const nav: { name: Page; icon: LucideIcon }[] = [
  { name: "Overview", icon: LayoutDashboard },
  { name: "Drives", icon: HardDrive },
  { name: "Analysis", icon: BarChart3 },
  { name: "Recommendations", icon: Sparkles },
  { name: "History", icon: History },
  { name: "Cleanup", icon: Trash2 }
];

type Notice = { kind: "info" | "error" | "success"; text: string };
type SelectionEntry = {
  key: string;
  volumeId: number;
  label: string;
  detail: string;
  size: number;
  selection: CleanupSelection;
};

const METADATA_WARNING =
  "Windows Recycle Bin backend is not implemented in this build; execution fails closed and removes nothing.";

function duplicateKey(volumeId: number, groupHash: string, copyPath: string): string {
  return `dup:${volumeId}:${groupHash}:${copyPath}`;
}

function App() {
  const { t } = useI18n();
  const [page, setPage] = useState<Page>("Overview");
  const [dark, setDark] = useState(false);
  const [booted, setBooted] = useState(false);
  const [backend, setBackend] = useState<BackendInfo | null>(null);
  const [backendError, setBackendError] = useState<string | null>(null);
  const [dashboard, setDashboard] = useState<Dashboard | null>(null);
  const [history, setHistory] = useState<HistoryEntry[]>([]);
  const [analysis, setAnalysis] = useState<AnalysisView | null>(null);
  const [notice, setNotice] = useState<Notice | null>(null);
  const [scanning, setScanning] = useState(false);
  const [scanProgress, setScanProgress] = useState<ScanProgressView | null>(null);
  const [analysisRunning, setAnalysisRunning] = useState(false);
  const [analysisProgress, setAnalysisProgress] = useState<AnalysisProgressView | null>(null);
  const [includeDuplicates, setIncludeDuplicates] = useState(true);
  const [selected, setSelected] = useState<Record<string, SelectionEntry>>({});
  const [cleanupOpen, setCleanupOpen] = useState(false);
  const [browseOpen, setBrowseOpen] = useState(false);

  const refreshData = useCallback(async () => {
    if (!isTauri()) return;
    try {
      const [dash, hist] = await Promise.all([getDashboard(), getHistory()]);
      setDashboard(dash);
      setHistory(hist);
    } catch (error) {
      setNotice({ kind: "error", text: errorMessage(error) });
    }
  }, []);

  useEffect(() => {
    let cancelled = false;
    const unlisteners: Array<() => void> = [];

    async function boot() {
      if (!isTauri()) {
        setBackendError(new BackendUnavailableError().message);
        setBooted(true);
        return;
      }
      try {
        const [status, dash, hist, cached] = await Promise.all([
          getBackendStatus(), getDashboard(), getHistory(), getCachedAnalysis()
        ]);
        if (cancelled) return;
        setBackend(status);
        setDashboard(dash);
        setHistory(hist);
        if (cached) setAnalysis(cached);
      } catch (error) {
        if (!cancelled) setBackendError(errorMessage(error));
      } finally {
        if (!cancelled) setBooted(true);
      }
      try {
        const offScan = await listenScanProgress((progress) => {
          if (!cancelled) setScanProgress(progress);
        });
        const offAnalysis = await listenAnalysisProgress((progress) => {
          if (!cancelled) setAnalysisProgress(progress);
        });
        if (cancelled) {
          offScan();
          offAnalysis();
        } else {
          unlisteners.push(offScan, offAnalysis);
        }
      } catch {
        // Progress events are a convenience; command results still drive the UI.
      }
    }

    void boot();
    return () => {
      cancelled = true;
      unlisteners.forEach((unlisten) => unlisten());
    };
  }, []);

  useEffect(() => {
    window.scrollTo(0, 0);
  }, [page]);

  async function handleScan(path?: string) {
    if (!isTauri()) {
      setNotice({ kind: "error", text: new BackendUnavailableError().message });
      return;
    }
    if (scanning) return;
    setScanning(true);
    setScanProgress(null);
    setNotice({
      kind: "info",
      text: path ? `Scanning ${path}…` : "Scanning connected storage…"
    });
    try {
      const result = await startScan(path);
      setNotice({
        kind: "success",
        text:
          `Scan complete · ${result.volumeLabel}${result.scope ? ` · ${result.scope}` : ""} · ` +
          `${formatNumber(result.files)} files, ${formatBytes(result.totalBytes)} ` +
          `(${result.changes.added} added, ${result.changes.modified} modified, ${result.changes.removed} removed)` +
          (result.skippedDirs > 0 ? ` · ${result.skippedDirs} folders could not be read` : "")
      });
      // The index generation moved, so prior analysis and selections no longer apply.
      setAnalysis(null);
      setSelected({});
      await refreshData();
    } catch (error) {
      setNotice({ kind: "error", text: errorMessage(error) });
      await refreshData();
    } finally {
      setScanning(false);
      setScanProgress(null);
    }
  }

  async function handleCancelScan() {
    try {
      await cancelScan();
      setNotice({ kind: "info", text: "Cancelling scan…" });
    } catch (error) {
      setNotice({ kind: "error", text: errorMessage(error) });
    }
  }

  async function handleAnalysis(withDuplicates: boolean) {
    if (!isTauri()) {
      setNotice({ kind: "error", text: new BackendUnavailableError().message });
      return;
    }
    if (analysisRunning) return;
    setAnalysisRunning(true);
    setAnalysisProgress(null);
    setNotice({ kind: "info", text: "Running analysis…" });
    try {
      const view = await runAnalysis(withDuplicates);
      setAnalysis(view);
      setSelected({});
      setNotice({
        kind: "success",
        text:
          `Analysis complete · ${view.recommendationCount} ${view.recommendationCount === 1 ? "recommendation" : "recommendations"} available for review` +
          (withDuplicates ? " · duplicate detection included" : "")
      });
      await refreshData();
    } catch (error) {
      setNotice({ kind: "error", text: errorMessage(error) });
    } finally {
      setAnalysisRunning(false);
      setAnalysisProgress(null);
    }
  }

  async function handleCancelAnalysis() {
    try {
      await cancelAnalysis();
      setNotice({ kind: "info", text: "Cancelling analysis…" });
    } catch (error) {
      setNotice({ kind: "error", text: errorMessage(error) });
    }
  }

  function toggleRecommendation(rec: RecommendationView) {
    if (!rec.selectable) return;
    setSelected((prev) => {
      const next = { ...prev };
      if (next[rec.key]) {
        delete next[rec.key];
      } else {
        next[rec.key] = {
          key: rec.key,
          volumeId: rec.volumeId,
          label: RULE_TITLES[rec.ruleId] ?? rec.title,
          detail: rec.path,
          size: rec.reclaimableBytes,
          selection: {
            volumeId: rec.volumeId,
            kind: "recommendation",
            ruleId: rec.ruleId,
            path: rec.path,
            duplicateHash: rec.duplicateHash ?? undefined
          }
        };
      }
      return next;
    });
  }

  function toggleDuplicateCopy(group: DuplicateGroupView, copyPath: string) {
    const key = duplicateKey(group.volumeId, group.hash, copyPath);
    setSelected((prev) => {
      const next = { ...prev };
      if (next[key]) {
        delete next[key];
      } else {
        next[key] = {
          key,
          volumeId: group.volumeId,
          label: "Duplicate copy",
          detail: copyPath,
          size: group.size,
          selection: {
            volumeId: group.volumeId,
            kind: "duplicate_copy",
            groupHash: group.hash,
            copyPath
          }
        };
      }
      return next;
    });
  }

  const selectionEntries = useMemo(() => Object.values(selected), [selected]);
  const selectedBytes = useMemo(
    () => selectionEntries.reduce((total, entry) => total + entry.size, 0),
    [selectionEntries]
  );

  const primaryVolume = useMemo(() => {
    if (!dashboard) return null;
    return (
      dashboard.volumes.find((volume) => volume.id === dashboard.primaryVolumeId) ??
      dashboard.volumes.find((volume) => volume.online) ??
      dashboard.volumes[0] ??
      null
    );
  }, [dashboard]);

  const usedPercent = useMemo(() => {
    if (!primaryVolume || primaryVolume.totalBytes <= 0 || primaryVolume.availableBytes === null) {
      return 0;
    }
    return Math.round(
      ((primaryVolume.totalBytes - primaryVolume.availableBytes) / primaryVolume.totalBytes) * 100
    );
  }, [primaryVolume]);

  const headingDate = useMemo(
    () =>
      new Date()
        .toLocaleDateString(undefined, { weekday: "long", month: "long", day: "numeric", year: "numeric" })
        .toUpperCase(),
    []
  );
  const greeting = useMemo(() => {
    const hour = new Date().getHours();
    if (hour < 12) return "Good morning.";
    if (hour < 18) return "Good afternoon.";
    return "Good evening.";
  }, []);

  function openCleanup() {
    if (selectionEntries.length === 0) {
      setPage("Cleanup");
      setNotice({ kind: "info", text: "Select at least one recommendation or duplicate copy before reviewing cleanup." });
      return;
    }
    setCleanupOpen(true);
  }

  function handleExecuted(result: CleanupResult) {
    setSelected({});
    const modeLabel = result.mode === "recycle_bin" ? "recycle-bin cleanup" : "permanent cleanup";
    const failed = result.summary.failed + result.summary.partial;
    if (result.refusal) {
      setNotice({
        kind: "error",
        text: `Cleanup refused (${humanizeCode(result.refusal)}): ${REFUSAL_LABELS[result.refusal] ?? "nothing was removed."}`
      });
    } else if (failed > 0 || result.summary.completed === 0) {
      setNotice({
        kind: "error",
        text:
          `${modeLabel} failed closed · ${failed} item${failed === 1 ? "" : "s"} failed · ` +
          `${result.affectedBytes > 0 ? `${formatBytes(result.affectedBytes)} affected` : "nothing was removed"}` +
          (result.backend.removalSupported ? "" : ` · ${result.backend.note}`)
      });
    } else {
      setNotice({
        kind: "success",
        text: `${modeLabel} completed · ${result.summary.completed} item${result.summary.completed === 1 ? "" : "s"} removed · ${formatBytes(result.affectedBytes)} affected`
      });
    }
    void refreshData();
    if (result.affectedBytes > 0) setAnalysis(null);
  }

  const footerStatus = backendError
    ? "Backend unavailable"
    : backend
      ? backend.removalSupported
        ? `Cleanup backend ready · ${backend.name}`
        : "Cleanup preview only on this platform"
      : "Connecting to backend…";

  return (
    <div className={dark ? "app dark" : "app"}>
      <aside className="sidebar">
        <div className="brand">
          <div className="brand-mark"><span /><i /></div>
          <div><div className="brand-name">elora</div><div className="brand-caption">STORAGE INTELLIGENCE</div></div>
        </div>

        <div className="workspace-label">WORKSPACE</div>
        <nav className="nav-list">
          {nav.map(({ name, icon: Icon }) => (
            <button key={name} className={`nav-item ${page === name ? "active" : ""}`} onClick={() => setPage(name)}>
              <Icon size={17} strokeWidth={1.8} /><span>{name}</span>
              {name === "Recommendations" && analysis && analysis.recommendationCount > 0 && (
                <span className="nav-count">{analysis.recommendationCount}</span>
              )}
              {name === "Cleanup" && selectionEntries.length > 0 && (
                <span className="nav-count">{selectionEntries.length}</span>
              )}
            </button>
          ))}
        </nav>

        <div className="sidebar-drive">
          <div className="drive-heading"><span>YOUR STORAGE</span><MoreHorizontal size={17} /></div>
          <div className="mini-drive-icon"><HardDrive size={17} /></div>
          {primaryVolume ? (
            <>
              <div className="mini-drive-title">
                {primaryVolume.label}
                <span className={primaryVolume.online ? "status-dot" : "status-dot offline"} />
              </div>
              <div className="mini-drive-sub">
                {primaryVolume.mountPoint ?? "No mount point"} · {formatBytes(primaryVolume.totalBytes)}
              </div>
              <div className="mini-progress"><span style={{ width: `${usedPercent}%` }} /></div>
              <div className="mini-drive-meta">
                <span>
                  {primaryVolume.availableBytes === null
                    ? "Capacity unavailable"
                    : `${formatBytes(primaryVolume.usedBytes)} used`}
                </span>
                <span>{primaryVolume.availableBytes === null ? "—" : `${usedPercent}%`}</span>
              </div>
            </>
          ) : (
            <>
              <div className="mini-drive-title">No volume yet</div>
              <div className="mini-drive-sub">{booted ? "Refresh or run a scan to detect storage." : "Loading…"}</div>
            </>
          )}
        </div>

        <div className="sidebar-bottom">
          <div className="privacy-note"><ShieldCheck size={16} /><span>Your data stays on this device.</span></div>
          <button className="nav-item settings-item" onClick={() => setPage("Overview")}><Settings2 size={17} />Settings</button>
          <div className="profile">
            <div className="avatar">E</div>
            <div><strong>Elora workspace</strong><small>Local environment</small></div>
            <MoreHorizontal size={17} />
          </div>
        </div>
      </aside>

      <main className="main">
        <header className="topbar">
          <div className="breadcrumb">Workspace <span>/</span> <strong>{page}</strong></div>
          <div className="top-actions">
            <div className={backendError ? "local-badge offline" : "local-badge"}>
              <span /> {backendError ? "BACKEND OFFLINE" : "LOCAL MODE"}
            </div>
            <button className="icon-button" aria-label={t("app.search")} onClick={() => setPage("Analysis")}><Search size={18} /></button>
            <button className="icon-button" aria-label={t("app.help")} onClick={() => setPage("Overview")}><CircleHelp size={18} /></button>
            <LanguageSwitch />
            <button className="icon-button" aria-label={t("app.toggleTheme")} onClick={() => setDark(!dark)}>{dark ? <Sun size={18} /> : <Moon size={18} />}</button>
            <div className="top-avatar">E</div>
          </div>
        </header>

        <div className="content">
          <div className="page-heading">
            <div>
              <div className="eyebrow">{headingDate}</div>
              <h1>{page === "Overview" ? greeting : page}</h1>
              <p>{page === "Overview" ? "Here's what's happening with your storage." : pageDescription(page)}</p>
            </div>
            <div className="heading-actions">
              <button className="secondary-button" onClick={() => setBrowseOpen(true)} disabled={scanning || !isTauri()}>
                <FolderOpen size={14} /> Scan a folder…
              </button>
              <button className="primary-button" onClick={() => { void handleScan(); }} disabled={scanning || !isTauri()}>
                {scanning ? <span className="spinner" /> : <Play size={15} fill="currentColor" />}
                {scanning ? "Scanning…" : "Scan storage"}
              </button>
            </div>
          </div>

          {backendError && (
            <div className="notice error">
              <AlertTriangle size={16} />{backendError}
              <button onClick={() => setBackendError(null)}><X size={15} /></button>
            </div>
          )}
          {!booted && !backendError && (
            <div className="notice"><Activity size={16} />Connecting to Elora&apos;s local backend…</div>
          )}
          {notice && (
            <div className={`notice ${notice.kind === "error" ? "error" : notice.kind === "success" ? "success" : ""}`}>
              {notice.kind === "error" ? <AlertTriangle size={16} /> : notice.kind === "success" ? <CheckCircle2 size={16} /> : <Activity size={16} />}
              {notice.text}
              <button onClick={() => setNotice(null)}><X size={15} /></button>
            </div>
          )}
          {scanning && (
            <div className="progress-strip">
              <span className="spinner dark-spinner" />
              <span>
                {scanning ? "Scanning" : "Last scan progress"}
                {scanProgress ? ` · ${formatNumber(scanProgress.files)} files · ${formatNumber(scanProgress.dirs)} folders · ${formatBytes(scanProgress.bytes)}${scanProgress.skipped > 0 ? ` · ${scanProgress.skipped} skipped` : ""}` : " · preparing…"}
              </span>
              {scanning && (
                <button className="text-button" onClick={() => { void handleCancelScan(); }}>Cancel scan</button>
              )}
            </div>
          )}
          {analysisRunning && (
            <div className="progress-strip">
              <span className="spinner dark-spinner" />
              <span>
                Analysis · {analysisProgress ? describeAnalysisProgress(analysisProgress) : "preparing…"}
              </span>
              <button className="text-button" onClick={() => { void handleCancelAnalysis(); }}>Cancel analysis</button>
            </div>
          )}

          {page === "Overview" && (
            <Overview
              dashboard={dashboard}
              analysis={analysis}
              history={history}
              primaryVolume={primaryVolume}
              usedPercent={usedPercent}
              scanning={scanning}
              onScan={() => { void handleScan(); }}
              onScanFolder={() => { setBrowseOpen(true); }}
              onGoTo={setPage}
            />
          )}
          {page === "Drives" && (
            <DrivesPage
              dashboard={dashboard}
              scanning={scanning}
              onScanVolume={(mount) => { void handleScan(mount); }}
              onScanAll={() => { void handleScan(); }}
              onBrowse={() => setBrowseOpen(true)}
            />
          )}
          {page === "Analysis" && (
            <AnalysisPage
              analysis={analysis}
              includeDuplicates={includeDuplicates}
              setIncludeDuplicates={setIncludeDuplicates}
              running={analysisRunning}
              scanning={scanning}
              progress={analysisProgress}
              onRun={(withDuplicates) => { void handleAnalysis(withDuplicates); }}
              onCancel={() => { void handleCancelAnalysis(); }}
            />
          )}
          {page === "Recommendations" && (
            <RecommendationsPage
              analysis={analysis}
              selected={selected}
              onToggleRec={toggleRecommendation}
              includeDuplicates={includeDuplicates}
              setIncludeDuplicates={setIncludeDuplicates}
              running={analysisRunning}
              scanning={scanning}
              progress={analysisProgress}
              onRun={(withDuplicates) => { void handleAnalysis(withDuplicates); }}
              onCancel={() => { void handleCancelAnalysis(); }}
              onOpenCleanup={openCleanup}
            />
          )}
          {page === "History" && <HistoryPage history={history} />}
          {page === "Cleanup" && (
            <CleanupPage
              analysis={analysis}
              backend={backend}
              backendError={backendError}
              selected={selected}
              selectionEntries={selectionEntries}
              selectedBytes={selectedBytes}
              onToggleRec={toggleRecommendation}
              onToggleDuplicateCopy={toggleDuplicateCopy}
              onOpenCleanup={openCleanup}
              includeDuplicates={includeDuplicates}
              setIncludeDuplicates={setIncludeDuplicates}
              running={analysisRunning}
              scanning={scanning}
              progress={analysisProgress}
              onRun={(withDuplicates) => { void handleAnalysis(withDuplicates); }}
              onCancel={() => { void handleCancelAnalysis(); }}
            />
          )}

          <footer className="footer">
            <span>ELORA <b>0.1.0 · LOCAL</b></span>
            <span><span className={backendError ? "footer-dot offline" : "footer-dot"} /> {footerStatus} <span className="footer-sep">·</span> Local processing</span>
          </footer>
        </div>
      </main>

      {browseOpen && (
        <FolderBrowserModal
          onClose={() => setBrowseOpen(false)}
          onChoose={(path) => {
            setBrowseOpen(false);
            void handleScan(path);
          }}
        />
      )}

      {cleanupOpen && (
        <CleanupDialog
          entries={selectionEntries}
          backend={backend}
          onClose={() => setCleanupOpen(false)}
          onExecuted={handleExecuted}
        />
      )}
    </div>
  );
}

function pageDescription(page: Page) {
  const descriptions: Record<Page, string> = {
    Overview: "",
    Drives: "Explore connected storage and capacity.",
    Analysis: "Understand how your storage is being used.",
    Recommendations: "Small, practical ways to keep storage healthy.",
    History: "A timeline of scans and storage changes.",
    Cleanup: "Review potential cleanup actions before making changes."
  };
  return descriptions[page];
}

function describeAnalysisProgress(progress: AnalysisProgressView): string {
  const stage = progress.stage ? ` · ${humanizeCode(progress.stage)}` : "";
  if (progress.phase === "duplicates") {
    return `duplicates${progress.scope !== null && progress.scope !== "" ? ` in ${progress.scope}` : progress.rootId !== null ? ` in root #${progress.rootId}` : ""}${stage} · ${formatNumber(progress.filesDone)}/${formatNumber(progress.filesTotal)} files · ${formatBytes(progress.bytesRead)} read`;
  }
  return `${humanizeCode(progress.phase)}${stage}`;
}

// ---------------------------------------------------------------------------
// Overview
// ---------------------------------------------------------------------------

function Overview(props: {
  dashboard: Dashboard | null;
  analysis: AnalysisView | null;
  history: HistoryEntry[];
  primaryVolume: VolumeView | null;
  usedPercent: number;
  scanning: boolean;
  onScan: () => void;
  onScanFolder: () => void;
  onGoTo: (page: Page) => void;
}) {
  const { dashboard, analysis, history, primaryVolume, usedPercent, scanning, onScan, onScanFolder, onGoTo } = props;

  const onlineVolumes = useMemo(
    () => (dashboard?.volumes ?? []).filter((volume) => volume.online),
    [dashboard]
  );
  const totalCapacity = onlineVolumes.reduce((sum, volume) => sum + (volume.totalBytes || 0), 0);
  const capacityKnown = onlineVolumes.filter((volume) => volume.availableBytes !== null);
  const totalUsed = capacityKnown.reduce((sum, volume) => sum + (volume.usedBytes ?? 0), 0);
  const capacityComplete = capacityKnown.length === onlineVolumes.length && onlineVolumes.length > 0;
  const usedPct = capacityComplete && totalCapacity > 0 ? Math.round((totalUsed / totalCapacity) * 100) : null;

  const recommendations = useMemo(() => {
    if (!analysis) return [];
    return analysis.volumes.flatMap((volume) => volume.recommendations);
  }, [analysis]);

  const latestScan = history[0] ?? null;
  const lastScanLabel = primaryVolume?.lastScannedAt
    ? `Last scan · ${formatRelativeAge(primaryVolume.lastScannedAt)}`
    : "No completed scan yet";

  const categories = dashboard?.categories ?? [];

  return (
    <>
      {!dashboard && (
        <div className="panel empty-panel">
          <EmptyState
            icon={HardDrive}
            title="No storage data yet"
            description={isTauri() ? "Waiting for the local index and volume registry to respond." : "Start the desktop app to read connected volumes and indexed files."}
          />
        </div>
      )}
      {dashboard && (
        <>
          <section className="metric-grid">
            <Metric
              icon={Database}
              label="TOTAL STORAGE"
              value={formatBytes(totalCapacity)}
              note={`Across ${onlineVolumes.length} connected ${onlineVolumes.length === 1 ? "drive" : "drives"}`}
              trend="neutral"
            />
            <Metric
              icon={HardDrive}
              label="SPACE USED"
              value={capacityComplete ? formatBytes(totalUsed) : "Unavailable"}
              note={usedPct !== null ? `${usedPct}% of total capacity` : "Capacity not reported by the OS"}
              trend="up"
            />
            <Metric
              icon={Folder}
              label="FILES INDEXED"
              value={formatNumber(dashboard.totalFilesIndexed)}
              note={lastScanLabel}
              trend="neutral"
            />
            <Metric
              icon={Sparkles}
              label="RECOMMENDATIONS"
              value={analysis ? formatNumber(analysis.recommendationCount) : "Not analyzed"}
              note={
                analysis
                  ? analysis.recommendationCount === 0
                    ? "No recommendations to review"
                    : "Recommendations available for review"
                  : "Run analysis to see suggestions"
              }
              trend="neutral"
            />
          </section>

          <section className="dashboard-grid">
            <div className="panel storage-panel">
              <div className="panel-header">
                <div><div className="panel-kicker">STORAGE OVERVIEW</div><h2>Your space, at a glance</h2></div>
                <button className="subtle-button" onClick={() => onGoTo("Drives")}>This drive <ChevronDown size={14} /></button>
              </div>
              {primaryVolume ? (
                <>
                  <div className="storage-main">
                    <div className="ring-wrap">
                      <svg viewBox="0 0 220 220" className="storage-ring" role="img" aria-label={`${usedPercent}% of storage used on ${primaryVolume.label}`}>
                        <circle cx="110" cy="110" r="87" fill="none" stroke="var(--ring-bg)" strokeWidth="17" />
                        <circle cx="110" cy="110" r="87" fill="none" stroke="#bf4121" strokeWidth="17" strokeLinecap="round" strokeDasharray={`${2 * Math.PI * 87 * usedPercent / 100} ${2 * Math.PI * 87}`} transform="rotate(-90 110 110)" />
                      </svg>
                      <div className="ring-center">
                        <strong>{primaryVolume.availableBytes === null ? "—" : `${usedPercent}%`}</strong>
                        <span>{primaryVolume.availableBytes === null ? "capacity n/a" : "used"}</span>
                      </div>
                    </div>
                    <div className="storage-legend">
                      <div className="legend-total"><span>Used space</span><strong>{formatBytes(primaryVolume.usedBytes)}</strong></div>
                      <div className="legend-total"><span>Available</span><strong>{formatBytes(primaryVolume.availableBytes)}</strong></div>
                      <div className="legend-divider" />
                      {categories.length === 0 && <div className="legend-note">No indexed files yet. Run a scan to see categories.</div>}
                      {categories.slice(0, 5).map((category, index) => (
                        <div className="legend-row" key={category.key}>
                          <span className="legend-name"><i style={{ background: CATEGORY_COLORS[index % CATEGORY_COLORS.length] }} />{category.name}</span>
                          <strong>{formatBytes(category.bytes)}</strong>
                        </div>
                      ))}
                    </div>
                  </div>
                  <div className="storage-bottom">
                    <div><HardDrive size={16} /><strong>{primaryVolume.label}</strong><span>{primaryVolume.mountPoint ?? "—"}</span></div>
                    <span>{primaryVolume.fileSystem || "Unknown FS"} · {formatBytes(primaryVolume.totalBytes)} · {primaryVolume.online ? "Online" : "Offline"}</span>
                  </div>
                </>
              ) : (
                <EmptyState icon={HardDrive} title="No volumes detected" description="Elora has not registered a storage volume yet. Refresh drives or reconnect the device." />
              )}
            </div>

            <div className="panel activity-panel">
              <div className="panel-header">
                <div><div className="panel-kicker">STORAGE ACTIVITY</div><h2>Space over time</h2></div>
                <button className="subtle-button" onClick={() => onGoTo("History")}>{history.length} {history.length === 1 ? "scan" : "scans"} <ChevronDown size={14} /></button>
              </div>
              <ActivityChart samples={dashboard.samples} />
            </div>
          </section>

          <section className="lower-grid">
            <div className="panel recommendations-panel">
              <div className="panel-header">
                <div><div className="panel-kicker">ELORA INSIGHTS</div><h2>Worth a closer look</h2></div>
                <button className="text-button" onClick={() => onGoTo("Recommendations")}>View all <ArrowUpRight size={14} /></button>
              </div>
              {analysis === null && (
                <EmptyState icon={Sparkles} title="Analysis has not been run yet" description="Run analysis on the Analysis page to get evidence-based recommendations from your indexed files." compact />
              )}
              {analysis !== null && recommendations.length === 0 && (
                <EmptyState icon={CheckCircle2} title="No recommendations right now" description="Elora's rules did not flag any large files, old files, duplicates or large folders with the current thresholds." compact />
              )}
              {recommendations.slice(0, 3).map((rec) => (
                <Insight
                  key={rec.key}
                  icon={rec.ruleId === "duplicate_files" ? FileSearch : rec.ruleId === "large_directory" ? Folder : FolderOpen}
                  title={rec.title}
                  detail={`${rec.path}${rec.stale ? " · based on a stale scan" : ""}`}
                  size={formatBytes(rec.reclaimableBytes)}
                  tag={rec.stale ? "STALE" : (RULE_LABELS[rec.ruleId] ?? rec.ruleId.toUpperCase())}
                />
              ))}
            </div>
            <div className="panel scan-panel">
              <div className="scan-icon"><Activity size={20} /></div>
              <div className="panel-kicker">KEEP THINGS UP TO DATE</div>
              <h2>Know your storage better.</h2>
              <p>Run a fresh scan to update your file index and discover new insights. Folder scans are scoped to the folder you choose.</p>
              <button className="secondary-button full-button" onClick={onScan} disabled={scanning}>
                <Play size={14} /> {scanning ? "Scanning…" : "Start a scan"}
              </button>
              <button className="secondary-button full-button spaced-button" onClick={onScanFolder} disabled={scanning}>
                <FolderOpen size={14} /> Scan a folder…
              </button>
              <div className="last-scan">
                <span className={latestScan ? "footer-dot" : "footer-dot offline"} />
                {latestScan ? `Last scan ${formatRelativeAge(latestScan.startedAt)} · ${latestScan.volumeLabel}` : "No scan has completed yet"}
              </div>
            </div>
          </section>
        </>
      )}
    </>
  );
}

function ActivityChart({ samples }: { samples: Dashboard["samples"] }) {
  const sorted = useMemo(
    () => [...samples].sort((left, right) => left.capturedAt - right.capturedAt).slice(-24),
    [samples]
  );

  if (sorted.length < 2) {
    return (
      <>
        <div className="chart-summary"><strong>—</strong><span className="muted">Not enough samples yet</span></div>
        <div className="chart-empty">
          Capacity samples are recorded after each completed scan. Elora needs at least two samples to chart used space over time.
        </div>
        <div className="chart-footnote"><span className="chart-key" /> Used storage <span className="muted">· {sorted.length} sample{sorted.length === 1 ? "" : "s"}</span></div>
      </>
    );
  }

  const used = sorted.map((sample) => sample.totalBytes - sample.availableBytes);
  const min = Math.min(...used);
  const max = Math.max(...used);
  const rawRange = max - min;
  const padding = rawRange === 0 ? Math.max(1, max * 0.01) : rawRange * 0.15;
  const low = Math.max(0, min - padding);
  const high = max + padding;
  const width = 470;
  const top = 18;
  const bottom = 148;
  const x = (index: number) => (index / (sorted.length - 1)) * width;
  const y = (value: number) => bottom - ((value - low) / (high - low)) * (bottom - top);
  const points = used.map((value, index) => ({ x: x(index), y: y(value) }));
  const linePath = points.map((point, index) => `${index === 0 ? "M" : "L"}${point.x.toFixed(1)} ${point.y.toFixed(1)}`).join(" ");
  const areaPath = `${linePath} L${width} ${bottom + 7} L0 ${bottom + 7} Z`;
  const first = used[0];
  const last = used[used.length - 1];
  const delta = last - first;
  const deltaPct = first > 0 ? (delta / first) * 100 : null;
  const yTicks = [high, (high + low) / 2, low];
  const xTicks = [0, Math.floor((sorted.length - 1) / 2), sorted.length - 1];
  const lastPoint = points[points.length - 1];

  return (
    <>
      <div className="chart-summary">
        <strong>{delta >= 0 ? "+" : "−"}{formatBytes(Math.abs(delta))}</strong>
        <span className={delta >= 0 ? "trend-up" : "trend-down"}>
          {delta >= 0 ? <ArrowUpRight size={14} /> : <ArrowDownRight size={14} />}
          {deltaPct === null ? `${sorted.length} samples` : `${Math.abs(deltaPct).toFixed(1)}% over ${sorted.length} samples`}
        </span>
      </div>
      <div className="chart">
        <div className="chart-y">{yTicks.map((tick, index) => <span key={index}>{formatBytes(tick)}</span>)}</div>
        <svg viewBox="0 0 470 160" preserveAspectRatio="none" className="chart-svg" role="img" aria-label="Used storage over time">
          <defs>
            <linearGradient id="area" x1="0" x2="0" y1="0" y2="1">
              <stop offset="0%" stopColor="#d98a72" stopOpacity=".32" />
              <stop offset="100%" stopColor="#d98a72" stopOpacity="0" />
            </linearGradient>
          </defs>
          {[15, 55, 95, 135].map((line) => <line key={line} x1="0" x2="470" y1={line} y2={line} stroke="var(--line)" strokeDasharray="3 5" />)}
          <path d={areaPath} fill="url(#area)" />
          <path d={linePath} fill="none" stroke="#bf4121" strokeWidth="2.5" strokeLinecap="round" strokeLinejoin="round" />
          <circle cx={lastPoint.x} cy={lastPoint.y} r="4" fill="#bf4121" stroke="var(--panel)" strokeWidth="3" />
        </svg>
        <div className="chart-x">{xTicks.map((index) => <span key={index}>{formatDate(sorted[index].capturedAt)}</span>)}</div>
      </div>
      <div className="chart-footnote"><span className="chart-key" /> Used storage <span className="muted">· {sorted.length} samples from completed scans</span></div>
    </>
  );
}

function Metric({ icon: Icon, label, value, note, trend }: { icon: LucideIcon; label: string; value: string; note: string; trend: string }) {
  return (
    <div className="metric-card">
      <div className="metric-top"><span>{label}</span><Icon size={17} /></div>
      <div className="metric-value">{value}</div>
      <div className="metric-note">
        {trend === "up" ? <ArrowUpRight size={13} /> : trend === "down" ? <ArrowDownRight size={13} /> : <span className="neutral-dot" />}
        {note}
      </div>
    </div>
  );
}

function Insight({ icon: Icon, title, detail, size, tag }: { icon: LucideIcon; title: string; detail: string; size: string; tag: string }) {
  return (
    <div className="insight-row">
      <div className="insight-icon"><Icon size={17} /></div>
      <div className="insight-copy"><strong>{title}</strong><span className="ellipsis" title={detail}>{detail}</span></div>
      <div className="insight-size"><strong>{size}</strong><span>{tag}</span></div>
    </div>
  );
}

function EmptyState({ icon: Icon, title, description, compact }: { icon: LucideIcon; title: string; description: string; compact?: boolean }) {
  return (
    <div className={compact ? "empty-state compact" : "empty-state"}>
      <div className="empty-icon"><Icon size={20} /></div>
      <div>
        <strong>{title}</strong>
        <p>{description}</p>
      </div>
    </div>
  );
}

// ---------------------------------------------------------------------------
// Drives
// ---------------------------------------------------------------------------

function DrivesPage(props: {
  dashboard: Dashboard | null;
  scanning: boolean;
  onScanVolume: (mount: string) => void;
  onScanAll: () => void;
  onBrowse: () => void;
}) {
  const { dashboard, scanning, onScanVolume, onScanAll, onBrowse } = props;
  const volumes = dashboard?.volumes ?? [];
  return (
    <div className="panel section-panel">
      <div className="section-intro">
        <div className="section-icon"><HardDrive size={20} /></div>
        <div><h2>Connected storage</h2><p>Volumes known to Elora&apos;s index, with live capacity reported by the operating system.</p></div>
        <div className="section-actions">
          <button className="secondary-button" onClick={onBrowse} disabled={scanning}><FolderOpen size={14} /> Browse folders</button>
          <button className="primary-button" onClick={onScanAll} disabled={scanning}><RefreshCw size={14} /> Scan default volume</button>
        </div>
      </div>

      {volumes.length === 0 && (
        <EmptyState icon={HardDrive} title="No indexed volumes" description="Volumes appear here after the registry refreshes. If you expected a drive, reconnect it and try again." />
      )}

      <div className="volume-list">
        {volumes.map((volume) => {
          const total = volume.totalBytes;
          const usedPct = total > 0 && volume.availableBytes !== null
            ? Math.min(100, Math.round(((total - volume.availableBytes) / total) * 100))
            : null;
          return (
            <div className="volume-card" key={volume.id}>
              <div className="volume-head">
                <div className="volume-title">
                  <div className="insight-icon"><HardDrive size={17} /></div>
                  <div>
                    <strong>{volume.label}</strong>
                    <span className="volume-sub">
                      {volume.mountPoint ?? "No mount point"} · {volume.fileSystem || "Unknown FS"} · {volume.media.toUpperCase()}
                    </span>
                  </div>
                </div>
                <div className="volume-tags">
                  <span className={`pill ${volume.online ? "ok" : "warn"}`}>{volume.online ? "ONLINE" : "OFFLINE"}</span>
                  {volume.readOnly && <span className="pill warn">READ-ONLY</span>}
                  <span className="pill">GENERATION {volume.indexGeneration}</span>
                </div>
              </div>

              <div className="volume-body">
                <div className="volume-capacity">
                  <div className="meta-grid">
                    <div><span>Total</span><strong>{formatBytes(total)}</strong></div>
                    <div><span>Used</span><strong>{formatBytes(volume.usedBytes)}</strong></div>
                    <div><span>Available</span><strong>{formatBytes(volume.availableBytes)}</strong></div>
                    <div><span>Indexed</span><strong>{formatBytes(volume.indexedBytes)} · {formatNumber(volume.filesIndexed)} files</strong></div>
                  </div>
                  <div className="progress-track"><span style={{ width: `${usedPct ?? 0}%` }} /></div>
                  <div className="volume-meta">
                    <span>{usedPct === null ? "Capacity not reported by the OS" : `${usedPct}% used`}</span>
                    <span>Last scan: {volume.lastScannedAt ? formatDateTime(volume.lastScannedAt) : "never"}</span>
                  </div>
                </div>

                <div className="volume-roots">
                  <div className="mini-label">SCAN ROOTS</div>
                  {volume.roots.length === 0 && <span className="muted-note">No roots indexed yet. Run a scan to create one.</span>}
                  {volume.roots.map((root) => (
                    <div className="root-row" key={root.id}>
                      <Folder size={14} />
                      <div>
                        <strong>{root.scope === "" ? "Whole volume" : root.scope}</strong>
                        <small>{formatNumber(root.files)} files · {formatNumber(root.dirs)} folders · {formatBytes(root.bytes)}</small>
                      </div>
                    </div>
                  ))}
                </div>
              </div>

              <div className="volume-actions">
                <span className="muted-note">Confidence: {volume.confidence} · Policy: {volume.scanPolicy}</span>
                <button
                  className="secondary-button"
                  disabled={scanning || !volume.mountPoint || !isTauri()}
                  onClick={() => volume.mountPoint && onScanVolume(volume.mountPoint)}
                >
                  <RefreshCw size={13} /> Scan this volume
                </button>
              </div>
            </div>
          );
        })}
      </div>
    </div>
  );
}

// ---------------------------------------------------------------------------
// Analysis controls and Analysis page
// ---------------------------------------------------------------------------

function AnalysisControls(props: {
  includeDuplicates: boolean;
  setIncludeDuplicates: (value: boolean) => void;
  running: boolean;
  scanning: boolean;
  progress: AnalysisProgressView | null;
  onRun: (includeDuplicates: boolean) => void;
  onCancel: () => void;
}) {
  const { includeDuplicates, setIncludeDuplicates, running, scanning, progress, onRun, onCancel } = props;
  return (
    <div className="analysis-controls">
      <label className="toggle-row">
        <input
          type="checkbox"
          checked={includeDuplicates}
          disabled={running || scanning}
          onChange={(event) => setIncludeDuplicates(event.target.checked)}
        />
        <span>
          Include duplicate detection
          <small>Reads indexed file contents to group identical copies (BLAKE3). Slower on large indexes.</small>
        </span>
      </label>
      <div className="control-buttons">
        {running ? (
          <button className="secondary-button" onClick={onCancel}><X size={14} /> Cancel analysis</button>
        ) : (
          <button className="primary-button" onClick={() => onRun(includeDuplicates)} disabled={scanning || !isTauri()}>
            <Sparkles size={14} /> {scanning ? "Wait for scan…" : "Run analysis"}
          </button>
        )}
      </div>
      {running && progress && <div className="progress-detail">Current step: {describeAnalysisProgress(progress)}</div>}
    </div>
  );
}

function AnalysisPage(props: {
  analysis: AnalysisView | null;
  includeDuplicates: boolean;
  setIncludeDuplicates: (value: boolean) => void;
  running: boolean;
  scanning: boolean;
  progress: AnalysisProgressView | null;
  onRun: (includeDuplicates: boolean) => void;
  onCancel: () => void;
}) {
  const { analysis, includeDuplicates, setIncludeDuplicates, running, scanning, progress, onRun, onCancel } = props;
  return (
    <div className="panel section-panel">
      <div className="section-intro">
        <div className="section-icon"><BarChart3 size={20} /></div>
        <div><h2>Storage breakdown</h2><p>Statistics, growth and forecasts computed from Elora&apos;s index. Nothing on disk is changed by analysis.</p></div>
      </div>
      <AnalysisControls
        includeDuplicates={includeDuplicates}
        setIncludeDuplicates={setIncludeDuplicates}
        running={running}
        scanning={scanning}
        progress={progress}
        onRun={onRun}
        onCancel={onCancel}
      />

      {!analysis && (
        <EmptyState icon={BarChart3} title="No analysis yet" description="Run analysis after at least one scan. Elora will compute totals, categories, outliers, growth and recommendations from the index." />
      )}

      {analysis && (
        <>
          <div className="analysis-meta">
            <span>Generated {formatDateTime(analysis.generatedAt)}</span>
            <span>·</span>
            <span>{analysis.recommendationCount} {analysis.recommendationCount === 1 ? "recommendation" : "recommendations"}</span>
            <span>·</span>
            <span>{analysis.recommendationCount === 0 ? "No recommendations to review" : "Recommendations available for review"}</span>
            <span>·</span>
            <span>{analysis.includeDuplicates ? "Duplicate detection included" : "Duplicate detection not included"}</span>
          </div>
          {analysis.volumes.map((volume) => <VolumeAnalysisCard key={volume.volume.id} volume={volume} />)}
        </>
      )}
    </div>
  );
}

function VolumeAnalysisCard({ volume }: { volume: VolumeAnalysisView }) {
  const analysisVolume = volume;
  const totalCategoryBytes = analysisVolume.categories.reduce((sum, category) => sum + category.bytes, 0);
  return (
    <div className="analysis-volume">
      <div className="analysis-volume-head">
        <div>
          <strong>{analysisVolume.volume.label}</strong>
          <span className="volume-sub">
            {analysisVolume.volume.mountPoint ?? "No mount point"} · {formatNumber(analysisVolume.volume.filesIndexed)} indexed files
          </span>
        </div>
        <div className="volume-tags">
          {analysisVolume.freshness.stale && <span className="pill warn">STALE · {formatRelativeAge(analysisVolume.freshness.lastScannedAt)}</span>}
          {!analysisVolume.freshness.stale && analysisVolume.freshness.lastScannedAt && (
            <span className="pill ok">SCANNED {formatRelativeAge(analysisVolume.freshness.lastScannedAt).toUpperCase()}</span>
          )}
          {!analysisVolume.analyzed && <span className="pill warn">SKIPPED</span>}
        </div>
      </div>

      {!analysisVolume.analyzed && (
        <div className="info-box">
          <AlertTriangle size={15} />
          {humanizeCode(analysisVolume.skipReason ?? "", SKIP_REASON_LABELS) || "This volume was skipped."}. Elora only analyzes online, writable volumes.
        </div>
      )}

      {analysisVolume.analyzed && analysisVolume.totals && (
        <>
          <div className="stat-grid">
            <div><span>Indexed size</span><strong>{formatBytes(analysisVolume.totals.bytes)}</strong></div>
            <div><span>Files</span><strong>{formatNumber(analysisVolume.totals.fileCount)}</strong></div>
            <div><span>Folders</span><strong>{formatNumber(analysisVolume.totals.dirCount)}</strong></div>
            <div>
              <span>Growth</span>
              <strong>
                {analysisVolume.growth?.bytesPerDay === null || analysisVolume.growth === null
                  ? "Not enough history"
                  : `${formatBytes(Math.abs(analysisVolume.growth.bytesPerDay))}/day ${analysisVolume.growth.bytesPerDay >= 0 ? "up" : "down"}`}
              </strong>
            </div>
          </div>

          <div className="analysis-columns">
            <div>
              <div className="mini-label">CATEGORIES</div>
              {analysisVolume.categories.length === 0 && <span className="muted-note">No indexed files in this volume yet.</span>}
              {analysisVolume.categories.map((category, index) => {
                const pct = totalCategoryBytes > 0 ? Math.round((category.bytes / totalCategoryBytes) * 100) : 0;
                return (
                  <div className="bar-row" key={category.key}>
                    <div className="bar-head">
                      <span><i style={{ background: CATEGORY_COLORS[index % CATEGORY_COLORS.length] }} />{category.name}</span>
                      <strong>{formatBytes(category.bytes)} · {formatNumber(category.fileCount)} files · {pct}%</strong>
                    </div>
                    <div className="bar-track"><span style={{ width: `${pct}%`, background: CATEGORY_COLORS[index % CATEGORY_COLORS.length] }} /></div>
                  </div>
                );
              })}
            </div>
            <div className="analysis-side">
              <div className="mini-label">LARGEST FOLDERS</div>
              {analysisVolume.largestDirectories.length === 0 && <span className="muted-note">No folder data available.</span>}
              {analysisVolume.largestDirectories.slice(0, 6).map((dir) => (
                <div className="kv-row" key={dir.path}>
                  <span className="ellipsis" title={dir.path}>{dir.path}</span>
                  <strong>{formatBytes(dir.bytes)}</strong>
                </div>
              ))}

              <div className="mini-label spaced-label">FORECAST</div>
              <ForecastLine volume={analysisVolume} />

              <div className="mini-label spaced-label">OUTLIERS</div>
              {analysisVolume.outliers.length === 0 && <span className="muted-note">No statistical outliers with the current thresholds.</span>}
              {analysisVolume.outliers.slice(0, 5).map((outlier, index) => (
                <div className="kv-row" key={`${outlier.path}-${index}`}>
                  <span className="ellipsis" title={outlier.path}>{outlier.kind === "directory" ? "Folder" : "File"} · {outlier.path}</span>
                  <strong>{formatBytes(outlier.bytes)} · Score {outlier.robustScore.toFixed(1)}</strong>
                </div>
              ))}
            </div>
          </div>
        </>
      )}
    </div>
  );
}

function ForecastLine({ volume }: { volume: VolumeAnalysisView }) {
  const forecast = volume.forecast;
  if (!forecast) return <span className="muted-note">No forecast available.</span>;
  let text: string;
  switch (forecast.state) {
    case "full_now":
      text = "Volume reports no free space right now.";
      break;
    case "not_filling":
      text = "Usage is not growing, so no full date is projected.";
      break;
    case "filling":
      text = `Projected full in ${formatDuration(forecast.daysToFull)}${forecast.forecastAt ? ` (${formatDate(forecast.forecastAt)})` : ""} · confidence ${Math.round(forecast.confidence * 100)}%`;
      break;
    default:
      text = "Forecast unavailable: not enough completed-scan or capacity-sample history yet.";
  }
  return (
    <span className="muted-note forecast-note">
      {text}{forecast.partial ? " · partial history" : ""}{forecast.stale ? " · stale" : ""}
    </span>
  );
}

// ---------------------------------------------------------------------------
// Recommendations
// ---------------------------------------------------------------------------

function RecommendationsPage(props: {
  analysis: AnalysisView | null;
  selected: Record<string, SelectionEntry>;
  onToggleRec: (rec: RecommendationView) => void;
  includeDuplicates: boolean;
  setIncludeDuplicates: (value: boolean) => void;
  running: boolean;
  scanning: boolean;
  progress: AnalysisProgressView | null;
  onRun: (includeDuplicates: boolean) => void;
  onCancel: () => void;
  onOpenCleanup: () => void;
}) {
  const { analysis, selected, onToggleRec, includeDuplicates, setIncludeDuplicates, running, scanning, progress, onRun, onCancel, onOpenCleanup } = props;
  const recommendations = useMemo(
    () => (analysis ? analysis.volumes.flatMap((volume) => volume.recommendations) : []),
    [analysis]
  );
  const selectedCount = Object.keys(selected).length;

  return (
    <div className="panel section-panel">
      <div className="section-intro">
        <div className="section-icon"><Sparkles size={20} /></div>
        <div><h2>Suggestions for you</h2><p>These are review suggestions, not automatic actions. Only single-file recommendations and duplicate copies can be selected for cleanup.</p></div>
        {selectedCount > 0 && (
          <div className="section-actions">
            <button className="primary-button" onClick={onOpenCleanup}><ShieldCheck size={14} /> Review cleanup ({selectedCount})</button>
          </div>
        )}
      </div>

      <AnalysisControls
        includeDuplicates={includeDuplicates}
        setIncludeDuplicates={setIncludeDuplicates}
        running={running}
        scanning={scanning}
        progress={progress}
        onRun={onRun}
        onCancel={onCancel}
      />

      {!analysis && (
        <EmptyState icon={Sparkles} title="No recommendations yet" description="Run analysis to evaluate large files, old large files, duplicate groups and large folders against Elora's thresholds." />
      )}
      {analysis && recommendations.length === 0 && (
        <EmptyState icon={CheckCircle2} title="Nothing to flag right now" description="The current analysis produced no recommendations. Large folders and duplicate groups (when enabled) are reviewed in the Cleanup page." />
      )}
      {recommendations.length > 0 && (
        <div className="rec-list">
          {recommendations.map((rec) => (
            <RecommendationRow
              key={rec.key}
              rec={rec}
              checked={Boolean(selected[rec.key])}
              onToggle={() => onToggleRec(rec)}
            />
          ))}
        </div>
      )}
    </div>
  );
}

function evidenceText(evidence: EvidenceView[]): string {
  const parts: string[] = [];
  for (const item of evidence) {
    switch (item.kind) {
      case "size_bytes": parts.push(formatBytes(item.bytes)); break;
      case "category": parts.push(item.category); break;
      case "modified_at": parts.push(`modified ${formatDate(item.seconds)}`); break;
      case "age_secs": parts.push(`${formatDuration(item.seconds)} old`); break;
      case "scan_age_secs": parts.push(`scan age ${formatDuration(item.seconds)}`); break;
      case "hash": parts.push(`hash ${item.hash.slice(0, 10)}…`); break;
      case "copy_count": parts.push(`${item.count} copies`); break;
      case "aliases": parts.push(`${item.count} aliases`); break;
      case "file_count": parts.push(`${formatNumber(item.count)} files`); break;
      case "keeper": parts.push(`keeper ${basename(item.path)}`); break;
    }
    if (parts.length >= 4) break;
  }
  return parts.join(" · ");
}

function RecommendationRow({ rec, checked, onToggle }: { rec: RecommendationView; checked: boolean; onToggle: () => void }) {
  return (
    <div className={`rec-row ${checked ? "selected" : ""}`}>
      <div className="rec-check-wrap">
        {rec.selectable ? (
          <input type="checkbox" className="rec-check" checked={checked} onChange={onToggle} aria-label={`Select ${rec.title}`} />
        ) : (
          <span className="review-only-tag">REVIEW ONLY</span>
        )}
      </div>
      <div className="rec-main">
        <div className="rec-title">
          <strong>{rec.title}</strong>
          <span className="rule-tag">{RULE_LABELS[rec.ruleId] ?? rec.ruleId.toUpperCase()}</span>
          {rec.stale && <span className="pill warn">STALE SCAN</span>}
        </div>
        <div className="path-text" title={rec.path}>{rec.path}</div>
        {rec.relatedPaths.length > 0 && (
          <div className="muted-note">Related: {rec.relatedPaths.slice(0, 3).join(", ")}{rec.relatedPaths.length > 3 ? ` +${rec.relatedPaths.length - 3} more` : ""}</div>
        )}
        <div className="rec-evidence">
          {evidenceText(rec.evidence)} · confidence {Math.round(rec.confidence * 100)}% · risk {Math.round(rec.risk * 100)}%
        </div>
        {rec.note && <div className="rec-note">{rec.note}</div>}
      </div>
      <div className="rec-size">
        <strong>{formatBytes(rec.reclaimableBytes)}</strong>
        <span>reclaimable</span>
      </div>
    </div>
  );
}

// ---------------------------------------------------------------------------
// History
// ---------------------------------------------------------------------------

function HistoryPage({ history }: { history: HistoryEntry[] }) {
  return (
    <div className="panel section-panel">
      <div className="section-intro">
        <div className="section-icon"><History size={20} /></div>
        <div><h2>Recent activity</h2><p>A local history of completed scans stored in Elora&apos;s index.</p></div>
      </div>
      {history.length === 0 && (
        <EmptyState icon={Clock3} title="No scans recorded yet" description="Completed scans appear here with the indexed file count, size and root scope." />
      )}
      {history.map((entry) => (
        <div className="section-row" key={entry.id}>
          <div className="section-row-icon"><Clock3 size={17} /></div>
          <div className="row-main">
            <strong>{entry.volumeLabel} · {entry.rootScope === "" ? "Whole volume" : entry.rootScope}</strong>
            <small>
              {formatDateTime(entry.startedAt)} · {formatNumber(entry.fileCount)} files · {formatBytes(entry.bytes)}
              {entry.skippedDirs > 0 ? ` · ${entry.skippedDirs} folders skipped` : ""}
            </small>
          </div>
          <span className="row-status">{entry.status.toUpperCase()}</span>
        </div>
      ))}
    </div>
  );
}

// ---------------------------------------------------------------------------
// Cleanup page
// ---------------------------------------------------------------------------

function CleanupPage(props: {
  analysis: AnalysisView | null;
  backend: BackendInfo | null;
  backendError: string | null;
  selected: Record<string, SelectionEntry>;
  selectionEntries: SelectionEntry[];
  selectedBytes: number;
  onToggleRec: (rec: RecommendationView) => void;
  onToggleDuplicateCopy: (group: DuplicateGroupView, copyPath: string) => void;
  onOpenCleanup: () => void;
  includeDuplicates: boolean;
  setIncludeDuplicates: (value: boolean) => void;
  running: boolean;
  scanning: boolean;
  progress: AnalysisProgressView | null;
  onRun: (includeDuplicates: boolean) => void;
  onCancel: () => void;
}) {
  const {
    analysis, backend, backendError, selected, selectionEntries, selectedBytes, onToggleRec,
    onToggleDuplicateCopy, onOpenCleanup, includeDuplicates, setIncludeDuplicates, running, scanning,
    progress, onRun, onCancel
  } = props;

  const groups = useMemo(
    () => (analysis ? analysis.volumes.flatMap((volume) => volume.duplicateGroups) : []),
    [analysis]
  );
  const recommendations = useMemo(
    () => (analysis ? analysis.volumes.flatMap((volume) => volume.recommendations) : []),
    [analysis]
  );

  return (
    <div className="panel section-panel">
      <div className="section-intro">
        <div className="section-icon"><Trash2 size={20} /></div>
        <div><h2>Review cleanup candidates</h2><p>Nothing is removed without your explicit confirmation. Each run is re-verified live, audited, and fails closed.</p></div>
        {selectionEntries.length > 0 && (
          <div className="section-actions">
            <button className="primary-button" onClick={onOpenCleanup}>
              <ShieldCheck size={14} /> Review cleanup ({selectionEntries.length} · {formatBytes(selectedBytes)})
            </button>
          </div>
        )}
      </div>

      {backendError && (
        <div className="error-box"><AlertTriangle size={15} /><div>{backendError}</div></div>
      )}
      {backend && (
        <div className={backend.removalSupported ? "info-box" : "warning-box"}>
          {backend.removalSupported ? <ShieldCheck size={15} /> : <AlertTriangle size={15} />}
          <div>
            <strong>Cleanup backend: {backend.name} ({backend.platform})</strong>
            <div>{backend.note}</div>
          </div>
        </div>
      )}

      <AnalysisControls
        includeDuplicates={includeDuplicates}
        setIncludeDuplicates={setIncludeDuplicates}
        running={running}
        scanning={scanning}
        progress={progress}
        onRun={onRun}
        onCancel={onCancel}
      />

      {!analysis && (
        <EmptyState icon={Trash2} title="Run analysis first" description="Cleanup selections come from the latest analysis. Run analysis to compute recommendations and duplicate groups." />
      )}

      {analysis && selectionEntries.length > 0 && (
        <div className="selected-summary">
          <div>
            <strong>{selectionEntries.length} selected · {formatBytes(selectedBytes)}</strong>
            <span className="muted-note">Selecting items never removes anything. Cleanup requires a preview followed by explicit confirmation in the review dialog.</span>
          </div>
          <button className="primary-button" onClick={onOpenCleanup}><ShieldCheck size={14} /> Review cleanup</button>
        </div>
      )}

      {analysis && (
        <>
          <div className="mini-label spaced-label">RECOMMENDATIONS</div>
          {recommendations.length === 0 && <span className="muted-note">No recommendations in the current analysis.</span>}
          <div className="rec-list">
            {recommendations.map((rec) => (
              <RecommendationRow
                key={rec.key}
                rec={rec}
                checked={Boolean(selected[rec.key])}
                onToggle={() => onToggleRec(rec)}
              />
            ))}
          </div>

          <div className="mini-label spaced-label">DUPLICATE GROUPS</div>
          {!analysis.includeDuplicates && (
            <div className="info-box">
              <AlertTriangle size={15} />
              The latest analysis did not include duplicate detection. Enable it above and run analysis to list duplicate groups.
            </div>
          )}
          {analysis.includeDuplicates && groups.length === 0 && (
            <span className="muted-note">No duplicate groups were found with the current thresholds.</span>
          )}
          <div className="dup-list">
            {groups.map((group) => (
              <DuplicateGroupCard
                key={`${group.volumeId}:${group.rootId}:${group.hash}`}
                group={group}
                selected={selected}
                onToggle={(copyPath) => onToggleDuplicateCopy(group, copyPath)}
              />
            ))}
          </div>
        </>
      )}
    </div>
  );
}

function DuplicateGroupCard(props: {
  group: DuplicateGroupView;
  selected: Record<string, SelectionEntry>;
  onToggle: (copyPath: string) => void;
}) {
  const { group, selected, onToggle } = props;
  return (
    <div className="dup-group">
      <div className="dup-head">
        <div>
          <strong>{formatBytes(group.size)} per copy · {group.copies.length} copies</strong>
          <span className="muted-note">
            Hash {group.hash.slice(0, 16)}… · {group.rootScope === "" ? "whole volume scan" : `scope ${group.rootScope}`} · up to {formatBytes(group.reclaimableBytes)} reclaimable
          </span>
        </div>
        <span className="rule-tag">DUPLICATE GROUP</span>
      </div>
      {group.note && <div className="rec-note">{group.note}</div>}
      {group.copies.map((copy) => {
        const key = duplicateKey(group.volumeId, group.hash, copy.path);
        const isKeeper = copy.action === "keeper";
        return (
          <div className={`dup-copy ${selected[key] ? "selected" : ""}`} key={copy.path}>
            <div className="rec-check-wrap">
              {copy.selectable ? (
                <input
                  type="checkbox"
                  className="rec-check"
                  checked={Boolean(selected[key])}
                  onChange={() => onToggle(copy.path)}
                  aria-label={`Select duplicate copy ${copy.path}`}
                />
              ) : (
                <span className={isKeeper ? "keeper-tag" : "review-only-tag"}>{isKeeper ? "KEEP" : "LOCKED"}</span>
              )}
            </div>
            <div className="rec-main">
              <div className="path-text" title={copy.path}>{copy.path}</div>
              <div className="muted-note">
                {copy.modified ? `Modified ${formatDate(copy.modified)}` : "Modification time unavailable"}
                {copy.alsoLinked.length > 0 ? ` · ${copy.alsoLinked.length} hard-link alias${copy.alsoLinked.length === 1 ? "" : "es"} removed together` : ""}
                {copy.reason ? ` · ${copy.reason}` : ""}
              </div>
            </div>
            <div className="rec-size">
              <strong>{formatBytes(copy.size)}</strong>
              <span>{isKeeper ? "keeper" : copy.action.replace("_", " ")}</span>
            </div>
          </div>
        );
      })}
    </div>
  );
}

// ---------------------------------------------------------------------------
// Folder browser
// ---------------------------------------------------------------------------

function FolderBrowserModal({ onClose, onChoose }: { onClose: () => void; onChoose: (path: string) => void }) {
  const [browse, setBrowse] = useState<BrowseView | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async (path?: string) => {
    setLoading(true);
    setError(null);
    try {
      const view = await browseDirectory(path);
      setBrowse(view);
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load]);

  const canScan = browse !== null && browse.path !== "" && browse.volumeId !== null;

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div className="modal wide" onClick={(event) => event.stopPropagation()}>
        <button className="modal-close" onClick={onClose}><X size={18} /></button>
        <div className="modal-icon"><FolderOpen size={22} /></div>
        <h2>Choose a folder to scan</h2>
        <p>The scan is limited to the folder you pick and everything below it. Only folders on a connected volume known to Elora can be scanned.</p>

        <div className="browse-toolbar">
          <button
            className="secondary-button"
            onClick={() => void load(browse && browse.path !== "" ? (browse.parent ?? undefined) : undefined)}
            disabled={loading}
          >
            <ArrowLeft size={14} /> Up
          </button>
          <div className="browse-path" title={browse?.path ?? ""}>
            {!browse ? "Loading…" : browse.path === "" ? "Connected volumes" : browse.path}
          </div>
        </div>

        {error && <div className="error-box"><AlertTriangle size={15} /><div>{error}</div></div>}

        <div className="browse-list">
          {loading && <div className="muted-note browse-empty">Reading folder…</div>}
          {!loading && browse && browse.entries.length === 0 && (
            <div className="muted-note browse-empty">This folder is empty or cannot be listed.</div>
          )}
          {!loading && browse && browse.entries.map((entry) => (
            <button
              key={entry.path}
              className={`browse-row ${entry.isDir ? "" : "disabled"}`}
              disabled={!entry.isDir}
              onClick={() => entry.isDir && void load(entry.path)}
            >
              {entry.isDir ? <Folder size={15} /> : <FileSearch size={15} />}
              <span className="ellipsis">{entry.name}</span>
              <small>{entry.kind === "volume" ? formatBytes(entry.size) : entry.size !== null ? formatBytes(entry.size) : ""}</small>
              {entry.isDir && <ChevronRight size={14} />}
            </button>
          ))}
        </div>

        <div className="browse-foot">
          {browse && browse.path !== "" && (
            browse.volumeId === null
              ? <span className="warning-text">This folder is not on a connected volume known to Elora, so it cannot be scanned.</span>
              : <span className="muted-note">Scan scope: {browse.relativeScope === "" ? "whole volume" : browse.relativeScope}</span>
          )}
        </div>

        <div className="modal-actions">
          <button className="secondary-button" onClick={onClose}>Cancel</button>
          <button className="primary-button" disabled={!canScan || loading} onClick={() => browse && onChoose(browse.path)}>
            <Play size={14} /> Scan this folder
          </button>
        </div>
      </div>
    </div>
  );
}

// ---------------------------------------------------------------------------
// Cleanup dialog: review -> preview -> confirm -> result
// ---------------------------------------------------------------------------

type CleanupStep = "review" | "preview" | "result";

function CleanupDialog(props: {
  entries: SelectionEntry[];
  backend: BackendInfo | null;
  onClose: () => void;
  onExecuted: (result: CleanupResult) => void;
}) {
  const { entries, backend, onClose, onExecuted } = props;
  const volumeIds = useMemo(() => Array.from(new Set(entries.map((entry) => entry.volumeId))), [entries]);
  const [activeVolumeId, setActiveVolumeId] = useState<number | null>(volumeIds[0] ?? null);
  const [mode, setMode] = useState<"recycle_bin" | "permanent_delete">("recycle_bin");
  const [step, setStep] = useState<CleanupStep>("review");
  const [preview, setPreview] = useState<CleanupResult | null>(null);
  const [result, setResult] = useState<CleanupResult | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const volumeEntries = useMemo(
    () => entries.filter((entry) => entry.volumeId === activeVolumeId),
    [entries, activeVolumeId]
  );
  const volumeBytes = volumeEntries.reduce((sum, entry) => sum + entry.size, 0);

  useEffect(() => {
    if (activeVolumeId === null || !volumeIds.includes(activeVolumeId)) {
      setActiveVolumeId(volumeIds[0] ?? null);
    }
  }, [volumeIds, activeVolumeId]);

  function resetFlow() {
    setStep("review");
    setPreview(null);
    setResult(null);
    setError(null);
  }

  function buildRequest(): CleanupRequest {
    return {
      volumeId: activeVolumeId ?? 0,
      mode,
      selections: volumeEntries.map((entry) => entry.selection)
    };
  }

  async function handlePreview() {
    if (activeVolumeId === null || volumeEntries.length === 0) return;
    setBusy(true);
    setError(null);
    try {
      const response = await previewCleanup(buildRequest());
      setPreview(response);
      setStep("preview");
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  async function handleExecute() {
    if (activeVolumeId === null || volumeEntries.length === 0) return;
    setBusy(true);
    setError(null);
    try {
      const response = await executeCleanup(buildRequest());
      setResult(response);
      setStep("result");
      onExecuted(response);
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  const removalSupported = backend?.removalSupported ?? false;

  return (
    <div className="modal-backdrop" onClick={() => !busy && onClose()}>
      <div className="modal wide cleanup-modal" onClick={(event) => event.stopPropagation()}>
        <button className="modal-close" onClick={onClose} disabled={busy}><X size={18} /></button>
        <div className="modal-icon"><ShieldCheck size={22} /></div>
        <h2>{step === "review" ? "Review before cleanup" : step === "preview" ? "Cleanup preview" : "Cleanup result"}</h2>
        <p>
          {step === "review" && "Elora shows exactly what is selected and re-verifies everything before touching a file. Nothing happens until you confirm after the preview."}
          {step === "preview" && "This dry run verified the plan against the live volume and filesystem. No file has been changed."}
          {step === "result" && "The run finished. Every removal attempt and outcome is recorded in the audit log."}
        </p>

        {volumeIds.length > 1 && (
          <div className="volume-tabs">
            <span className="mini-label">VOLUME</span>
            {volumeIds.map((id) => (
              <button
                key={id}
                className={`filter-chip ${activeVolumeId === id ? "selected" : ""}`}
                onClick={() => { setActiveVolumeId(id); resetFlow(); }}
                disabled={busy}
              >
                Volume #{id} · {entries.filter((entry) => entry.volumeId === id).length} selected
              </button>
            ))}
          </div>
        )}

        {error && <div className="error-box"><AlertTriangle size={15} /><div>{error}</div></div>}

        {step === "review" && (
          <>
            <div className="modal-detail">
              <Folder size={17} />
              <div>
                <strong>{volumeEntries.length} selected {volumeEntries.length === 1 ? "item" : "items"} · {formatBytes(volumeBytes)}</strong>
                <small>Volume #{activeVolumeId ?? "—"}</small>
              </div>
              <span className="safe-tag">REVIEW</span>
            </div>

            <div className="modal-scroll">
              {volumeEntries.map((entry) => (
                <div className="cleanup-item" key={entry.key}>
                  <div>
                    <strong>{entry.label}</strong>
                    <small title={entry.detail}>{entry.detail}</small>
                  </div>
                  <span>{formatBytes(entry.size)}</span>
                </div>
              ))}
            </div>

            <div className="mini-label spaced-label">REMOVAL MODE</div>
            <label className={`radio-row ${mode === "recycle_bin" ? "selected" : ""}`}>
              <input type="radio" name="cleanup-mode" checked={mode === "recycle_bin"} onChange={() => { setMode("recycle_bin"); resetFlow(); }} />
              <span><strong>Recycle Bin / Trash (default)</strong><small>Files are moved to the platform trash so they can be restored.</small></span>
            </label>
            <label className={`radio-row ${mode === "permanent_delete" ? "selected" : ""}`}>
              <input type="radio" name="cleanup-mode" checked={mode === "permanent_delete"} onChange={() => { setMode("permanent_delete"); resetFlow(); }} />
              <span><strong>Delete permanently</strong><small>Files are removed without going to the trash. This cannot be undone.</small></span>
            </label>

            {!removalSupported && (
              <div className="warning-box">
                <AlertTriangle size={15} />
                <div>
                  <strong>Execution is not supported by this build&apos;s backend.</strong>
                  <div>{backend?.note ?? METADATA_WARNING}</div>
                </div>
              </div>
            )}

            <div className="modal-actions">
              <button className="secondary-button" onClick={onClose} disabled={busy}>Cancel</button>
              <button className="primary-button" onClick={() => void handlePreview()} disabled={busy || volumeEntries.length === 0 || activeVolumeId === null}>
                {busy ? <span className="spinner" /> : <ShieldCheck size={14} />} Preview cleanup
              </button>
            </div>
          </>
        )}

        {step === "preview" && preview && (
          <>
            <CleanupResultSummary result={preview} />
            {preview.refusal && (
              <div className="error-box"><AlertTriangle size={15} /><div><strong>Run refused: {humanizeCode(preview.refusal)}</strong><div>{REFUSAL_LABELS[preview.refusal] ?? "The plan did not pass live verification."}</div></div></div>
            )}
            {!preview.plan.ready && !preview.refusal && (
              <div className="warning-box">
                <AlertTriangle size={15} />
                <div>
                  <strong>Plan is not executable</strong>
                  <div>
                    {preview.plan.skipReason ? `${humanizeCode(preview.plan.skipReason, SKIP_REASON_LABELS)}. ` : ""}
                    {preview.plan.selectedCount === 0 ? "No item passed the selection checks." : "The plan has blocked items only."} Run analysis again if files or the index changed.
                  </div>
                </div>
              </div>
            )}
            {!removalSupported && (
              <div className="warning-box">
                <AlertTriangle size={15} />
                <div>
                  <strong>This platform&apos;s cleanup backend cannot remove files in this build.</strong>
                  <div>{preview.backend.note} Confirming will still call the real executor and record its refusal.</div>
                </div>
              </div>
            )}
            <CleanupItems result={preview} />
            <div className="modal-actions">
              <button className="secondary-button" onClick={resetFlow} disabled={busy}><ArrowLeft size={14} /> Back</button>
              <button className="secondary-button" onClick={onClose} disabled={busy}>Close</button>
              <button
                className={mode === "permanent_delete" ? "primary-button danger-button" : "primary-button"}
                onClick={() => void handleExecute()}
                disabled={busy || !preview.plan.ready}
              >
                {busy ? <span className="spinner" /> : <Trash2 size={14} />}
                {mode === "permanent_delete" ? "Confirm permanent delete" : "Confirm recycle-bin cleanup"}
              </button>
            </div>
          </>
        )}

        {step === "result" && result && (
          <>
            <CleanupResultSummary result={result} />
            {result.refusal && (
              <div className="error-box"><AlertTriangle size={15} /><div><strong>Run refused: {humanizeCode(result.refusal)}</strong><div>{REFUSAL_LABELS[result.refusal] ?? "Nothing further was touched."}</div></div></div>
            )}
            {!result.refusal && result.summary.completed === 0 && result.summary.failed === 0 && (
              <div className="warning-box"><AlertTriangle size={15} /><div>No item completed. Nothing was removed.</div></div>
            )}
            {!result.backend.removalSupported && (
              <div className="warning-box">
                <AlertTriangle size={15} />
                <div><strong>Backend {result.backend.name} does not remove files in this build.</strong><div>{result.backend.note}</div></div>
              </div>
            )}
            <div className="audit-path">
              <ShieldCheck size={15} />
              <div><strong>Audit log</strong><small>{result.auditPath ?? "No audit log was opened for this run."}</small></div>
            </div>
            <CleanupItems result={result} />
            <div className="modal-actions">
              <button className="primary-button" onClick={onClose} disabled={busy}>Done</button>
            </div>
          </>
        )}
      </div>
    </div>
  );
}

function CleanupResultSummary({ result }: { result: CleanupResult }) {
  return (
    <>
      <div className="plan-status-row">
        <span className={`pill ${result.plan.ready ? "ok" : "warn"}`}>{result.plan.ready ? "PLAN READY" : "PLAN BLOCKED"}</span>
        <span className="pill">{result.mode === "recycle_bin" ? "RECYCLE BIN" : "PERMANENT DELETE"}</span>
        <span className="pill">{result.dryRun ? "DRY RUN" : "EXECUTED"}</span>
        <span className="pill">OP {result.operationId}</span>
      </div>
      <div className="summary-grid">
        <div><span>{result.dryRun ? "Would affect" : "Affected"}</span><strong>{formatBytes(result.affectedBytes)}</strong></div>
        <div><span>Selected items</span><strong>{result.plan.selectedCount} / {result.plan.itemCount}</strong></div>
        <div><span>{result.dryRun ? "Verified" : "Completed"}</span><strong>{result.dryRun ? result.summary.verified : result.summary.completed}</strong></div>
        <div><span>Blocked / skipped / failed</span><strong>{result.summary.blocked} / {result.summary.skipped} / {result.summary.failed + result.summary.partial}</strong></div>
      </div>
      {result.plan.scopes.length > 0 && (
        <div className="muted-note scope-note">
          Cleanup scope{result.plan.scopes.length === 1 ? "" : "s"}: {result.plan.scopes.join(", ")}
        </div>
      )}
    </>
  );
}

function CleanupItems({ result }: { result: CleanupResult }) {
  const reportById = new Map(result.items.map((item) => [item.index, item]));
  return (
    <div className="modal-scroll cleanup-items">
      {result.plan.items.map((item) => {
        const report = reportById.get(item.index);
        const verdict = report?.verdict ?? "";
        const refusal = report?.refusal ?? "";
        const blockReason = report?.blockReason ?? item.blockReason ?? "";
        return (
          <div className="cleanup-result-item" key={item.index}>
            <div className="cleanup-result-head">
              <div>
                <strong>{item.originKind === "duplicate_copy" ? "Duplicate copy" : (RULE_TITLES[item.originDetail] ?? item.originDetail)}</strong>
                <small>{item.size !== null ? formatBytes(item.size) : "size unknown"}{item.modified ? ` · modified ${formatDate(item.modified)}` : ""}</small>
              </div>
              <span className={`pill ${item.status === "selected" ? "ok" : "warn"}`}>
                {item.status === "selected" ? "SELECTED" : "BLOCKED"}
              </span>
            </div>
            {item.paths.map((path) => <div className="path-text" key={path}>{path}</div>)}
            {item.keeper && <div className="muted-note">Keeper: {item.keeper}</div>}
            {item.blockReason && <div className="muted-note">Selection block: {humanizeCode(item.blockReason, BLOCK_REASON_LABELS)}</div>}
            {report && (
              <div className={`verdict-line verdict-${verdict || "none"}`}>
                <strong>{humanizeCode(verdict)}</strong>
                {blockReason && verdict === "blocked" ? ` · ${humanizeCode(blockReason, BLOCK_REASON_LABELS)}` : ""}
                {refusal ? ` · ${humanizeCode(refusal)}` : ""}
                {report.observedSize !== null ? ` · observed ${formatBytes(report.observedSize)}` : ""}
              </div>
            )}
            {report && report.paths.map((pathResult) => (
              <div className="path-result" key={pathResult.path}>
                <span className="ellipsis" title={pathResult.path}>{pathResult.path}</span>
                <span className={`outcome outcome-${pathResult.outcome}`}>
                  {humanizeCode(pathResult.outcome)}
                  {pathResult.destination ? ` → ${pathResult.destination}` : ""}
                  {pathResult.message ? ` · ${pathResult.message}` : ""}
                </span>
              </div>
            ))}
          </div>
        );
      })}
    </div>
  );
}

export default App;
