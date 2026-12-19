import { useCallback, useEffect, useMemo, useState } from "react";
import type { LucideIcon } from "lucide-react";
import {
  Activity, AlertTriangle, ArrowDownRight, ArrowLeft, ArrowUpRight, BarChart3, CheckCircle2,
  ChevronDown, ChevronRight, CircleHelp, Clock3, Database, FileSearch, Folder, FolderOpen,
  HardDrive, History, LayoutDashboard, Moon, MoreHorizontal, Play, RefreshCw, Search, Settings2,
  ShieldCheck, Sparkles, Sun, Trash2, X
} from "lucide-react";
import {
  browseDirectory, cancelAnalysis, cancelScan, executeCleanup,
  getBackendStatus, getCachedAnalysis, getDashboard, getHistory, isTauri, listenAnalysisProgress,
  listenScanProgress, previewCleanup, runAnalysis, startScan
} from "./lib/bridge";
import type {
  AnalysisProgressView, AnalysisView, BackendInfo, BrowseView, CleanupRequest, CleanupResult,
  CleanupSelection, Dashboard, DuplicateGroupView, EvidenceView, HistoryEntry, RecommendationView,
  ScanProgressView, VolumeAnalysisView, VolumeView
} from "./lib/bridge";
import {
  CATEGORY_COLORS, basename, errorMessage, formatBytes, formatDate, formatDateTime,
  formatDuration, formatNumber, formatRelativeAge, humanizeCode
} from "./lib/format";
import { useI18n } from "./lib/I18nContext";
import type { I18nValue } from "./lib/I18nContext";
import type { MessageKey } from "./lib/i18n";
import { en } from "./lib/messages.en";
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

type TFn = I18nValue["t"];
type TnFn = I18nValue["tn"];

const PAGE_LABEL_KEYS: Record<Page, MessageKey> = {
  Overview: "page.overview",
  Drives: "page.drives",
  Analysis: "page.analysis",
  Recommendations: "page.recommendations",
  History: "page.history",
  Cleanup: "page.cleanup"
};

const PAGE_DESC_KEYS: Record<Exclude<Page, "Overview">, MessageKey> = {
  Drives: "page.drives.desc",
  Analysis: "page.analysis.desc",
  Recommendations: "page.recommendations.desc",
  History: "page.history.desc",
  Cleanup: "page.cleanup.desc"
};

// Stored in `backendError` when the Rust backend is not reachable, so the banner
// is translated at render time and follows runtime language switches.
const BACKEND_NOT_CONNECTED = "__backend_not_connected__";

// Backend-provided English sentences that have a dictionary entry. Matched by exact
// text; anything unknown is shown as received (never guessed or rewritten).
const BACKEND_TEXT_KEYS = new Map<string, MessageKey>(
  (
    [
      "recs.note.largeDirectory",
      "recs.note.duplicates",
      "recs.note.notSelectable",
      "dup.groupNote",
      "dup.reason.keeper",
      "dup.reason.hard_link",
      "backendNote.linux"
    ] as MessageKey[]
  ).map((key) => [en[key], key])
);

const CATEGORY_KEY_BY_NAME = new Map<string, string>(
  (Object.keys(en) as MessageKey[])
    .filter((key) => key.startsWith("category."))
    .map((key) => [en[key], key.slice("category.".length)])
);

/** Translates a machine code through `<prefix>.<code>`; falls back to the raw code. */
function codeLabel(t: TFn, prefix: string, code: string | null | undefined, fallback?: string): string {
  if (!code) return fallback ?? "";
  const key = `${prefix}.${code}`;
  return key in en ? t(key as MessageKey) : (fallback ?? humanizeCode(code));
}

function ruleTag(t: TFn, ruleId: string): string {
  return codeLabel(t, `rule.${ruleId}`, "tag", ruleId.toUpperCase());
}

function ruleTitle(t: TFn, ruleId: string, fallback: string): string {
  return codeLabel(t, `rule.${ruleId}`, "title", fallback);
}

function ruleShortTitle(t: TFn, ruleId: string, fallback: string): string {
  return ruleId === "large_directory" ? t("rule.large_directory.short") : ruleTitle(t, ruleId, fallback);
}

function categoryLabel(t: TFn, key: string, name: string): string {
  return codeLabel(t, "category", key, name);
}

function categoryNameLabel(t: TFn, name: string): string {
  const key = CATEGORY_KEY_BY_NAME.get(name);
  return key ? codeLabel(t, "category", key, name) : name;
}

function backendText(t: TFn, text: string): string {
  const key = BACKEND_TEXT_KEYS.get(text);
  return key ? t(key) : text;
}

function backendNoteText(t: TFn, backend: { name: string; note: string }): string {
  const known = BACKEND_TEXT_KEYS.get(backend.note);
  if (known) return t(known);
  if (backend.note.startsWith(`${backend.name}: the Windows Recycle Bin backend`)) {
    return t("backendNote.windows", { name: backend.name });
  }
  if (backend.note.startsWith(`${backend.name}: no verified removal backend`)) {
    return t("backendNote.other", { name: backend.name });
  }
  return backend.note;
}

function duplicateReasonText(t: TFn, reason: string): string {
  return BACKEND_TEXT_KEYS.has(reason) ? backendText(t, reason) : codeLabel(t, "dup.reason", reason);
}

function formatDecimal(intl: string, value: number): string {
  return new Intl.NumberFormat(intl, { minimumFractionDigits: 1, maximumFractionDigits: 1 }).format(value);
}

type Notice = { kind: "info" | "error" | "success"; text: string };
type SelectionEntry = {
  key: string;
  volumeId: number;
  /** Rule id for recommendations, null for duplicate copies; the label is built at render time. */
  ruleId: string | null;
  title: string;
  detail: string;
  size: number;
  selection: CleanupSelection;
};

function duplicateKey(volumeId: number, groupHash: string, copyPath: string): string {
  return `dup:${volumeId}:${groupHash}:${copyPath}`;
}

function entryLabel(t: TFn, entry: SelectionEntry): string {
  return entry.ruleId === null ? t("items.duplicateCopy") : ruleShortTitle(t, entry.ruleId, entry.title);
}

