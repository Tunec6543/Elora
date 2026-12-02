# Elora

## About

**Elora** is an experimental desktop file manager designed to explore a more visual and intuitive approach to working with files.

The project focuses on combining the performance and reliability of Rust with a clean, modern graphical interface.

Rather than treating file management as a collection of folders and paths, Elora explores a more visual way to interact with the file system.

## Features

- **Disk Overview** — visual representation of available storage devices.
- **Storage Information** — disk capacity, media type, device name, and file system.
- **Storage Intelligence** — on-demand background scans with per-drive space maps, extension-level space breakdowns, the largest files and folders, and shortcuts that prefill Search.
- **Duplicate File Finder** — an explicit, cancellable scan that verifies same-sized candidates by content and shows duplicate locations and potential space savings without changing files.
- **Local Storage Database** — SQLite-backed analysis results and periodic drive-capacity snapshots.
- **Storage Pulse** — 24-hour, 7-day, and 30-day drive-usage trends, fill-rate indicators, category history, and growing-folder comparisons.
- **Automatic File Labels** — classify file cards by type using their extensions.
- **System File Icons** — resolve icons from each source path, including icons configured in Windows shortcut Properties.
- **Flexible File Views** — switch between responsive cards and a compact list using the toolbar or Shift + Plus / Shift + Minus.
- **Visual Interface** — a clean and minimal interface with a focus on readability.
- **Unified Design System** — consistent surfaces, borders, spacing, and terracotta interaction states.
- **Smooth Motion** — subtle page transitions, navigation and row hover feedback, and animated disk usage.
- **Native Performance** — built with Rust for efficient resource usage.
- **Background Operations** — drive scans, directory loading, duplicate checks, and file copy, move, and delete work run outside the UI thread.
- **Adaptive Layout** — interface designed to accommodate different window sizes.

## Tech Stack

| Technology | Purpose                        |
| ---------- | ------------------------------ |
| Rust       | Core application logic         |
| egui       | Graphical user interface       |
| eframe     | Desktop application framework  |
| sysinfo    | System and storage information |
| rusqlite   | Local storage history          |

## Design Philosophy

Elora follows a **Soft Minimalism** design direction.

Its visual identity combines:

- Clean layouts and generous spacing.
- Soft surfaces, rounded corners and subtle shadows.
- A restrained terracotta accent (`#BF4121`).
- Clear visual hierarchy and readable information.

The goal is to make technology feel approachable without sacrificing functionality.

## Platform

Currently, Elora targets:

- Windows 10
- Windows 11

Other platforms are not currently supported.

## Development

Elora is currently an experimental project under active development.

The interface and functionality may change as the project evolves. Some concepts and design decisions are still being explored.

## Requirements and implementation roadmap

### Implemented
- Navigate folder trees with back, forward, and up history.
- Browse directories asynchronously with virtualized file rows.
- Switch between responsive card and list layouts, using Shift + Plus and Shift + Minus shortcuts.
- Sort folders and files by name, modification time, and size.
- Open files with the platform default application.
- Discover, refresh, and open local drives.
- Display media and volume details.
- Automatically label files as documents, images, audio, video, archives, code, or other.
- Load each file's icon from the Windows Shell, honoring icons configured for `.lnk` shortcuts.
- Use mouse side buttons to navigate backward and forward through folder history.
- Search the current folder and enter paths directly.
- Choose English or Russian; the selection is saved between launches.
- Show or hide dotfiles and Windows hidden files from Settings.
- Create, rename, copy, cut, and paste files or folders; confirm deletions and preserve symbolic links.
- Responsive sidebar and adaptive disk cards.
- Analyze connected drives in the background; review file categories, extension-level space usage, and the largest files and folders, with shortcuts that prefill Search and results persisted locally.
- Scan for exact duplicate content in the background; review duplicate paths and estimated recoverable space without deleting files.
- Track used/free capacity over time, compare category and major-folder sizes across analyses, and view stable, increasing, or rapid-fill indicators.

### Core requirements for a full file manager
- Selection model: single and multi-selection, range selection, select-all, and keyboard focus.
- File operations: drag-and-drop, overwrite prompts, operation progress, cancellation, undo, trash/recycle bin, and cross-device moves.
- Tabs and workspaces: independent tabs, split view, recent locations, bookmarks, and remembered session state.
- Search and organization: recursive search, filters, collections, tags, favorites, and recent files.
- Media and previews: text/code/image/video/audio previews and thumbnails.
- Archive support: zip creation/extraction and common archive formats.
- Permissions and metadata: ownership, permissions, extended attributes, checksums, and properties dialogs.
- Integrations: context-menu actions, shell launching, network locations, removable-device events, and cloud storage providers.
- Reliability: conflict-safe background jobs, permission errors, retry logic, crash recovery, and accessible status reporting.
- Testing: unit tests for file operations and sorting, integration tests for navigation, and UI tests for primary workflows.
- Packaging: installers, signed releases, automatic updates, localization, and Windows accessibility support.

## License

No license has been specified yet.
