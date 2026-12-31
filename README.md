# NightDB

**A totally vibe coded, blazingly fast™ database client written in Rust. Built in two nights.** 🌙🦀

A native desktop GUI for Windows, built with [egui](https://github.com/emilk/egui). No Electron, no web view, just native Rust database drivers and a lot of prompting.

![NightDB in light and dark theme](docs/screenshot.png)

## Features

**Databases**
- SQLite, PostgreSQL, MySQL / MariaDB, SQL Server (MSSQL), and MongoDB
- SSH tunneling and TLS/SSL connections
- Saved connection groups, tags, environment badges, and encrypted credential storage (Windows DPAPI)
- Import and export connection bundles

**Virtualized Data Grid**
- Renders only visible rows and columns so tables with 100,000+ rows scroll smoothly
- Per-column inline filter bar (`^prefix`, `$suffix`, `~exclude`, `>10 <100`, `NULL`, `TODAY`, `LAST MONTH`, …)
- Multi-column sorting, drag-and-drop column reordering, resizing, and toggleable column visibility
- Distinct styling for `NULL`, numbers, booleans, dates, and JSON
- Inline editing with local changesets, SQL preview before commit, and a Cell / Row Inspector side panel
- Cell inspector previews pictures, SVG, PDF and ZIP / GZIP contents, formats JSON and XML, and saves, opens or replaces binary values as files
- Copy and export as CSV, JSON, or SQL `INSERT`

**SQL, MongoDB & Visual Tools**
- SQL Query Editor with syntax highlighting, autocomplete, query history, and results grid
- Visual Query Designer with diagram canvas, join editor, columns grid, and live SQL generation
- Interactive ER Diagram viewer
- MongoDB Document Viewer / Editor (`JSON | Tree` modes) and Visual Query Builder

**Built-in MCP Server (AI Integration)**
- Local MCP server that lets AI assistants inspect schemas and query your connected databases
- Interactive approval UI with per-query confirmation — review and approve (or reject) every query before it runs, or configure read-only / policy-based rules

**Quality of life**
- Light, dark, and system theme — **compatible with VS Code themes** (browse and install themes directly from Open VSX)
- Command palette (`Ctrl+K`), quick open (`Ctrl+P`), UI zoom, and persistent workspace tabs across restarts

## Requirements

- Windows (for macOS and Linux see [below](#macos-and-linux))
- [Rust](https://rustup.rs) (edition 2024), to build it

## Build

```powershell
git clone https://github.com/JanBN/NightDB.git
```

```powershell
cd NightDB
```

```powershell
.\build.bat nobump
```

The result is `dist\NightDB.exe`, a single executable you can put anywhere.

Or use Cargo directly:

```powershell
cargo run --release
```

### macOS and Linux

> **Not supported yet.** NightDB is currently developed and tested on Windows and uses Windows DPAPI for credential encryption. The UI toolkit (`eframe` / `egui`) and database drivers are cross-platform, so porting credential storage is straightforward.

Once ported, building should be the usual:

```sh
cargo build --release
```

The binary would be `target/release/nightdb-app`.

### Versioning

The version lives in one place, `version` in `Cargo.toml`, and is shown in Settings.

| Command | Version change |
| --- | --- |
| `build.bat` | patch: 0.1.5 → 0.1.6 |
| `build.bat minor` | minor: 0.1.5 → 0.2.0 |
| `build.bat major` | major: 0.1.5 → 1.0.0 |
| `build.bat nobump` | none |

A failed build leaves the version unchanged.

### Tests

```powershell
cargo test
```

## Where settings live

Settings, saved connections, and workspace sessions are stored in `%APPDATA%\NightDB`. Set `NIGHTDB_CONFIG_DIR` to use a different folder.

## Disclaimer

This project is vibe coded. It runs real queries and mutations against your real databases, so review your changesets before committing.

## License

[MIT](LICENSE)
