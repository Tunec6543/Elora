//! Architectural boundary checks for the engine crate (B2 plan section 2):
//! no external dependency, no SQL or filesystem API in production modules, and
//! all `IndexReader` reads happen in `collect.rs`.

use std::fs;
use std::path::Path;

fn manifest() -> std::io::Result<String> {
    fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml"))
}

#[test]
fn engine_depends_only_on_elora_core_by_path() {
    let text = manifest().unwrap();
    let mut in_dependencies = false;
    let mut dependencies = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_dependencies = trimmed == "[dependencies]";
            continue;
        }
        if in_dependencies && !trimmed.is_empty() && !trimmed.starts_with('#') {
            dependencies.push(trimmed.to_string());
        }
    }
    assert_eq!(
        dependencies,
        vec![r#"elora-core = { path = "../elora-core" }"#.to_string()]
    );
}

#[test]
fn production_modules_have_no_sql_or_filesystem_api_and_only_collect_reads_the_reader() {
    let source_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let modules = [
        "lib.rs",
        "model.rs",
        "collect.rs",
        "stats.rs",
        "rules.rs",
        "protect.rs",
        "duplicates.rs",
    ];
    for module in modules {
        let source = fs::read_to_string(source_dir.join(module)).unwrap();
        for banned in [
            "rusqlite",
            "std::fs",
            "Connection",
            "OpenOptions",
            "std::net",
        ] {
            assert!(
                !source.contains(banned),
                "{module} must not reference {banned}"
            );
        }
        let calls_reader = source.contains("reader.");
        assert_eq!(
            calls_reader,
            module == "collect.rs",
            "{module}: only collect.rs may call IndexReader methods"
        );
    }
}
