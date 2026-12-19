//! Pure statistics: robust outliers, per-volume growth and time-to-full forecasts.
//!
//! All functions are deterministic pure computations over collected index rows,
//! the explicit `now` timestamp and options. No database or filesystem access
//! happens here.

use elora_core::category::FileCategory;
use elora_core::index::{SizeStatistics, VolumeSample};

use crate::collect::CollectedRoot;
use crate::model::{
    EntryKind, Forecast, ForecastBasis, ForecastState, ForecastUnknown, Growth, GrowthUnknown,
    Outlier, RootSizeStatistics, StatisticsOptions,
};
use crate::protect::path_sort_key;

const SECS_PER_DAY: f64 = 86_400.0;

/// Clamps a heuristic confidence/risk value to `0.0..=1.0`; NaN becomes `0.0`.
pub(crate) fn sanitize_unit(value: f64) -> f64 {
    if value.is_nan() {
        0.0
    } else {
        value.clamp(0.0, 1.0)
    }
}

pub(crate) fn root_size_statistics(roots: &[CollectedRoot]) -> Vec<RootSizeStatistics> {
    roots
        .iter()
        .map(|root| RootSizeStatistics {
            root_id: root.root.id,
            files: root.file_stats,
            directories: root.dir_stats,
        })
        .collect()
}

/// Robust outliers per root; the top `outlier_limit` across files and
/// directories are kept, sorted by size descending and then path.
pub(crate) fn outliers(roots: &[CollectedRoot], options: &StatisticsOptions) -> Vec<Outlier> {
    let mut outliers = Vec::new();
    if options.outlier_limit == 0 {
        return outliers;
    }
    for root in roots {
        if let Some(stats) = root.file_stats {
            for file in &root.outlier_files {
                if exceeds_threshold(file.bytes, stats, options.outlier_min_file_bytes, options) {
                    outliers.push(Outlier {
                        kind: EntryKind::File,
                        path: file.path.clone(),
                        bytes: file.bytes,
                        category: Some(FileCategory::from_path(&file.path)),
                        robust_score: robust_score(file.bytes, stats, options),
                    });
                }
            }
        }
        if let Some(stats) = root.dir_stats {
            for directory in root.directories.iter().take(options.outlier_limit) {
                if exceeds_threshold(
                    directory.bytes,
                    stats,
                    options.outlier_min_directory_bytes,
                    options,
                ) {
                    outliers.push(Outlier {
                        kind: EntryKind::Directory,
                        path: directory.path.clone(),
                        bytes: directory.bytes,
                        category: None,
                        robust_score: robust_score(directory.bytes, stats, options),
                    });
                }
            }
        }
    }
    outliers.sort_by(|left, right| {
        right
            .bytes
            .cmp(&left.bytes)
            .then_with(|| path_sort_key(&left.path).cmp(&path_sort_key(&right.path)))
            .then_with(|| left.kind.cmp(&right.kind))
    });
    outliers.truncate(options.outlier_limit);
    outliers
}

fn exceeds_threshold(
    size: u64,
    stats: SizeStatistics,
    min_bytes: u64,
    options: &StatisticsOptions,
) -> bool {
    if size < min_bytes {
        return false;
    }
    if stats.mad == 0 {
        let threshold = u128::from(options.outlier_zero_mad_factor) * u128::from(stats.median);
        u128::from(size) > threshold
    } else {
        let threshold = stats.median as f64
            + options.outlier_mad_multiplier * options.outlier_mad_scale * stats.mad as f64;
        threshold.is_finite() && (size as f64) > threshold
    }
}

fn robust_score(size: u64, stats: SizeStatistics, options: &StatisticsOptions) -> f64 {
    let scale = options.outlier_mad_scale * stats.mad as f64;
    if stats.mad > 0 && scale.is_finite() && scale > 0.0 {
        (size as f64 - stats.median as f64) / scale
    } else if stats.median > 0 {
        size as f64 / stats.median as f64
    } else {
        size as f64
    }
}

