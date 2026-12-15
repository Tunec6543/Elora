 <div align="center">
   <p>
    <strong>English</strong> |
    <a href="README.ru.md">Русский</a>
  </p>
  <img src="assets/branding/logo.svg" alt="Elora Logo" width="128"/>

  <h1>ELORA</h1>

  <p><strong>Efficient Logic Optimized Rust Architecture</strong></p>

  <p>
    A lightweight desktop storage management application focused on
    intelligent storage analysis, visual clarity, and efficient resource usage.
  </p>

  <p>
    <img src="https://img.shields.io/badge/Language-Rust-orange?style=flat-square&logo=rust" alt="Rust">
    <img src="https://img.shields.io/badge/Platform-Windows-blue?style=flat-square" alt="Windows">
    <img src="https://img.shields.io/badge/Status-In%20Development-yellow?style=flat-square" alt="In Development">
  </p>
</div>

---

## Overview

Elora aims to make storage management simpler and more understandable through three core principles:

- **Performance** — resource-conscious operations and efficient data processing, including support for less powerful hardware.
- **Intelligence** — local storage analysis based on file metadata, statistics, and deterministic rules.
- **Clarity** — presenting complex storage information through an accessible and intuitive interface.

The application follows a local-first approach. Storage analysis does not depend on cloud services, neural network models, or external AI providers.

Elora is designed for everyday users while maintaining a reliable and extensible technical foundation.

## Features

### Storage Foundation — `elora-core`

Implemented capabilities:

- **File System Indexing** — maintain a local SQLite-backed index of discovered files and directories.
- **Parallel Scanning** — enumerate file system entries using parallel processing.
- **Incremental Rescanning** — update the local index without rebuilding it from scratch.
- **Scan History** — preserve information about changes between scans.
- **Skipped File Reporting** — track files and directories that could not be processed.
- **Duplicate Detection** — identify files with identical content through content verification.
- **Hard Link Awareness** — account for hard-linked files when evaluating duplicate storage usage.
- **Read-Only Access** — provide independent read-only access to indexed storage data.
- **Volume Awareness** — associate indexed data and operations with their respective storage volumes.

### Storage Intelligence — `elora-engine`

Implemented analytical foundation:

- File and directory size statistics.
- Median and median absolute deviation (MAD) based outlier detection.
- Storage growth analysis.
- Disk capacity forecasting.
- Deterministic rule-based analysis.
- Evidence-based recommendations and confidence scoring.
- Duplicate action planning.
- Protected-path awareness.
- Volume-aware analysis.

The Engine operates on indexed metadata through Core's read-only interfaces. It does not scan the file system, modify indexed data, or execute cleanup operations.

### User Experience

The planned graphical interface focuses on:

- Visual disk space representation.
- Storage category breakdowns.
- Interactive file browsing.
- Clear storage recommendations.
- Consistent navigation and responsive layouts.
- A unified design system.
- Accessible explanations and warnings.

---

## Architecture

Elora follows a modular architecture that separates file system operations, storage analysis, and graphical presentation.

| Component | Responsibility |
|:--|:--|
| `elora-core` | File system scanning, indexing, database operations, and read-only data access |
| `elora-engine` | Storage analysis, statistics, predictions, rules, and recommendation planning |
| Tauri | Desktop application runtime and communication between frontend and Rust |
| React | Graphical interface and application interactions |
| TypeScript | Type-safe frontend development |
| SQLite | Persistent local storage and scan history |

### Architecture Principles

- Separation of responsibilities.
- Independent core logic.
- Read-only Engine access to Core data.
- Local-first data processing.
- Deterministic and reproducible analysis.
- Resource-conscious background execution.
- Testable and maintainable modules.
- Explicit boundaries between analysis and file operations.

The Core is designed to remain independent of the graphical interface.

The Engine consumes data through Core's read-only interfaces. Analysis and recommendation planning are separated from operations that modify the file system.

---

## Tech Stack

| Technology | Purpose |
|:--|:--|
| Rust | Core application logic and system operations |
| Tauri 2 | Desktop application framework |
| React | Frontend interface |
| TypeScript | Type-safe frontend development |
| Tailwind CSS | Interface styling |
| SQLite | Local database and storage history |

*The technology stack reflects the target application architecture. Some graphical components are still under development.*

---

## Design Philosophy

Elora follows a **Soft Minimalism** design direction.

Its visual identity combines simplicity, subtle depth, and a restrained use of color.

### Visual Principles

- Clean layouts and generous spacing.
- Rounded surfaces and subtle shadows.
- Clear information hierarchy.
- Consistent interaction states.
- Smooth and unobtrusive animations.
- Responsive interface components.

