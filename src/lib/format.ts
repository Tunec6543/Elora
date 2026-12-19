import { intlLocale, t, tn } from "./i18n";
import type { MessageKey } from "./i18n";

// All helpers below read the active application locale (see i18n.ts), which the
// I18nProvider updates before re-rendering, so output follows the language switch.

const numberFormats = new Map<string, Intl.NumberFormat>();

function numberFormat(minDigits: number, maxDigits: number): Intl.NumberFormat {
  const locale = intlLocale();
  const key = `${locale}:${minDigits}:${maxDigits}`;
  let format = numberFormats.get(key);
  if (!format) {
    format = new Intl.NumberFormat(locale, { minimumFractionDigits: minDigits, maximumFractionDigits: maxDigits });
    numberFormats.set(key, format);
  }
  return format;
}

const BYTE_UNIT_KEYS: MessageKey[] = ["unit.kb", "unit.mb", "unit.gb", "unit.tb", "unit.pb"];

export function formatBytes(bytes: number | null | undefined, digits?: number): string {
  if (bytes === null || bytes === undefined || Number.isNaN(bytes)) {
    return "—";
  }
  if (bytes < 1024) {
    return `${numberFormat(0, 0).format(bytes)} ${t("unit.b")}`;
  }
  let value = bytes / 1024;
  let unit = 0;
  while (value >= 1024 && unit < BYTE_UNIT_KEYS.length - 1) {
    value /= 1024;
    unit += 1;
  }
  const decimals = digits ?? (value >= 100 ? 0 : value >= 10 ? 1 : 2);
  return `${numberFormat(decimals, decimals).format(value)} ${t(BYTE_UNIT_KEYS[unit])}`;
}

export function formatNumber(value: number | null | undefined): string {
  if (value === null || value === undefined || Number.isNaN(value)) {
    return "—";
  }
  return numberFormat(0, 20).format(value);
}

export function formatDate(unixSeconds: number | null | undefined): string {
  if (!unixSeconds) {
    return "—";
  }
  return new Date(unixSeconds * 1000).toLocaleDateString(intlLocale(), {
    month: "short",
    day: "numeric",
    year: "numeric"
  });
}

export function formatDateTime(unixSeconds: number | null | undefined): string {
  if (!unixSeconds) {
    return "—";
  }
  return new Date(unixSeconds * 1000).toLocaleString(intlLocale(), {
    month: "short",
    day: "numeric",
    year: "numeric",
    hour: "2-digit",
    minute: "2-digit"
  });
}

export function formatRelativeAge(unixSeconds: number | null | undefined): string {
  if (!unixSeconds) {
    return t("time.never");
  }
  const diff = Math.max(0, Math.floor(Date.now() / 1000) - unixSeconds);
  if (diff < 60) return t("time.justNow");
  if (diff < 3600) return t("time.minAgo", { n: Math.floor(diff / 60) });
  if (diff < 86400) return t("time.hAgo", { n: Math.floor(diff / 3600) });
  return t("time.daysAgo", { days: tn("count.days", Math.floor(diff / 86400)) });
}

export function formatDuration(seconds: number | null | undefined): string {
  if (seconds === null || seconds === undefined) return "—";
  if (seconds < 60) return t("duration.seconds", { value: numberFormat(0, 0).format(seconds) });
  if (seconds < 3600) return t("duration.minutes", { value: numberFormat(0, 0).format(seconds / 60) });
  if (seconds < 86400) return t("duration.hours", { value: numberFormat(1, 1).format(seconds / 3600) });
  return t("duration.days", { value: numberFormat(1, 1).format(seconds / 86400) });
}

export function errorMessage(error: unknown): string {
  if (typeof error === "string") return error;
  if (error instanceof Error) return error.message;
  return String(error);
}

export function basename(path: string): string {
  const parts = path.split(/[\\/]/).filter(Boolean);
  return parts[parts.length - 1] ?? path;
}

export const CATEGORY_COLORS = ["#BF4121", "#d07a5f", "#e3ab98", "#efd3c8", "#b9ada6"];

export const SKIP_REASON_LABELS: Record<string, string> = {
  offline: "Volume is offline",
  read_only: "Volume is read-only"
};

export const BLOCK_REASON_LABELS: Record<string, string> = {
  unsupported_action: "Action is not a deletion",
  unsupported_rule: "Rule is review-only",
  directory: "Directories are never removed",
  missing_expected_metadata: "Missing size or modification time",
  inconsistent_source: "Does not match the analysis source",
  plan_not_ready: "Source plan is not ready",
  volume_mismatch: "Volume or index generation changed",
  unverified_path: "Path could not be mapped safely",
  protected: "Protected path",
  keeper_in_delete_paths: "Keeper copy was also selected",
  duplicate_selection: "Path selected more than once",
  not_found: "File no longer exists",
  not_regular_file: "Not a regular file",
  symlink_or_reparse: "Symlink or reparse point",
  ancestor_link: "Parent folder is a link",
  changed: "File changed since the scan"
};

export const REFUSAL_LABELS: Record<string, string> = {
  plan_not_executable: "The plan is not executable (nothing was selected or the volume is unavailable).",
  permit_volume_mismatch: "The cleanup permit belongs to another volume.",
  guard_unavailable: "The live volume state could not be verified.",
  identity_mismatch: "The volume identity did not match.",
  mount_point_moved: "The volume moved to another mount point.",
  offline: "The volume is offline.",
  read_only: "The volume is read-only.",
  lease_stale: "The volume lease is no longer current.",
  index_changed: "The index changed after the plan was made.",
  audit_failed: "The audit log could not be written, so nothing further was touched.",
  cancelled: "The run was cancelled."
};

export function humanizeCode(code: string | null | undefined, labels: Record<string, string> = {}): string {
  if (!code) return "";
  return labels[code] ?? code.replace(/_/g, " ");
}

export const RULE_LABELS: Record<string, string> = {
  large_file: "LARGE FILE",
  old_large_file: "OLD FILE",
  duplicate_files: "DUPLICATES",
  large_directory: "DIRECTORY"
};

export const RULE_TITLES: Record<string, string> = {
  large_file: "Large file",
  old_large_file: "Old large file",
  duplicate_files: "Duplicate files",
  large_directory: "Large folder"
};