/// Fits the slope of `bytes_per_day` on completed scans in the configured
/// window. Multiple disjoint roots of one volume contribute summed slopes; a
/// root without enough history marks the result partial.
pub(crate) fn compute_growth(
    roots: &[CollectedRoot],
    now: i64,
    options: &StatisticsOptions,
) -> Growth {
    let window_start = now.saturating_sub(options.growth_window_secs.max(0));
    let min_span = options.min_history_span_secs.max(0);

    let mut total_slope = 0.0;
    let mut span_secs = 0_i64;
    let mut sample_count = 0_usize;
    let mut partial = false;
    let mut any_scans = false;
    let mut contributing = 0_usize;
    let mut has_skipped_dirs = false;

    for root in roots {
        let mut points = Vec::new();
        let mut root_skipped = false;
        for scan in &root.scans {
            if scan.recorded_at < window_start || scan.recorded_at > now {
                continue;
            }
            any_scans = true;
            if scan.skipped_dirs > 0 {
                root_skipped = true;
            }
            points.push((scan.recorded_at, scan.bytes as f64));
        }
        match fit_line(&mut points, min_span) {
            Some((slope, span)) => {
                contributing += 1;
                total_slope += slope;
                span_secs = span_secs.max(span);
                sample_count += points.len();
                if root_skipped {
                    has_skipped_dirs = true;
                }
            }
            None => {
                // Even a root with no scans in the window lacks enough history.
                partial = true;
            }
        }
    }

    if contributing == 0 {
        let reason = if any_scans {
            GrowthUnknown::InsufficientHistory
        } else {
            GrowthUnknown::NoCompletedScans
        };
        return Growth {
            bytes_per_day: None,
            span_secs: 0,
            sample_count: 0,
            partial,
            unknown_reason: Some(reason),
            has_skipped_dirs: false,
        };
    }

    Growth {
        bytes_per_day: Some(total_slope),
        span_secs,
        sample_count,
        partial,
        unknown_reason: None,
        has_skipped_dirs,
    }
}

/// Returns the slope in bytes per day and the fitted span in seconds.
fn fit_line(points: &mut [(i64, f64)], min_span_secs: i64) -> Option<(f64, i64)> {
    if points.len() < 2 {
        return None;
    }
    points.sort_by(|left, right| {
        left.0
            .cmp(&right.0)
            .then_with(|| left.1.total_cmp(&right.1))
    });
    let first = points[0].0;
    let last = points[points.len() - 1].0;
    let span = last.saturating_sub(first);
    if span <= 0 || span < min_span_secs {
        return None;
    }
    let count = points.len() as f64;
    let mut sum_x = 0.0;
    let mut sum_y = 0.0;
    for (time, value) in points.iter() {
        let x = time.saturating_sub(first) as f64 / SECS_PER_DAY;
        sum_x += x;
        sum_y += *value;
    }
    let mean_x = sum_x / count;
    let mean_y = sum_y / count;
    let mut numerator = 0.0;
    let mut denominator = 0.0;
    for (time, value) in points.iter() {
        let dx = time.saturating_sub(first) as f64 / SECS_PER_DAY - mean_x;
        let dy = *value - mean_y;
        numerator += dx * dy;
        denominator += dx * dx;
    }
    if denominator <= 0.0 || !denominator.is_finite() || !numerator.is_finite() {
        return None;
    }
    let slope = numerator / denominator;
    slope.is_finite().then_some((slope, span))
}

fn sample_trend(samples: &[VolumeSample], now: i64, options: &StatisticsOptions) -> Option<f64> {
    let window_start = now.saturating_sub(options.growth_window_secs.max(0));
    let mut points: Vec<(i64, f64)> = samples
        .iter()
        .filter(|sample| sample.captured_at >= window_start && sample.captured_at <= now)
        .map(|sample| {
            let usage = sample.total_bytes as i128 - sample.available_bytes as i128;
            (sample.captured_at, usage as f64)
        })
        .collect();
    // Free space can shrink or grow; usage slope is the growth rate in bytes/day.
    fit_line(&mut points, options.min_history_span_secs.max(0)).map(|(slope, _)| slope)
}