function App() {
  const { t, tn, intl } = useI18n();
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
        setBackendError(BACKEND_NOT_CONNECTED);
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
      setNotice({ kind: "error", text: t("error.backendUnavailable") });
      return;
    }
    if (scanning) return;
    setScanning(true);
    setScanProgress(null);
    setNotice({
      kind: "info",
      text: path ? t("notice.scanningPath", { path }) : t("notice.scanningStorage")
    });
    try {
      const result = await startScan(path);
      setNotice({
        kind: "success",
        text: t("notice.scanComplete", {
          scope:
            t("notice.scanScope", { scope: result.volumeLabel }) +
            (result.scope ? t("notice.scanScope", { scope: result.scope }) : ""),
          files: tn("count.files", result.files),
          size: formatBytes(result.totalBytes),
          added: result.changes.added,
          modified: result.changes.modified,
          removed: result.changes.removed,
          skipped:
            result.skippedDirs > 0
              ? t("notice.scanSkipped", { folders: tn("count.folders", result.skippedDirs) })
              : ""
        })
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
      setNotice({ kind: "info", text: t("notice.cancellingScan") });
    } catch (error) {
      setNotice({ kind: "error", text: errorMessage(error) });
    }
  }

  async function handleAnalysis(withDuplicates: boolean) {
    if (!isTauri()) {
      setNotice({ kind: "error", text: t("error.backendUnavailable") });
      return;
    }
    if (analysisRunning) return;
    setAnalysisRunning(true);
    setAnalysisProgress(null);
    setNotice({ kind: "info", text: t("notice.analysisRunning") });
    try {
      const view = await runAnalysis(withDuplicates);
      setAnalysis(view);
      setSelected({});
      setNotice({
        kind: "success",
        text: t("notice.analysisComplete", {
          recs: tn("count.recs", view.recommendationCount),
          duplicates: withDuplicates ? t("notice.duplicatesIncluded") : ""
        })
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
      setNotice({ kind: "info", text: t("notice.cancellingAnalysis") });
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
          ruleId: rec.ruleId,
          title: rec.title,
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
          ruleId: null,
          title: "",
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
        .toLocaleDateString(intl, { weekday: "long", month: "long", day: "numeric", year: "numeric" })
        .toUpperCase(),
    [intl]
  );
  const greeting = useMemo(() => {
    const hour = new Date().getHours();
    if (hour < 12) return t("greeting.morning");
    if (hour < 18) return t("greeting.afternoon");
    return t("greeting.evening");
  }, [t]);

  function openCleanup() {
    if (selectionEntries.length === 0) {
      setPage("Cleanup");
      setNotice({ kind: "info", text: t("notice.selectBeforeCleanup") });
      return;
    }
    setCleanupOpen(true);
  }

  function handleExecuted(result: CleanupResult) {
    setSelected({});
    const modeLabel = result.mode === "recycle_bin" ? t("notice.mode.recycle") : t("notice.mode.permanent");
    const failed = result.summary.failed + result.summary.partial;
    if (result.refusal) {
      setNotice({
        kind: "error",
        text: t("notice.cleanupRefused", {
          code: humanizeCode(result.refusal),
          reason: codeLabel(t, "refusal", result.refusal, t("notice.cleanupRefusalFallback"))
        })
      });
    } else if (failed > 0 || result.summary.completed === 0) {
      setNotice({
        kind: "error",
        text: t("notice.cleanupFailed", {
          mode: modeLabel,
          failed,
          affected:
            result.affectedBytes > 0
              ? t("notice.cleanupFailedAffected", { size: formatBytes(result.affectedBytes) })
              : t("notice.cleanupNothingRemoved"),
          backend: result.backend.removalSupported ? "" : ` · ${backendNoteText(t, result.backend)}`
        })
      });
    } else {
      setNotice({
        kind: "success",
        text: t("notice.cleanupCompleted", {
          mode: modeLabel,
          items: tn("count.items", result.summary.completed),
          size: formatBytes(result.affectedBytes)
        })
      });
    }
    void refreshData();
    if (result.affectedBytes > 0) setAnalysis(null);
  }

  const footerStatus = backendError
    ? t("app.backendUnavailable")
    : backend
      ? backend.removalSupported
        ? t("app.backendReady", { name: backend.name })
        : t("app.previewOnly")
      : t("app.connectingBackend");
  const backendErrorText =
    backendError === BACKEND_NOT_CONNECTED ? t("error.backendUnavailable") : backendError;

  return (
    <div className={dark ? "app dark" : "app"}>
      <aside className="sidebar">
        <div className="brand">
          <div className="brand-mark"><span /><i /></div>
          <div><div className="brand-name">elora</div><div className="brand-caption">{t("app.brandCaption")}</div></div>
        </div>

        <div className="workspace-label">{t("app.workspaceLabel")}</div>
        <nav className="nav-list">
          {nav.map(({ name, icon: Icon }) => (
            <button key={name} className={`nav-item ${page === name ? "active" : ""}`} onClick={() => setPage(name)}>
              <Icon size={17} strokeWidth={1.8} /><span>{t(PAGE_LABEL_KEYS[name])}</span>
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
          <div className="drive-heading"><span>{t("app.yourStorage")}</span><MoreHorizontal size={17} /></div>
          <div className="mini-drive-icon"><HardDrive size={17} /></div>
          {primaryVolume ? (
            <>
              <div className="mini-drive-title">
                {primaryVolume.label}
                <span className={primaryVolume.online ? "status-dot" : "status-dot offline"} />
              </div>
              <div className="mini-drive-sub">
                {primaryVolume.mountPoint ?? t("app.noMount")} · {formatBytes(primaryVolume.totalBytes)}
              </div>
              <div className="mini-progress"><span style={{ width: `${usedPercent}%` }} /></div>
              <div className="mini-drive-meta">
                <span>
                  {primaryVolume.availableBytes === null
                    ? t("app.capacityUnavailable")
                    : t("app.usedValue", { size: formatBytes(primaryVolume.usedBytes) })}
                </span>
                <span>{primaryVolume.availableBytes === null ? "—" : `${usedPercent}%`}</span>
              </div>
            </>
          ) : (
            <>
              <div className="mini-drive-title">{t("app.noVolumeTitle")}</div>
              <div className="mini-drive-sub">{booted ? t("app.noVolumeDesc") : t("app.loading")}</div>
            </>
          )}
        </div>

        <div className="sidebar-bottom">
          <div className="privacy-note"><ShieldCheck size={16} /><span>{t("app.privacy")}</span></div>
          <button className="nav-item settings-item" onClick={() => setPage("Overview")}><Settings2 size={17} />{t("app.settings")}</button>
          <div className="profile">
            <div className="avatar">E</div>
            <div><strong>{t("app.workspaceName")}</strong><small>{t("app.localEnv")}</small></div>
            <MoreHorizontal size={17} />
          </div>
        </div>
      </aside>

      <main className="main">
        <header className="topbar">
          <div className="breadcrumb">{t("app.workspace")} <span>/</span> <strong>{t(PAGE_LABEL_KEYS[page])}</strong></div>
          <div className="top-actions">
            <div className={backendError ? "local-badge offline" : "local-badge"}>
              <span /> {backendError ? t("app.backendOffline") : t("app.localMode")}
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
              <h1>{page === "Overview" ? greeting : t(PAGE_LABEL_KEYS[page])}</h1>
              <p>{page === "Overview" ? t("overview.subtitle") : t(PAGE_DESC_KEYS[page])}</p>
            </div>
            <div className="heading-actions">
              <button className="secondary-button" onClick={() => setBrowseOpen(true)} disabled={scanning || !isTauri()}>
                <FolderOpen size={14} /> {t("action.scanFolder")}
              </button>
              <button className="primary-button" onClick={() => { void handleScan(); }} disabled={scanning || !isTauri()}>
                {scanning ? <span className="spinner" /> : <Play size={15} fill="currentColor" />}
                {scanning ? t("action.scanning") : t("action.scanStorage")}
              </button>
            </div>
          </div>

          {backendError && (
            <div className="notice error">
              <AlertTriangle size={16} />{backendErrorText}
              <button onClick={() => setBackendError(null)}><X size={15} /></button>
            </div>
          )}
          {!booted && !backendError && (
            <div className="notice"><Activity size={16} />{t("app.connectingNotice")}</div>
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
                {scanning ? t("progress.scanning") : t("progress.lastScan")}
                {scanProgress
                  ? t("progress.scanDetail", {
                      files: tn("count.files", scanProgress.files),
                      folders: tn("count.folders", scanProgress.dirs),
                      bytes: formatBytes(scanProgress.bytes),
                      skipped: scanProgress.skipped > 0 ? t("progress.scanSkipped", { count: scanProgress.skipped }) : ""
                    })
                  : ` · ${t("progress.preparing")}`}
              </span>
              {scanning && (
                <button className="text-button" onClick={() => { void handleCancelScan(); }}>{t("action.cancelScan")}</button>
              )}
            </div>
          )}
          {analysisRunning && (
            <div className="progress-strip">
              <span className="spinner dark-spinner" />
              <span>
                {t("progress.analysis", {
                  detail: analysisProgress ? describeAnalysisProgress(t, analysisProgress) : t("progress.preparing")
                })}
              </span>
              <button className="text-button" onClick={() => { void handleCancelAnalysis(); }}>{t("action.cancelAnalysis")}</button>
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
              backendError={backendErrorText}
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
            <span>ELORA <b>{t("app.footerVersion")}</b></span>
            <span><span className={backendError ? "footer-dot offline" : "footer-dot"} /> {footerStatus} <span className="footer-sep">·</span> {t("app.localProcessing")}</span>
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

function describeAnalysisProgress(t: TFn, progress: AnalysisProgressView): string {
  const stage = progress.stage
    ? t("progress.stageSuffix", { stage: codeLabel(t, "progress.stage", progress.stage) })
    : "";
  const phase = codeLabel(t, "progress.phase", progress.phase);
  if (progress.phase === "duplicates") {
    const where =
      progress.scope !== null && progress.scope !== ""
        ? t("progress.duplicatesInScope", { scope: progress.scope })
        : progress.rootId !== null
          ? t("progress.duplicatesInRoot", { id: progress.rootId })
          : "";
    return t("progress.duplicates", {
      phase,
      where,
      stage,
      done: formatNumber(progress.filesDone),
      total: formatNumber(progress.filesTotal),
      bytes: formatBytes(progress.bytesRead)
    });
  }
  return `${phase}${stage}`;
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
  const { t, tn } = useI18n();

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
    ? t("overview.lastScan", { age: formatRelativeAge(primaryVolume.lastScannedAt) })
    : t("overview.noScanYet");

  const categories = dashboard?.categories ?? [];

  return (
    <>
      {!dashboard && (
        <div className="panel empty-panel">
          <EmptyState
            icon={HardDrive}
            title={t("overview.noData.title")}
            description={isTauri() ? t("overview.noData.descTauri") : t("overview.noData.descBrowser")}
          />
        </div>
      )}
      {dashboard && (
        <>
          <section className="metric-grid">
            <Metric
              icon={Database}
              label={t("metric.totalStorage")}
              value={formatBytes(totalCapacity)}
              note={t("metric.acrossDrives", { drives: tn("count.drivesConnected", onlineVolumes.length) })}
              trend="neutral"
            />
            <Metric
              icon={HardDrive}
              label={t("metric.spaceUsed")}
              value={capacityComplete ? formatBytes(totalUsed) : t("metric.unavailable")}
              note={usedPct !== null ? t("metric.usedOfTotal", { pct: usedPct }) : t("metric.capacityNotReported")}
              trend="up"
            />
            <Metric
              icon={Folder}
              label={t("metric.filesIndexed")}
              value={formatNumber(dashboard.totalFilesIndexed)}
              note={lastScanLabel}
              trend="neutral"
            />
            <Metric
              icon={Sparkles}
              label={t("metric.recommendations")}
              value={analysis ? formatNumber(analysis.recommendationCount) : t("metric.notAnalyzed")}
              note={
                analysis
                  ? analysis.recommendationCount === 0
                    ? t("overview.noRecs")
                    : t("overview.recsAvailable")
                  : t("overview.runAnalysisHint")
              }
              trend="neutral"
            />
          </section>

          <section className="dashboard-grid">
            <div className="panel storage-panel">
              <div className="panel-header">
                <div><div className="panel-kicker">{t("overview.storageKicker")}</div><h2>{t("overview.storageTitle")}</h2></div>
                <button className="subtle-button" onClick={() => onGoTo("Drives")}>{t("action.thisDrive")} <ChevronDown size={14} /></button>
              </div>
              {primaryVolume ? (
                <>
                  <div className="storage-main">
                    <div className="ring-wrap">
                      <svg viewBox="0 0 220 220" className="storage-ring" role="img" aria-label={t("overview.ringAria", { pct: usedPercent, label: primaryVolume.label })}>
                        <circle cx="110" cy="110" r="87" fill="none" stroke="var(--ring-bg)" strokeWidth="17" />
                        <circle cx="110" cy="110" r="87" fill="none" stroke="#bf4121" strokeWidth="17" strokeLinecap="round" strokeDasharray={`${2 * Math.PI * 87 * usedPercent / 100} ${2 * Math.PI * 87}`} transform="rotate(-90 110 110)" />
                      </svg>
                      <div className="ring-center">
                        <strong>{primaryVolume.availableBytes === null ? "—" : `${usedPercent}%`}</strong>
                        <span>{primaryVolume.availableBytes === null ? t("overview.capacityNa") : t("overview.used")}</span>
                      </div>
                    </div>
                    <div className="storage-legend">
                      <div className="legend-total"><span>{t("overview.usedSpace")}</span><strong>{formatBytes(primaryVolume.usedBytes)}</strong></div>
                      <div className="legend-total"><span>{t("overview.available")}</span><strong>{formatBytes(primaryVolume.availableBytes)}</strong></div>
                      <div className="legend-divider" />
                      {categories.length === 0 && <div className="legend-note">{t("overview.noCategories")}</div>}
                      {categories.slice(0, 5).map((category, index) => (
                        <div className="legend-row" key={category.key}>
                          <span className="legend-name"><i style={{ background: CATEGORY_COLORS[index % CATEGORY_COLORS.length] }} />{categoryLabel(t, category.key, category.name)}</span>
                          <strong>{formatBytes(category.bytes)}</strong>
                        </div>
                      ))}
                    </div>
                  </div>
                  <div className="storage-bottom">
                    <div><HardDrive size={16} /><strong>{primaryVolume.label}</strong><span>{primaryVolume.mountPoint ?? "—"}</span></div>
                    <span>{primaryVolume.fileSystem || t("overview.unknownFs")} · {formatBytes(primaryVolume.totalBytes)} · {primaryVolume.online ? t("overview.online") : t("overview.offline")}</span>
                  </div>
                </>
              ) : (
                <EmptyState icon={HardDrive} title={t("overview.noVolumes.title")} description={t("overview.noVolumes.desc")} />
              )}
            </div>

            <div className="panel activity-panel">
              <div className="panel-header">
                <div><div className="panel-kicker">{t("overview.activityKicker")}</div><h2>{t("overview.activityTitle")}</h2></div>
                <button className="subtle-button" onClick={() => onGoTo("History")}>{tn("count.scans", history.length)} <ChevronDown size={14} /></button>
              </div>
              <ActivityChart samples={dashboard.samples} />
            </div>
          </section>

          <section className="lower-grid">
            <div className="panel recommendations-panel">
              <div className="panel-header">
                <div><div className="panel-kicker">{t("overview.insightsKicker")}</div><h2>{t("overview.insightsTitle")}</h2></div>
                <button className="text-button" onClick={() => onGoTo("Recommendations")}>{t("action.viewAll")} <ArrowUpRight size={14} /></button>
              </div>
              {analysis === null && (
                <EmptyState icon={Sparkles} title={t("overview.noAnalysis.title")} description={t("overview.noAnalysis.desc")} compact />
              )}
              {analysis !== null && recommendations.length === 0 && (
                <EmptyState icon={CheckCircle2} title={t("overview.allClear.title")} description={t("overview.allClear.desc")} compact />
              )}
              {recommendations.slice(0, 3).map((rec) => (
                <Insight
                  key={rec.key}
                  icon={rec.ruleId === "duplicate_files" ? FileSearch : rec.ruleId === "large_directory" ? Folder : FolderOpen}
                  title={ruleTitle(t, rec.ruleId, rec.title)}
                  detail={`${rec.path}${rec.stale ? t("overview.staleSuffix") : ""}`}
                  size={formatBytes(rec.reclaimableBytes)}
                  tag={rec.stale ? t("overview.staleTag") : ruleTag(t, rec.ruleId)}
                />
              ))}
            </div>
            <div className="panel scan-panel">
              <div className="scan-icon"><Activity size={20} /></div>
              <div className="panel-kicker">{t("overview.scanKicker")}</div>
              <h2>{t("overview.scanTitle")}</h2>
              <p>{t("overview.scanDesc")}</p>
              <button className="secondary-button full-button" onClick={onScan} disabled={scanning}>
                <Play size={14} /> {scanning ? t("action.scanning") : t("action.startScan")}
              </button>
              <button className="secondary-button full-button spaced-button" onClick={onScanFolder} disabled={scanning}>
                <FolderOpen size={14} /> {t("action.scanFolder")}
              </button>
              <div className="last-scan">
                <span className={latestScan ? "footer-dot" : "footer-dot offline"} />
                {latestScan ? t("overview.recentScan", { age: formatRelativeAge(latestScan.startedAt), label: latestScan.volumeLabel }) : t("overview.noScanCompleted")}
              </div>
            </div>
          </section>
        </>
      )}
    </>
  );
}

function ActivityChart({ samples }: { samples: Dashboard["samples"] }) {
  const { t, tn, intl } = useI18n();
  const sorted = useMemo(
    () => [...samples].sort((left, right) => left.capturedAt - right.capturedAt).slice(-24),
    [samples]
  );

  if (sorted.length < 2) {
    return (
      <>
        <div className="chart-summary"><strong>—</strong><span className="muted">{t("chart.notEnough")}</span></div>
        <div className="chart-empty">
          {t("chart.empty")}
        </div>
        <div className="chart-footnote"><span className="chart-key" /> {t("chart.footnote")} <span className="muted">{t("chart.sampleCount", { samples: tn("count.samples", sorted.length) })}</span></div>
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
          {deltaPct === null ? tn("count.samples", sorted.length) : t("chart.overSamples", { pct: formatDecimal(intl, Math.abs(deltaPct)), samples: tn("count.samples", sorted.length) })}
        </span>
      </div>
      <div className="chart">
        <div className="chart-y">{yTicks.map((tick, index) => <span key={index}>{formatBytes(tick)}</span>)}</div>
        <svg viewBox="0 0 470 160" preserveAspectRatio="none" className="chart-svg" role="img" aria-label={t("chart.aria")}>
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
      <div className="chart-footnote"><span className="chart-key" /> {t("chart.footnote")} <span className="muted">{t("chart.samplesFromScans", { samples: tn("count.samples", sorted.length) })}</span></div>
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
  const { t, tn } = useI18n();
  const volumes = dashboard?.volumes ?? [];
  return (
    <div className="panel section-panel">
      <div className="section-intro">
        <div className="section-icon"><HardDrive size={20} /></div>
        <div><h2>{t("drives.title")}</h2><p>{t("drives.desc")}</p></div>
        <div className="section-actions">
          <button className="secondary-button" onClick={onBrowse} disabled={scanning}><FolderOpen size={14} /> {t("action.browseFolders")}</button>
          <button className="primary-button" onClick={onScanAll} disabled={scanning}><RefreshCw size={14} /> {t("action.scanDefault")}</button>
        </div>
      </div>

      {volumes.length === 0 && (
        <EmptyState icon={HardDrive} title={t("drives.empty.title")} description={t("drives.empty.desc")} />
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
                      {volume.mountPoint ?? t("app.noMount")} · {volume.fileSystem || t("overview.unknownFs")} · {codeLabel(t, "media", volume.media, volume.media.toUpperCase())}
                    </span>
                  </div>
                </div>
                <div className="volume-tags">
                  <span className={`pill ${volume.online ? "ok" : "warn"}`}>{volume.online ? t("drives.pill.online") : t("drives.pill.offline")}</span>
                  {volume.readOnly && <span className="pill warn">{t("drives.pill.readOnly")}</span>}
                  <span className="pill">{t("drives.pill.generation", { n: volume.indexGeneration })}</span>
                </div>
              </div>

              <div className="volume-body">
                <div className="volume-capacity">
                  <div className="meta-grid">
                    <div><span>{t("drives.meta.total")}</span><strong>{formatBytes(total)}</strong></div>
                    <div><span>{t("drives.meta.used")}</span><strong>{formatBytes(volume.usedBytes)}</strong></div>
                    <div><span>{t("drives.meta.available")}</span><strong>{formatBytes(volume.availableBytes)}</strong></div>
                    <div><span>{t("drives.meta.indexed")}</span><strong>{formatBytes(volume.indexedBytes)} · {tn("count.files", volume.filesIndexed)}</strong></div>
                  </div>
                  <div className="progress-track"><span style={{ width: `${usedPct ?? 0}%` }} /></div>
                  <div className="volume-meta">
                    <span>{usedPct === null ? t("metric.capacityNotReported") : t("drives.usedPct", { pct: usedPct })}</span>
                    <span>{t("drives.lastScan", { value: volume.lastScannedAt ? formatDateTime(volume.lastScannedAt) : t("drives.never") })}</span>
                  </div>
                </div>

                <div className="volume-roots">
                  <div className="mini-label">{t("drives.scanRoots")}</div>
                  {volume.roots.length === 0 && <span className="muted-note">{t("drives.noRoots")}</span>}
                  {volume.roots.map((root) => (
                    <div className="root-row" key={root.id}>
                      <Folder size={14} />
                      <div>
                        <strong>{root.scope === "" ? t("history.wholeVolume") : root.scope}</strong>
                        <small>{t("drives.rootCounts", { files: tn("count.files", root.files), folders: tn("count.folders", root.dirs), size: formatBytes(root.bytes) })}</small>
                      </div>
                    </div>
                  ))}
                </div>
              </div>

              <div className="volume-actions">
                <span className="muted-note">{t("drives.confidencePolicy", { confidence: codeLabel(t, "confidence", volume.confidence, volume.confidence), policy: codeLabel(t, "policy", volume.scanPolicy, volume.scanPolicy) })}</span>
                <button
                  className="secondary-button"
                  disabled={scanning || !volume.mountPoint || !isTauri()}
                  onClick={() => volume.mountPoint && onScanVolume(volume.mountPoint)}
                >
                  <RefreshCw size={13} /> {t("action.scanThisVolume")}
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
  const { t } = useI18n();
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
          {t("analysis.includeDuplicates")}
          <small>{t("analysis.includeDuplicatesHint")}</small>
        </span>
      </label>
      <div className="control-buttons">
        {running ? (
          <button className="secondary-button" onClick={onCancel}><X size={14} /> {t("action.cancelAnalysis")}</button>
        ) : (
          <button className="primary-button" onClick={() => onRun(includeDuplicates)} disabled={scanning || !isTauri()}>
            <Sparkles size={14} /> {scanning ? t("action.waitForScan") : t("action.runAnalysis")}
          </button>
        )}
      </div>
      {running && progress && <div className="progress-detail">{t("progress.currentStep", { detail: describeAnalysisProgress(t, progress) })}</div>}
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
  const { t, tn } = useI18n();
  return (
    <div className="panel section-panel">
      <div className="section-intro">
        <div className="section-icon"><BarChart3 size={20} /></div>
        <div><h2>{t("analysis.title")}</h2><p>{t("analysis.desc")}</p></div>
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
        <EmptyState icon={BarChart3} title={t("analysis.empty.title")} description={t("analysis.empty.desc")} />
      )}

      {analysis && (
        <>
          <div className="analysis-meta">
            <span>{t("analysis.generated", { date: formatDateTime(analysis.generatedAt) })}</span>
            <span>·</span>
            <span>{tn("count.recs", analysis.recommendationCount)}</span>
            <span>·</span>
            <span>{analysis.recommendationCount === 0 ? t("analysis.noRecs") : t("analysis.recsAvailable")}</span>
            <span>·</span>
            <span>{analysis.includeDuplicates ? t("analysis.duplicatesIncluded") : t("analysis.duplicatesExcluded")}</span>
          </div>
          {analysis.volumes.map((volume) => <VolumeAnalysisCard key={volume.volume.id} volume={volume} />)}
        </>
      )}
    </div>
  );
}

function VolumeAnalysisCard({ volume }: { volume: VolumeAnalysisView }) {
  const { t, tn, intl } = useI18n();
  const analysisVolume = volume;
  const totalCategoryBytes = analysisVolume.categories.reduce((sum, category) => sum + category.bytes, 0);
  return (
    <div className="analysis-volume">
      <div className="analysis-volume-head">
        <div>
          <strong>{analysisVolume.volume.label}</strong>
          <span className="volume-sub">
            {analysisVolume.volume.mountPoint ?? t("app.noMount")} · {t("analysis.indexedCount", { files: tn("count.files", analysisVolume.volume.filesIndexed) })}
          </span>
        </div>
        <div className="volume-tags">
          {analysisVolume.freshness.stale && <span className="pill warn">{t("analysis.stalePill", { age: formatRelativeAge(analysisVolume.freshness.lastScannedAt) })}</span>}
          {!analysisVolume.freshness.stale && analysisVolume.freshness.lastScannedAt && (
            <span className="pill ok">{t("analysis.scannedPill", { age: formatRelativeAge(analysisVolume.freshness.lastScannedAt).toUpperCase() })}</span>
          )}
          {!analysisVolume.analyzed && <span className="pill warn">{t("analysis.skippedPill")}</span>}
        </div>
      </div>

      {!analysisVolume.analyzed && (
        <div className="info-box">
          <AlertTriangle size={15} />
          {t("analysis.skippedNote", {
            reason: analysisVolume.skipReason
              ? codeLabel(t, "skip", analysisVolume.skipReason)
              : t("analysis.skippedFallback").replace(/\.$/, "")
          })}
        </div>
      )}

      {analysisVolume.analyzed && analysisVolume.totals && (
        <>
          <div className="stat-grid">
            <div><span>{t("analysis.indexedSize")}</span><strong>{formatBytes(analysisVolume.totals.bytes)}</strong></div>
            <div><span>{t("analysis.files")}</span><strong>{formatNumber(analysisVolume.totals.fileCount)}</strong></div>
            <div><span>{t("analysis.folders")}</span><strong>{formatNumber(analysisVolume.totals.dirCount)}</strong></div>
            <div>
              <span>{t("analysis.growth")}</span>
              <strong>
                {analysisVolume.growth?.bytesPerDay === null || analysisVolume.growth === null
                  ? t("analysis.notEnoughHistory")
                  : t(analysisVolume.growth.bytesPerDay >= 0 ? "analysis.growthUp" : "analysis.growthDown", {
                      bytes: formatBytes(Math.abs(analysisVolume.growth.bytesPerDay))
                    })}
              </strong>
            </div>
          </div>

          <div className="analysis-columns">
            <div>
              <div className="mini-label">{t("analysis.categories")}</div>
              {analysisVolume.categories.length === 0 && <span className="muted-note">{t("analysis.noFiles")}</span>}
              {analysisVolume.categories.map((category, index) => {
                const pct = totalCategoryBytes > 0 ? Math.round((category.bytes / totalCategoryBytes) * 100) : 0;
                return (
                  <div className="bar-row" key={category.key}>
                    <div className="bar-head">
                      <span><i style={{ background: CATEGORY_COLORS[index % CATEGORY_COLORS.length] }} />{categoryLabel(t, category.key, category.name)}</span>
                      <strong>{t("analysis.categoryRow", { size: formatBytes(category.bytes), files: tn("count.files", category.fileCount), pct })}</strong>
                    </div>
                    <div className="bar-track"><span style={{ width: `${pct}%`, background: CATEGORY_COLORS[index % CATEGORY_COLORS.length] }} /></div>
                  </div>
                );
              })}
            </div>
            <div className="analysis-side">
              <div className="mini-label">{t("analysis.largestFolders")}</div>
              {analysisVolume.largestDirectories.length === 0 && <span className="muted-note">{t("analysis.noFolderData")}</span>}
              {analysisVolume.largestDirectories.slice(0, 6).map((dir) => (
                <div className="kv-row" key={dir.path}>
                  <span className="ellipsis" title={dir.path}>{dir.path}</span>
                  <strong>{formatBytes(dir.bytes)}</strong>
                </div>
              ))}

              <div className="mini-label spaced-label">{t("analysis.forecast")}</div>
              <ForecastLine volume={analysisVolume} />

              <div className="mini-label spaced-label">{t("analysis.outliers")}</div>
              {analysisVolume.outliers.length === 0 && <span className="muted-note">{t("analysis.noOutliers")}</span>}
              {analysisVolume.outliers.slice(0, 5).map((outlier, index) => (
                <div className="kv-row" key={`${outlier.path}-${index}`}>
                  <span className="ellipsis" title={outlier.path}>{outlier.kind === "directory" ? t("analysis.outlierFolder") : t("analysis.outlierFile")} · {outlier.path}</span>
                  <strong>{t("analysis.outlierScore", { size: formatBytes(outlier.bytes), score: formatDecimal(intl, outlier.robustScore) })}</strong>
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
  const { t } = useI18n();
  const forecast = volume.forecast;
  if (!forecast) return <span className="muted-note">{t("forecast.unavailable")}</span>;
  let text: string;
  switch (forecast.state) {
    case "full_now":
      text = t("forecast.fullNow");
      break;
    case "not_filling":
      text = t("forecast.notFilling");
      break;
    case "filling":
      text = t("forecast.filling", {
        duration: formatDuration(forecast.daysToFull === null ? null : forecast.daysToFull * 86400),
        at: forecast.forecastAt ? t("forecast.at", { date: formatDate(forecast.forecastAt) }) : "",
        pct: Math.round(forecast.confidence * 100)
      });
      break;
    default:
      text = t("forecast.unknown");
  }
  return (
    <span className="muted-note forecast-note">
      {text}{forecast.partial ? t("forecast.partial") : ""}{forecast.stale ? t("forecast.stale") : ""}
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
  const { t } = useI18n();

  return (
    <div className="panel section-panel">
      <div className="section-intro">
        <div className="section-icon"><Sparkles size={20} /></div>
        <div><h2>{t("recs.title")}</h2><p>{t("recs.desc")}</p></div>
        {selectedCount > 0 && (
          <div className="section-actions">
            <button className="primary-button" onClick={onOpenCleanup}><ShieldCheck size={14} /> {t("action.reviewCleanupCount", { count: selectedCount })}</button>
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
        <EmptyState icon={Sparkles} title={t("recs.empty.title")} description={t("recs.empty.desc")} />
      )}
      {analysis && recommendations.length === 0 && (
        <EmptyState icon={CheckCircle2} title={t("recs.nothing.title")} description={t("recs.nothing.desc")} />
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

function evidenceText(t: TFn, tn: TnFn, evidence: EvidenceView[]): string {
  const parts: string[] = [];
  for (const item of evidence) {
    switch (item.kind) {
      case "size_bytes": parts.push(formatBytes(item.bytes)); break;
      case "category": parts.push(categoryNameLabel(t, item.category)); break;
      case "modified_at": parts.push(t("evidence.modified", { date: formatDate(item.seconds) })); break;
      case "age_secs": parts.push(t("evidence.age", { duration: formatDuration(item.seconds) })); break;
      case "scan_age_secs": parts.push(t("evidence.scanAge", { duration: formatDuration(item.seconds) })); break;
      case "hash": parts.push(t("evidence.hash", { hash: item.hash.slice(0, 10) })); break;
      case "copy_count": parts.push(tn("count.copies", item.count)); break;
      case "aliases": parts.push(tn("count.aliases", item.count)); break;
      case "file_count": parts.push(tn("count.files", item.count)); break;
      case "keeper": parts.push(t("evidence.keeper", { name: basename(item.path) })); break;
    }
    if (parts.length >= 4) break;
  }
  return parts.join(" · ");
}

function RecommendationRow({ rec, checked, onToggle }: { rec: RecommendationView; checked: boolean; onToggle: () => void }) {
  const { t, tn } = useI18n();
  const title = ruleTitle(t, rec.ruleId, rec.title);
  return (
    <div className={`rec-row ${checked ? "selected" : ""}`}>
      <div className="rec-check-wrap">
        {rec.selectable ? (
          <input type="checkbox" className="rec-check" checked={checked} onChange={onToggle} aria-label={t("recs.selectAria", { title })} />
        ) : (
          <span className="review-only-tag">{t("recs.reviewOnly")}</span>
        )}
      </div>
      <div className="rec-main">
        <div className="rec-title">
          <strong>{title}</strong>
          <span className="rule-tag">{ruleTag(t, rec.ruleId)}</span>
          {rec.stale && <span className="pill warn">{t("recs.staleScan")}</span>}
        </div>
        <div className="path-text" title={rec.path}>{rec.path}</div>
        {rec.relatedPaths.length > 0 && (
          <div className="muted-note">{t("recs.related", { paths: rec.relatedPaths.slice(0, 3).join(", ") })}{rec.relatedPaths.length > 3 ? t("recs.relatedMore", { count: rec.relatedPaths.length - 3 }) : ""}</div>
        )}
        <div className="rec-evidence">
          {evidenceText(t, tn, rec.evidence)}{t("recs.evidenceMeta", { confidence: Math.round(rec.confidence * 100), risk: Math.round(rec.risk * 100) })}
        </div>
        {rec.note && <div className="rec-note">{backendText(t, rec.note)}</div>}
      </div>
      <div className="rec-size">
        <strong>{formatBytes(rec.reclaimableBytes)}</strong>
        <span>{t("recs.reclaimable")}</span>
      </div>
    </div>
  );
}

// ---------------------------------------------------------------------------
// History
// ---------------------------------------------------------------------------

function HistoryPage({ history }: { history: HistoryEntry[] }) {
  const { t, tn } = useI18n();
  return (
    <div className="panel section-panel">
      <div className="section-intro">
        <div className="section-icon"><History size={20} /></div>
        <div><h2>{t("history.title")}</h2><p>{t("history.desc")}</p></div>
      </div>
      {history.length === 0 && (
        <EmptyState icon={Clock3} title={t("history.empty.title")} description={t("history.empty.desc")} />
      )}
      {history.map((entry) => (
        <div className="section-row" key={entry.id}>
          <div className="section-row-icon"><Clock3 size={17} /></div>
          <div className="row-main">
            <strong>{entry.volumeLabel} · {entry.rootScope === "" ? t("history.wholeVolume") : entry.rootScope}</strong>
            <small>
              {t("history.rowMeta", { date: formatDateTime(entry.startedAt), files: tn("count.files", entry.fileCount), size: formatBytes(entry.bytes) })}
              {entry.skippedDirs > 0 ? t("history.skipped", { folders: tn("count.folders", entry.skippedDirs) }) : ""}
            </small>
          </div>
          <span className="row-status">{codeLabel(t, "status", entry.status, entry.status.toUpperCase())}</span>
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
  const { t, tn } = useI18n();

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
        <div><h2>{t("cleanup.title")}</h2><p>{t("cleanup.desc")}</p></div>
        {selectionEntries.length > 0 && (
          <div className="section-actions">
            <button className="primary-button" onClick={onOpenCleanup}>
              <ShieldCheck size={14} /> {t("action.reviewCleanupCountSize", { count: selectionEntries.length, size: formatBytes(selectedBytes) })}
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
            <strong>{t("cleanup.backendTitle", { name: backend.name, platform: backend.platform })}</strong>
            <div>{backendNoteText(t, backend)}</div>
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
        <EmptyState icon={Trash2} title={t("cleanup.empty.title")} description={t("cleanup.empty.desc")} />
      )}

      {analysis && selectionEntries.length > 0 && (
        <div className="selected-summary">
          <div>
            <strong>{t("cleanup.selectedSummary", { items: tn("count.items", selectionEntries.length), size: formatBytes(selectedBytes) })}</strong>
            <span className="muted-note">{t("cleanup.selectedNote")}</span>
          </div>
          <button className="primary-button" onClick={onOpenCleanup}><ShieldCheck size={14} /> {t("action.reviewCleanup")}</button>
        </div>
      )}

      {analysis && (
        <>
          <div className="mini-label spaced-label">{t("metric.recommendations")}</div>
          {recommendations.length === 0 && <span className="muted-note">{t("cleanup.noRecs")}</span>}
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

          <div className="mini-label spaced-label">{t("cleanup.duplicatesTitle")}</div>
          {!analysis.includeDuplicates && (
            <div className="info-box">
              <AlertTriangle size={15} />
              {t("cleanup.duplicatesExcluded")}
            </div>
          )}
          {analysis.includeDuplicates && groups.length === 0 && (
            <span className="muted-note">{t("cleanup.noDuplicates")}</span>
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
  const { t, tn } = useI18n();
  return (
    <div className="dup-group">
      <div className="dup-head">
        <div>
          <strong>{t("dup.perCopy", { size: formatBytes(group.size), copies: tn("count.copies", group.copies.length) })}</strong>
          <span className="muted-note">
            {t("dup.hashLine", {
              hash: group.hash.slice(0, 16),
              scope: group.rootScope === "" ? t("dup.wholeVolumeScan") : t("dup.scope", { scope: group.rootScope }),
              size: formatBytes(group.reclaimableBytes)
            })}
          </span>
        </div>
        <span className="rule-tag">{t("dup.groupTag")}</span>
      </div>
      {group.note && <div className="rec-note">{backendText(t, group.note)}</div>}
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
                  aria-label={t("dup.selectAria", { path: copy.path })}
                />
              ) : (
                <span className={isKeeper ? "keeper-tag" : "review-only-tag"}>{isKeeper ? t("dup.keep") : t("dup.locked")}</span>
              )}
            </div>
            <div className="rec-main">
              <div className="path-text" title={copy.path}>{copy.path}</div>
              <div className="muted-note">
                {copy.modified ? t("dup.modified", { date: formatDate(copy.modified) }) : t("dup.modifiedUnknown")}
                {copy.alsoLinked.length > 0 ? t("dup.aliasesRemoved", { aliases: tn("count.aliases", copy.alsoLinked.length) }) : ""}
                {copy.reason ? t("dup.reasonSuffix", { reason: duplicateReasonText(t, copy.reason) }) : ""}
              </div>
            </div>
            <div className="rec-size">
              <strong>{formatBytes(copy.size)}</strong>
              <span>{isKeeper ? t("dup.action.keeper") : codeLabel(t, "dup.action", copy.action, copy.action.replace("_", " "))}</span>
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
  const { t } = useI18n();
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
        <h2>{t("browse.title")}</h2>
        <p>{t("browse.desc")}</p>

        <div className="browse-toolbar">
          <button
            className="secondary-button"
            onClick={() => void load(browse && browse.path !== "" ? (browse.parent ?? undefined) : undefined)}
            disabled={loading}
          >
            <ArrowLeft size={14} /> {t("action.up")}
          </button>
          <div className="browse-path" title={browse?.path ?? ""}>
            {!browse ? t("app.loading") : browse.path === "" ? t("browse.connectedVolumes") : browse.path}
          </div>
        </div>

        {error && <div className="error-box"><AlertTriangle size={15} /><div>{error}</div></div>}

        <div className="browse-list">
          {loading && <div className="muted-note browse-empty">{t("browse.reading")}</div>}
          {!loading && browse && browse.entries.length === 0 && (
            <div className="muted-note browse-empty">{t("browse.empty")}</div>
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
              ? <span className="warning-text">{t("browse.notOnVolume")}</span>
              : <span className="muted-note">{t("browse.scanScope", { scope: browse.relativeScope ? browse.relativeScope : t("browse.wholeVolume") })}</span>
          )}
        </div>

        <div className="modal-actions">
          <button className="secondary-button" onClick={onClose}>{t("action.cancel")}</button>
          <button className="primary-button" disabled={!canScan || loading} onClick={() => browse && onChoose(browse.path)}>
            <Play size={14} /> {t("action.scanFolderConfirm")}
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
  const { t, tn } = useI18n();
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
        <h2>{step === "review" ? t("dialog.review.title") : step === "preview" ? t("dialog.preview.title") : t("dialog.result.title")}</h2>
        <p>
          {step === "review" && t("dialog.review.desc")}
          {step === "preview" && t("dialog.preview.desc")}
          {step === "result" && t("dialog.result.desc")}
        </p>

        {volumeIds.length > 1 && (
          <div className="volume-tabs">
            <span className="mini-label">{t("dialog.volume")}</span>
            {volumeIds.map((id) => (
              <button
                key={id}
                className={`filter-chip ${activeVolumeId === id ? "selected" : ""}`}
                onClick={() => { setActiveVolumeId(id); resetFlow(); }}
                disabled={busy}
              >
                {t("dialog.volumeTab", { id, count: entries.filter((entry) => entry.volumeId === id).length })}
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
                <strong>{t("dialog.selectedItems", { items: tn("count.items", volumeEntries.length), size: formatBytes(volumeBytes) })}</strong>
                <small>{t("dialog.volumeId", { id: activeVolumeId ?? "—" })}</small>
              </div>
              <span className="safe-tag">{t("dialog.reviewTag")}</span>
            </div>

            <div className="modal-scroll">
              {volumeEntries.map((entry) => (
                <div className="cleanup-item" key={entry.key}>
                  <div>
                    <strong>{entryLabel(t, entry)}</strong>
                    <small title={entry.detail}>{entry.detail}</small>
                  </div>
                  <span>{formatBytes(entry.size)}</span>
                </div>
              ))}
            </div>

            <div className="mini-label spaced-label">{t("dialog.removalMode")}</div>
            <label className={`radio-row ${mode === "recycle_bin" ? "selected" : ""}`}>
              <input type="radio" name="cleanup-mode" checked={mode === "recycle_bin"} onChange={() => { setMode("recycle_bin"); resetFlow(); }} />
              <span><strong>{t("dialog.mode.recycle")}</strong><small>{t("dialog.mode.recycleHint")}</small></span>
            </label>
            <label className={`radio-row ${mode === "permanent_delete" ? "selected" : ""}`}>
              <input type="radio" name="cleanup-mode" checked={mode === "permanent_delete"} onChange={() => { setMode("permanent_delete"); resetFlow(); }} />
              <span><strong>{t("dialog.mode.permanent")}</strong><small>{t("dialog.mode.permanentHint")}</small></span>
            </label>

            {!removalSupported && (
              <div className="warning-box">
                <AlertTriangle size={15} />
                <div>
                  <strong>{t("dialog.unsupported.title")}</strong>
                  <div>{backend ? backendNoteText(t, backend) : t("dialog.metadataWarning")}</div>
                </div>
              </div>
            )}

            <div className="modal-actions">
              <button className="secondary-button" onClick={onClose} disabled={busy}>{t("action.cancel")}</button>
              <button className="primary-button" onClick={() => void handlePreview()} disabled={busy || volumeEntries.length === 0 || activeVolumeId === null}>
                {busy ? <span className="spinner" /> : <ShieldCheck size={14} />} {t("action.previewCleanup")}
              </button>
            </div>
          </>
        )}

        {step === "preview" && preview && (
          <>
            <CleanupResultSummary result={preview} />
            {preview.refusal && (
              <div className="error-box"><AlertTriangle size={15} /><div><strong>{t("dialog.refused", { code: humanizeCode(preview.refusal) })}</strong><div>{codeLabel(t, "refusal", preview.refusal, t("dialog.refusalFallbackPreview"))}</div></div></div>
            )}
            {!preview.plan.ready && !preview.refusal && (
              <div className="warning-box">
                <AlertTriangle size={15} />
                <div>
                  <strong>{t("dialog.planNotExecutable")}</strong>
                  <div>
                    {preview.plan.skipReason ? `${codeLabel(t, "skip", preview.plan.skipReason)}. ` : ""}
                    {preview.plan.selectedCount === 0 ? t("dialog.noItemPassed") : t("dialog.blockedOnly")} {t("dialog.rerunAnalysis")}
                  </div>
                </div>
              </div>
            )}
            {!removalSupported && (
              <div className="warning-box">
                <AlertTriangle size={15} />
                <div>
                  <strong>{t("dialog.platformCannotRemove")}</strong>
                  <div>{backendNoteText(t, preview.backend)} {t("dialog.willStillCall")}</div>
                </div>
              </div>
            )}
            <CleanupItems result={preview} />
            <div className="modal-actions">
              <button className="secondary-button" onClick={resetFlow} disabled={busy}><ArrowLeft size={14} /> {t("action.back")}</button>
              <button className="secondary-button" onClick={onClose} disabled={busy}>{t("action.close")}</button>
              <button
                className={mode === "permanent_delete" ? "primary-button danger-button" : "primary-button"}
                onClick={() => void handleExecute()}
                disabled={busy || !preview.plan.ready}
              >
                {busy ? <span className="spinner" /> : <Trash2 size={14} />}
                {mode === "permanent_delete" ? t("action.confirmPermanent") : t("action.confirmRecycle")}
              </button>
            </div>
          </>
        )}

        {step === "result" && result && (
          <>
            <CleanupResultSummary result={result} />
            {result.refusal && (
              <div className="error-box"><AlertTriangle size={15} /><div><strong>{t("dialog.refused", { code: humanizeCode(result.refusal) })}</strong><div>{codeLabel(t, "refusal", result.refusal, t("dialog.refusalFallbackResult"))}</div></div></div>
            )}
            {!result.refusal && result.summary.completed === 0 && result.summary.failed === 0 && (
              <div className="warning-box"><AlertTriangle size={15} /><div>{t("dialog.noItemCompleted")}</div></div>
            )}
            {!result.backend.removalSupported && (
              <div className="warning-box">
                <AlertTriangle size={15} />
                <div><strong>{t("dialog.backendNoRemove", { name: result.backend.name })}</strong><div>{backendNoteText(t, result.backend)}</div></div>
              </div>
            )}
            <div className="audit-path">
              <ShieldCheck size={15} />
              <div><strong>{t("dialog.auditLog")}</strong><small>{result.auditPath ?? t("dialog.noAuditLog")}</small></div>
            </div>
            <CleanupItems result={result} />
            <div className="modal-actions">
              <button className="primary-button" onClick={onClose} disabled={busy}>{t("action.done")}</button>
            </div>
          </>
        )}
      </div>
    </div>
  );
}

function CleanupResultSummary({ result }: { result: CleanupResult }) {
  const { t } = useI18n();
  return (
    <>
      <div className="plan-status-row">
        <span className={`pill ${result.plan.ready ? "ok" : "warn"}`}>{result.plan.ready ? t("summary.planReady") : t("summary.planBlocked")}</span>
        <span className="pill">{result.mode === "recycle_bin" ? t("summary.recycleBin") : t("summary.permanentDelete")}</span>
        <span className="pill">{result.dryRun ? t("summary.dryRun") : t("summary.executed")}</span>
        <span className="pill">{t("summary.operation", { id: result.operationId })}</span>
      </div>
      <div className="summary-grid">
        <div><span>{result.dryRun ? t("summary.wouldAffect") : t("summary.affected")}</span><strong>{formatBytes(result.affectedBytes)}</strong></div>
        <div><span>{t("summary.selectedItems")}</span><strong>{result.plan.selectedCount} / {result.plan.itemCount}</strong></div>
        <div><span>{result.dryRun ? t("summary.verified") : t("summary.completed")}</span><strong>{result.dryRun ? result.summary.verified : result.summary.completed}</strong></div>
        <div><span>{t("summary.blockedSkippedFailed")}</span><strong>{result.summary.blocked} / {result.summary.skipped} / {result.summary.failed + result.summary.partial}</strong></div>
      </div>
      {result.plan.scopes.length > 0 && (
        <div className="muted-note scope-note">
          {t(result.plan.scopes.length === 1 ? "summary.scope" : "summary.scopes", { scopes: result.plan.scopes.join(", ") })}
        </div>
      )}
    </>
  );
}

function CleanupItems({ result }: { result: CleanupResult }) {
  const { t } = useI18n();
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
                <strong>{item.originKind === "duplicate_copy" ? t("items.duplicateCopy") : ruleShortTitle(t, item.originDetail, item.originDetail)}</strong>
                <small>{item.size !== null ? formatBytes(item.size) : t("items.sizeUnknown")}{item.modified ? t("items.modifiedSuffix", { date: formatDate(item.modified) }) : ""}</small>
              </div>
              <span className={`pill ${item.status === "selected" ? "ok" : "warn"}`}>
                {item.status === "selected" ? t("items.selected") : t("items.blocked")}
              </span>
            </div>
            {item.paths.map((path) => <div className="path-text" key={path}>{path}</div>)}
            {item.keeper && <div className="muted-note">{t("items.keeper", { path: item.keeper })}</div>}
            {item.blockReason && <div className="muted-note">{t("items.selectionBlock", { reason: codeLabel(t, "block", item.blockReason) })}</div>}
            {report && (
              <div className={`verdict-line verdict-${verdict || "none"}`}>
                <strong>{codeLabel(t, "verdict", verdict)}</strong>
                {blockReason && verdict === "blocked" ? ` · ${codeLabel(t, "block", blockReason)}` : ""}
                {refusal ? ` · ${codeLabel(t, "refusal", refusal, humanizeCode(refusal))}` : ""}
                {report.observedSize !== null ? t("items.observed", { size: formatBytes(report.observedSize) }) : ""}
              </div>
            )}
            {report && report.paths.map((pathResult) => (
              <div className="path-result" key={pathResult.path}>
                <span className="ellipsis" title={pathResult.path}>{pathResult.path}</span>
                <span className={`outcome outcome-${pathResult.outcome}`}>
                  {codeLabel(t, "outcome", pathResult.outcome)}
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
