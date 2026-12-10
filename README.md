<div align="center">   <img src="assets/branding/logo.svg" alt="Elora Logo" width="128"/>

&#x20; <h1>ELORA</h1>

&#x20; <p><strong>Efficient Logic Optimized Rust Architecture</strong></p>

&#x20; <p>
&#x20;   A modern desktop file manager focused on storage intelligence,
&#x20;   visual clarity, and efficient file system analysis.
&#x20; </p>

&#x20; <p>
&#x20;   <img src="[https://img.shields.io/badge/Language-Rust-orange?style=flat-square&logo=rust](https://img.shields.io/badge/Language-Rust-orange?style=flat-square\&logo=rust)" alt="Rust">
&#x20;   <img src="[https://img.shields.io/badge/Platform-Windows-blue?style=flat-square](https://img.shields.io/badge/Platform-Windows-blue?style=flat-square)" alt="Windows">
&#x20;   <img src="[https://img.shields.io/badge/Status-In%20Development-yellow?style=flat-square](https://img.shields.io/badge/Status-In%20Development-yellow?style=flat-square)" alt="In Development">
&#x20; </p>
</div>

---

## Overview

Elora is built around three core principles:

- **Performance** — efficient file system scanning and resource-conscious background operations.
- **Intelligence** — local storage analysis based on file metadata, statistics, and deterministic rules.
- **Clarity** — presenting complex storage information through an accessible visual interface.

The application is designed to work locally. Storage analysis does not require cloud services or neural network models.

## Features

### Storage Intelligence

- **File System Indexing** — maintain a local SQLite-backed index of discovered files and directories.
- **Parallel Scanning** — efficiently enumerate file system entries using parallel processing.
- **Incremental Rescanning** — update the local index without rebuilding it from scratch.
- **Scan History** — preserve information about changes between scans.
- **Skipped File Reporting** — track files and directories that could not be processed.
- **Duplicate Detection** — identify files with identical content through content verification.
- **Hard Link Awareness** — account for hard-linked files when evaluating duplicate storage usage.

### Storage Analysis

Planned capabilities built on top of the indexed file system:

- File size distribution and percentile analysis.
- File age and modification patterns.
- Storage growth analysis.
- Unusual storage consumption detection.
- Disk capacity forecasting.
- Rule-based cleanup recommendations.
- Estimated recoverable storage space.

### User Experience

The planned graphical interface focuses on:

- Visual disk space representation.
- Storage category breakdowns.
- Interactive file browsing.
- Clear storage recommendations.
- Consistent navigation and responsive layouts.
- A unified design system.

---

## Architecture

Elora follows a modular architecture that separates file system operations, storage analysis, and graphical presentation.

| Component | Responsibility |
|:--|:--|
| `elora-core` | File system indexing, scanning, database operations, and storage data |
| `elora-engine` | Storage analysis, statistics, predictions, and recommendation rules |
| Tauri | Desktop application runtime and communication between frontend and Rust |
| React | Graphical interface and application interactions |
| SQLite | Persistent local storage and analysis history |

### Architecture Principles

- Separation of responsibilities.
- Independent core logic.
- Local-first data processing.
- Background execution for resource-intensive operations.
- Incremental data updates.
- Testable and maintainable modules.

The core is designed to remain independent of the graphical interface.

## Tech Stack

| Technology | Purpose |
|:--|:--|
| Rust | Core application logic and system operations |
| Tauri 2 | Desktop application framework |
| React | Frontend interface |
| TypeScript | Type-safe frontend development |
| Tailwind CSS | Interface styling |
| SQLite | Local database and storage history |

*The technology stack reflects the target architecture. Some components are still under development.*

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

Other operating systems are not currently supported.

---

## Development Status

<details>
<summary><strong>Implemented — elora-core</strong></summary>

- Rust workspace and modular core architecture.
- SQLite database and migrations.
- Parallel file system scanning.
- Persistent file system indexing.
- Incremental rescanning.
- File and directory change history.
- Duplicate file detection with content verification.
- Hard-link-aware duplicate accounting.
- Skipped-file reporting.
- Scan cancellation and progress tracking.
- Automated core test suite.

</details>

<details>
<summary><strong>In Development</strong></summary>

- Scan lifecycle reliability and recovery.
- Staged listing replay and consistency improvements.
- Additional indexing safeguards.
- Windows-specific validation and testing.

</details>

<details>
<summary><strong>Planned</strong></summary>

- `elora-engine` storage analysis.
- Statistical storage insights.
- Rule-based recommendations.
- Disk usage forecasting.
- Tauri desktop integration.
- React and TypeScript interface.
- Visual storage dashboard.
- File management interface.
- Cleanup functionality.
- Integration testing and performance optimization.

</details>

### Testing

The core is developed with automated testing as an important part of the development process.

Latest recorded verification:

- **223 tests passed**
- 0 failed
- `cargo test -p elora-core --locked`

Additional platform-specific testing and validation are ongoing.

---

## Project Scope

Elora is being developed as a desktop file manager with a focus on storage analysis and management.

The current development scope follows the established project roadmap:

1. Build and stabilize `elora-core`.
2. Develop `elora-engine`.
3. Integrate the Rust backend with Tauri.
4. Implement the React desktop interface.
5. Test, optimize, and prepare the application for release.

The project is experimental, and its architecture and functionality may evolve during development.

---

## License

No license has been specified yet.