/// Predicts time to full from the newest sample's available bytes and the
/// growth rate. `available_bytes == 0` is checked first and always yields
/// `FullNow`, even with zero or negative growth.
pub(crate) fn compute_forecast(
    roots: &[CollectedRoot],
    samples: &[VolumeSample],
    now: i64,
    growth: &Growth,
    stale: bool,
    options: &StatisticsOptions,
) -> Forecast {
    let newest = samples
        .iter()
        .rev()
        .find(|sample| sample.captured_at <= now);
    let Some(newest) = newest else {
        return Forecast {
            state: ForecastState::Unknown(ForecastUnknown::NoFreeSpaceSample),
            basis: None,
            bytes_per_day: None,
            available_bytes: None,
            sample_at: None,
            confidence: 0.0,
            partial: growth.partial,
            stale,
        };
    };
    let available = newest.available_bytes;
    let sample_at = Some(newest.captured_at);
    let scope_partial = roots.iter().any(|root| !root.root.scope.is_empty());
    if available == 0 {
        let partial = scope_partial;
        let confidence = if partial || stale {
            sanitize_unit(options.forecast_partial_factor)
        } else {
            1.0
        };
        return Forecast {
            state: ForecastState::FullNow,
            basis: None,
            bytes_per_day: None,
            available_bytes: Some(0),
            sample_at,
            confidence,
            partial,
            stale,
        };
    }

    let (rate, basis, growth_partial) =
        if let Some(rate) = growth.bytes_per_day.filter(|rate| rate.is_finite()) {
            (rate, ForecastBasis::CompletedScans, growth.partial)
        } else if let Some(rate) = sample_trend(samples, now, options) {
            (rate, ForecastBasis::VolumeSamples, false)
        } else {
            return Forecast {
                state: ForecastState::Unknown(ForecastUnknown::InsufficientHistory),
                basis: None,
                bytes_per_day: None,
                available_bytes: Some(available),
                sample_at,
                confidence: 0.0,
                partial: growth.partial,
                stale,
            };
        };

    let inputs_partial = match basis {
        ForecastBasis::CompletedScans => growth_partial || growth.has_skipped_dirs || scope_partial,
        ForecastBasis::VolumeSamples => scope_partial,
    };
    let base = match basis {
        ForecastBasis::CompletedScans => options.forecast_scan_confidence,
        ForecastBasis::VolumeSamples => options.forecast_sample_confidence,
    };
    let mut confidence = sanitize_unit(base);
    if inputs_partial || stale {
        confidence = sanitize_unit(confidence * sanitize_unit(options.forecast_partial_factor));
    }

    let state = if rate <= 0.0 {
        ForecastState::NotFilling
    } else {
        let days = available as f64 / rate;
        ForecastState::Filling {
            days_to_full: days,
            forecast_at: forecast_time(now, days),
        }
    };
    Forecast {
        state,
        basis: Some(basis),
        bytes_per_day: Some(rate),
        available_bytes: Some(available),
        sample_at,
        confidence,
        partial: inputs_partial,
        stale,
    }
}

