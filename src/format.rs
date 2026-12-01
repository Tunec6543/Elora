use std::time::SystemTime;

// Перевод байтов в гигабайты
pub fn format_gb(bytes: u64) -> f64 {
    bytes as f64 / 1024.0 / 1024.0 / 1024.0
}

// Размер файла в удобном виде: 512 B, 1.5 MB, ...
pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];

    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }

    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

// Дата изменения в локальном времени: 01.12.2026 14:30
pub fn format_modified(time: Option<SystemTime>) -> String {
    match time {
        Some(time) => chrono::DateTime::<chrono::Local>::from(time)
            .format("%d.%m.%Y %H:%M")
            .to_string(),
        None => String::new(),
    }
}