### Color Identity

| Color | Hex | Role |
|:--|:--|:--|
| Terracotta | `#BF4121` | Primary accent |
| White | `#FFFFFF` | Main surfaces |
| Dark Gray | `#343434` | Secondary dark surfaces |
| Gray | `#D9D9D9` | Neutral elements |
| Black | `#000000` | Primary contrast |

The goal is to make complex technical information feel approachable without sacrificing functionality.

---

## Platform

**Current target platform:**

- Windows 10
- Windows 11

Windows is the primary development and validation platform.

Linux is also used for cross-platform Core and Engine verification. A supported Linux desktop release is not currently part of the application scope.

---

## Development Status

<details>
<summary><strong>Phase A — Core Foundation: Closed</strong></summary>

- Rust workspace and modular Core architecture.
- SQLite database and migrations.
- Parallel file system scanning.
- Persistent file system indexing.
- Incremental rescanning.
- File and directory change history.
- Duplicate detection with content verification.
- Hard-link-aware duplicate accounting.
- Skipped-file reporting.
- Scan cancellation and progress tracking.
- Staged indexing and recovery safeguards.
- Read-only indexing interfaces.
- Volume-aware indexing foundations.
- Automated Core test suite.
- Windows and Linux verification.

</details>

<details>
<summary><strong>Phase B — Engine Foundation: Implemented, Awaiting Formal Acceptance</strong></summary>

- New `elora-engine` workspace crate.
- Read-only integration with `elora-core`.
- Storage statistics and outlier detection.
- Storage growth analysis.
- Disk capacity forecasting.
- Deterministic analysis rules.
- Evidence-based recommendation scoring.
- Duplicate action planning.
- Protected-path handling.
- Integration and architecture boundary tests.
- Windows and Linux verification.

Implementation and platform verification have been completed. Independent final audit and formal phase acceptance are pending.

</details>

<details>
<summary><strong>Phase C — Secure Cleanup Executor: Proposed, Not Approved</strong></summary>

Planned capabilities:

- Safe cleanup planning and execution.
- Recycle Bin integration by default.
- Explicit permanent deletion opt-in.
- Protected-path verification.
- File metadata re-verification before operations.
- Append-only audit logging.
- Restrictions for offline and read-only volumes.

This phase is currently in the planning and research stage. No implementation has been approved or started.

</details>

<details>
<summary><strong>Future Development</strong></summary>

- Tauri desktop integration.
- React and TypeScript interface.
- Visual storage dashboard.
- File management interface.
- Storage category visualization.
- User-facing recommendations.
- Ello mascot and event-driven emotion system.
- Performance optimization.
- Additional platform support research.

</details>

### Testing

Automated testing and cross-platform verification are important parts of Elora's development process.

Latest recorded verification for the current B1/B2 implementation:

| Test Suite | Windows | Linux |
|:--|--:|--:|
| `elora-core` library | 340 passed | 339 passed |
| Core crash recovery | 5 passed | 5 passed |
| `elora-engine` library | 30 passed | 30 passed |
| Engine boundary tests | 2 passed | 2 passed |
| Engine integration tests | 3 passed | 3 passed |
| **Total passed** | **380** | **379** |
| Failed | 0 | 0 |
| Privileged tests ignored | 2 | 2 |

Additional verification:

- `cargo fmt --check` — passed on both platforms.
- `cargo clippy --workspace --all-targets --locked` — passed on both platforms.
- Engine Clippy — no warnings.
- Core Clippy — existing platform-specific baseline warnings.
- Engine mutation checks — all four tested mutations were detected by tests.

Linux and Windows test totals differ because the Core test suite contains platform-specific tests.

Phase B results are awaiting independent final audit and formal acceptance.

---

## Project Scope

Elora is being developed as a desktop storage management application with a focus on understanding, analyzing, and managing disk space.

The current development roadmap follows these major stages:

1. Build and stabilize `elora-core`.
2. Develop `elora-engine`.
3. Implement safe cleanup capabilities.
4. Integrate the Rust backend with Tauri.
5. Develop the React desktop interface.
6. Test, optimize, and prepare the application for release.

The project prioritizes a reliable foundation, maintainable architecture, predictable behavior, and an accessible user experience.

Elora is currently under active development. Its architecture and functionality may evolve as the project progresses.

---

## Repository Structure

| Branch | Description |
|:--|:--|
| `main-closed` | Previous project version, preserved in its original state |
| `reworking` | Current development branch with the redesigned architecture |

The new implementation is being developed independently from the previous version.

---

## License

No license has been specified yet.