fn forecast_time(now: i64, days: f64) -> i64 {
    if !days.is_finite() || days < 0.0 {
        return i64::MAX;
    }
    let seconds = days * SECS_PER_DAY;
    if !seconds.is_finite() || seconds >= i64::MAX as f64 {
        return i64::MAX;
    }
    now.saturating_add(seconds.round() as i64)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use elora_core::index::{DirectorySize, IndexedFile, RootInfo, RootTotals, ScanRecord};
    use elora_core::volume::VolumeId;

    use super::*;
    use crate::model::AnalysisOptions;

    const DAY: i64 = 86_400;

    fn root(id: i64, scope: &str) -> CollectedRoot {
        CollectedRoot {
            root: RootInfo {
                id,
                volume_id: VolumeId(1),
                scope: scope.to_string(),
            },
            totals: RootTotals::default(),
            categories: Vec::new(),
            directories: Vec::new(),
            scans: Vec::new(),
            file_stats: None,
            dir_stats: None,
            outlier_files: Vec::new(),
            large_files: Vec::new(),
            old_large_files: Vec::new(),
        }
    }

    fn scan(id: i64, at: i64, bytes: u64, skipped_dirs: u64) -> ScanRecord {
        ScanRecord {
            id,
            started_at: at,
            finished_at: Some(at),
            recorded_at: at,
            file_count: 1,
            bytes,
            skipped_dirs,
        }
    }

    fn sample(at: i64, total: u64, available: u64) -> VolumeSample {
        VolumeSample {
            captured_at: at,
            total_bytes: total,
            available_bytes: available,
        }
    }

    #[test]
    fn robust_outliers_use_mad_scaled_threshold_or_zero_mad_fallback() {
        let mut data = root(1, "");
        data.file_stats = Some(SizeStatistics {
            count: 5,
            median: 100,
            mad: 10,
        });
        data.outlier_files = vec![
            IndexedFile {
                path: PathBuf::from("big.bin"),
                bytes: 145,
                modified: None,
            },
            IndexedFile {
                path: PathBuf::from("small.bin"),
                bytes: 144,
                modified: None,
            },
        ];
        data.dir_stats = Some(SizeStatistics {
            count: 5,
            median: 1_000,
            mad: 0,
        });
        data.directories = vec![
            DirectorySize {
                path: PathBuf::from("fallback"),
                bytes: 4_001,
                files: 1,
            },
            DirectorySize {
                path: PathBuf::from("equal"),
                bytes: 4_000,
                files: 1,
            },
        ];
        let options = StatisticsOptions {
            outlier_min_file_bytes: 100,
            outlier_min_directory_bytes: 100,
            ..StatisticsOptions::default()
        };
        let result = outliers(&[data.clone()], &options);
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].kind, EntryKind::Directory);
        assert_eq!(result[0].path, PathBuf::from("fallback"));
        assert_eq!(result[0].bytes, 4_001);
        assert!((result[0].robust_score - 4.001).abs() < 1e-9);
        assert_eq!(result[1].kind, EntryKind::File);
        assert_eq!(result[1].path, PathBuf::from("big.bin"));
        assert_eq!(result[1].category, Some(FileCategory::Other));
        let expected = (145.0 - 100.0) / (1.4826 * 10.0);
        assert!((result[1].robust_score - expected).abs() < 1e-9);

        let limited = StatisticsOptions {
            outlier_limit: 1,
            ..options
        };
        let result = outliers(&[data], &limited);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].bytes, 4_001);
    }

    #[test]
    fn outliers_respect_minimum_size_and_ordering() {
        let mut data = root(1, "");
        data.file_stats = Some(SizeStatistics {
            count: 3,
            median: 0,
            mad: 0,
        });
        data.outlier_files = vec![
            IndexedFile {
                path: PathBuf::from("b.bin"),
                bytes: 1_000,
                modified: None,
            },
            IndexedFile {
                path: PathBuf::from("a.bin"),
                bytes: 1_000,
                modified: None,
            },
            IndexedFile {
                path: PathBuf::from("tiny.bin"),
                bytes: 99,
                modified: None,
            },
        ];
        let options = StatisticsOptions {
            outlier_min_file_bytes: 100,
            outlier_limit: 10,
            ..StatisticsOptions::default()
        };
        let result = outliers(&[data], &options);
        assert_eq!(
            result
                .iter()
                .map(|item| item.path.clone())
                .collect::<Vec<_>>(),
            vec![PathBuf::from("a.bin"), PathBuf::from("b.bin")]
        );
    }

    #[test]
    fn growth_sums_contributing_roots_and_ignores_rows_outside_the_window() {
        let now = 100 * DAY;
        let mut first = root(1, "");
        first.scans = vec![
            scan(1, 10 * DAY, 9_999_999, 0),
            scan(2, 90 * DAY, 100, 0),
            scan(3, 91 * DAY, 200, 0),
            scan(4, 92 * DAY, 300, 0),
        ];
        let mut second = root(2, "");
        second.scans = vec![
            scan(5, 89 * DAY, 100, 0),
            scan(6, 91 * DAY, 300, 0),
            scan(7, 200 * DAY, 9_999_999, 0),
        ];
        let options = AnalysisOptions::default();
        let growth = compute_growth(&[first, second], now, &options.statistics);
        assert_eq!(growth.bytes_per_day, Some(200.0));
        assert_eq!(growth.span_secs, 2 * DAY);
        assert_eq!(growth.sample_count, 5);
        assert!(!growth.partial);
        assert!(!growth.has_skipped_dirs);
        assert_eq!(growth.unknown_reason, None);
    }

    #[test]
    fn growth_marks_partial_missing_and_negative_history() {
        let now = 100 * DAY;
        let options = AnalysisOptions::default();
        let empty = compute_growth(&[], now, &options.statistics);
        assert_eq!(empty.bytes_per_day, None);
        assert_eq!(empty.unknown_reason, Some(GrowthUnknown::NoCompletedScans));
        assert!(!empty.partial);

        let no_scans = compute_growth(&[root(1, "")], now, &options.statistics);
        assert_eq!(
            no_scans.unknown_reason,
            Some(GrowthUnknown::NoCompletedScans)
        );
        assert!(no_scans.partial);

        let mut short = root(1, "");
        short.scans = vec![scan(1, 90 * DAY, 100, 0), scan(2, 90 * DAY + 60, 200, 0)];
        let short = compute_growth(&[short], now, &options.statistics);
        assert_eq!(
            short.unknown_reason,
            Some(GrowthUnknown::InsufficientHistory)
        );
        assert!(short.partial);

        let mut one = root(1, "");
        one.scans = vec![scan(1, 90 * DAY, 100, 0)];
        let one = compute_growth(&[one], now, &options.statistics);
        assert_eq!(one.unknown_reason, Some(GrowthUnknown::InsufficientHistory));
        assert!(one.partial);

        let mut shrinking = root(1, "");
        shrinking.scans = vec![scan(1, 90 * DAY, 1_000, 0), scan(2, 92 * DAY, 500, 0)];
        let shrinking = compute_growth(&[shrinking], now, &options.statistics);
        assert_eq!(shrinking.bytes_per_day, Some(-250.0));
        assert!(!shrinking.partial);

        let mut partial_root = root(2, "");
        partial_root.scans = vec![scan(3, 95 * DAY, 100, 0)];
        let mut good_root = root(1, "");
        good_root.scans = vec![scan(4, 90 * DAY, 100, 0), scan(5, 91 * DAY, 200, 0)];
        let mixed = compute_growth(&[good_root, partial_root], now, &options.statistics);
        assert_eq!(mixed.bytes_per_day, Some(100.0));
        assert!(mixed.partial);
        assert_eq!(mixed.unknown_reason, None);
    }

    #[test]
    fn forecast_checks_full_now_before_negative_growth() {
        let now = 100 * DAY;
        let options = StatisticsOptions::default();
        let roots = vec![root(1, "")];
        let samples = vec![sample(now, 1_000, 0)];
        let growth = Growth {
            bytes_per_day: Some(-100.0),
            span_secs: DAY,
            sample_count: 2,
            partial: false,
            unknown_reason: None,
            has_skipped_dirs: false,
        };
        let forecast = compute_forecast(&roots, &samples, now, &growth, false, &options);
        assert_eq!(forecast.state, ForecastState::FullNow);
        assert_eq!(forecast.basis, None);
        assert_eq!(forecast.available_bytes, Some(0));
        assert_eq!(forecast.confidence, 1.0);
        assert!(!forecast.stale);
        assert!(!forecast.partial);
    }

    #[test]
    fn forecast_ignores_samples_after_now_and_lowers_full_now_confidence_when_stale() {
        let now = 100 * DAY;
        let options = StatisticsOptions::default();
        let roots = vec![root(1, "Users")];
        let future_only = vec![sample(now + 1, 1_000, 0)];
        let growth = Growth {
            bytes_per_day: Some(10.0),
            span_secs: DAY,
            sample_count: 2,
            partial: false,
            unknown_reason: None,
            has_skipped_dirs: false,
        };
        let forecast = compute_forecast(&roots, &future_only, now, &growth, false, &options);
        assert_eq!(
            forecast.state,
            ForecastState::Unknown(ForecastUnknown::NoFreeSpaceSample)
        );

        let samples = vec![sample(now - 10, 1_000, 900), sample(now, 1_000, 0)];
        let full = compute_forecast(&roots, &samples, now, &growth, true, &options);
        assert_eq!(full.state, ForecastState::FullNow);
        assert!(full.stale);
        assert!(full.partial);
        assert!((full.confidence - 0.5).abs() < 1e-9);
        assert_eq!(full.sample_at, Some(now));
    }

    #[test]
    fn forecast_covers_unknown_filling_not_filling_and_stale_confidence() {
        let now = 100 * DAY;
        let options = StatisticsOptions::default();
        let roots = vec![root(1, "")];

        let no_sample = compute_forecast(
            &roots,
            &[],
            now,
            &Growth {
                bytes_per_day: Some(10.0),
                span_secs: DAY,
                sample_count: 2,
                partial: false,
                unknown_reason: None,
                has_skipped_dirs: false,
            },
            false,
            &options,
        );
        assert_eq!(
            no_sample.state,
            ForecastState::Unknown(ForecastUnknown::NoFreeSpaceSample)
        );
        assert_eq!(no_sample.confidence, 0.0);

        let sample = vec![sample(now, 10_000, 1_000)];
        let filling_growth = Growth {
            bytes_per_day: Some(100.0),
            span_secs: DAY,
            sample_count: 2,
            partial: false,
            unknown_reason: None,
            has_skipped_dirs: false,
        };
        let filling = compute_forecast(&roots, &sample, now, &filling_growth, false, &options);
        assert_eq!(
            filling.state,
            ForecastState::Filling {
                days_to_full: 10.0,
                forecast_at: now + 10 * DAY,
            }
        );
        assert_eq!(filling.basis, Some(ForecastBasis::CompletedScans));
        assert!((filling.confidence - 0.8).abs() < 1e-9);

        let stale = compute_forecast(&roots, &sample, now, &filling_growth, true, &options);
        assert!(stale.stale);
        assert!((stale.confidence - 0.4).abs() < 1e-9);

        let partial_scope = vec![root(1, "Users")];
        let scoped = compute_forecast(
            &partial_scope,
            &sample,
            now,
            &filling_growth,
            false,
            &options,
        );
        assert!(scoped.partial);
        assert!((scoped.confidence - 0.4).abs() < 1e-9);

        let mut skipped_growth = filling_growth.clone();
        skipped_growth.has_skipped_dirs = true;
        let skipped = compute_forecast(&roots, &sample, now, &skipped_growth, false, &options);
        assert!(skipped.partial);

        let flat = Growth {
            bytes_per_day: Some(0.0),
            ..filling_growth.clone()
        };
        assert_eq!(
            compute_forecast(&roots, &sample, now, &flat, false, &options).state,
            ForecastState::NotFilling
        );
        let shrinking = Growth {
            bytes_per_day: Some(-1.0),
            ..filling_growth
        };
        assert_eq!(
            compute_forecast(&roots, &sample, now, &shrinking, false, &options).state,
            ForecastState::NotFilling
        );

        let unknown_growth = Growth {
            bytes_per_day: None,
            span_secs: 0,
            sample_count: 0,
            partial: false,
            unknown_reason: Some(GrowthUnknown::NoCompletedScans),
            has_skipped_dirs: false,
        };
        let insufficient = compute_forecast(&roots, &sample, now, &unknown_growth, false, &options);
        assert_eq!(
            insufficient.state,
            ForecastState::Unknown(ForecastUnknown::InsufficientHistory)
        );
    }

    #[test]
    fn forecast_falls_back_to_volume_sample_usage_trend_with_lower_confidence() {
        let now = 91 * DAY;
        let options = StatisticsOptions::default();
        let roots = vec![root(1, "")];
        let unknown_growth = Growth {
            bytes_per_day: None,
            span_secs: 0,
            sample_count: 0,
            partial: false,
            unknown_reason: Some(GrowthUnknown::NoCompletedScans),
            has_skipped_dirs: false,
        };
        let samples = vec![
            sample(90 * DAY, 10_000, 8_000),
            sample(91 * DAY, 10_000, 7_000),
        ];
        let forecast = compute_forecast(&roots, &samples, now, &unknown_growth, false, &options);
        assert_eq!(forecast.basis, Some(ForecastBasis::VolumeSamples));
        assert_eq!(forecast.bytes_per_day, Some(1_000.0));
        assert_eq!(
            forecast.state,
            ForecastState::Filling {
                days_to_full: 7.0,
                forecast_at: now + 7 * DAY,
            }
        );
        assert!((forecast.confidence - 0.5).abs() < 1e-9);
        assert_eq!(forecast.sample_at, Some(91 * DAY));
        assert_eq!(forecast.available_bytes, Some(7_000));
    }

    #[test]
    fn root_size_statistics_preserve_root_order_and_values() {
        let mut first = root(5, "");
        first.file_stats = Some(SizeStatistics {
            count: 1,
            median: 10,
            mad: 0,
        });
        let mut second = root(9, "Users");
        second.dir_stats = Some(SizeStatistics {
            count: 2,
            median: 20,
            mad: 5,
        });
        let stats = root_size_statistics(&[first, second]);
        assert_eq!(stats.len(), 2);
        assert_eq!(stats[0].root_id, 5);
        assert_eq!(stats[0].files.map(|s| s.median), Some(10));
        assert_eq!(stats[0].directories, None);
        assert_eq!(stats[1].root_id, 9);
        assert_eq!(stats[1].files, None);
        assert_eq!(stats[1].directories.map(|s| s.mad), Some(5));
    }
}
