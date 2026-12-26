# Edgey

A Windows 11 web browser built with Rust, Direct2D, and WebView2.

## Screenshots

### Speed Dial
![Speed Dial](docs/screenshots/speed-dial.png)

### Device Emulation
![Device Emulation](docs/screenshots/device-studio.png)

### Downloads & Torrents
![Downloads](docs/screenshots/downloads.png)

## Install

Download `Edgey-win-Setup.exe` from [Releases](https://github.com/robbss/edgey-browser/releases) and run it. Updates are delivered via [Velopack](https://velopack.io) from GitHub Releases.

## Features

- Native Direct2D and DirectWrite browser chrome, menus, command palette, and Speed Dial (no HTML/WebView chrome processes).
- Single-process multi-window runtime with a pre-warmed WebView2 tab pool, async ad-block initialization, and background SQLite writes.
- Tabs with Split View (`Ctrl+Alt+S`), workspaces, optional per-workspace isolated cookie profiles, tab groups, MRU tab closing, idle tab hibernation, and multi-window session restore.
- Speed Dial with responsive scaling, local clock/date, workspace switcher/creator popover, Recently Closed and Recent rail, drag-and-drop tile/folder reordering, drag-to-folder grouping, animated pop-out folders with inline rename, and `1`–`9` tile shortcuts.
- Right-click mouse gestures configured via `gestures.toml`.
- `Ctrl+K` command palette for searching tabs, bookmarks, history (including full-text page search via SQLite FTS5), workspaces, and browser actions, with an inline calculator and unit/currency/timezone converter.
- Built-in ad blocker (`adblock-rust` with EasyList, EasyPrivacy, and uBlock Origin lists), element zapper, popunder blocking, tracking parameter stripping, HTTPS-Only mode, and DNS-over-HTTPS presets.
- Download manager and BitTorrent/magnet client (`Ctrl+J`), with progress on the toolbar button and a list that drops down from it. Unfinished torrents continue after a restart. Any file can be shared with a link that opens in any browser. The file goes straight from one computer to the other (WebRTC), so both have to be online; strict company or mobile networks may block that.
- Permissions per site (camera, microphone, location, notifications and more) behind the lock in the address bar, with an overview in Settings.
- Read later (`Ctrl+Alt+L`): saves an article with its images for offline reading, searchable from `Ctrl+K`.
- Picture-in-picture for the video on a page (`Ctrl+Alt+P`), and page or text translation through Google Translate (`Ctrl+Alt+T`). Google gets the address or the selected text, only when you ask.
- Local password vault encrypted with AES-256-GCM and Windows DPAPI, unlocked via Windows Hello, with login autofill and a password generator.
- Full setup export/import (JSON backup of settings, gestures, macros, bookmarks, Speed Dial, keywords, workspaces, site prefs, zapper rules, and recorded flows).
- Encrypted sync between PCs through a folder you choose, such as OneDrive: bookmarks, Speed Dial, gestures, macros, search keywords, site settings and most other settings. No Edgey server or account, and passwords, history and tabs stay on each PC.
- Device emulation toolbar (`Ctrl+Shift+M`) with responsive drag handles, device presets, DPR, touch, color-scheme, CPU and network throttling, JSON/Markdown auto-formatting, macros (`macros.toml`), action recorder, and an MCP server (`edgey.exe --mcp`).
- Reader mode, per-site zoom and custom CSS, and screenshot capture.

## Keyboard Shortcuts

| Shortcut | Action |
| --- | --- |
| `Ctrl+T` | New tab (Speed Dial) |
| `1`–`9` | Launch Speed Dial tile or open folder (on Speed Dial) |
| `Ctrl+W` | Close tab (last tab returns to Speed Dial) |
| `Ctrl+Shift+T` | Reopen closed tab |
| `Ctrl+N` / `Ctrl+Shift+N` | New window / New private window |
| `Ctrl+Shift+X` | Save and close all windows |
| `Ctrl+L` | Focus address bar |
| `Ctrl+K` | Command palette |
| `Ctrl+F` | Find in page |
| `Ctrl+D` | Bookmark current page |
| `Ctrl+H` | History |
| `Ctrl+Shift+O` | Bookmarks |
| `Ctrl+J` | Downloads and torrents |
| `Ctrl+\` | Autofill login |
| `Ctrl+Alt+1..9` | Switch workspace |
| `Ctrl+Alt+R` | Toggle reader mode |
| `Ctrl+Alt+L` | Save page for later |
| `Ctrl+Alt+P` | Picture-in-picture on or off |
| `Ctrl+Alt+T` | Translate page |
| `Ctrl+Shift+S` | Copy screenshot to clipboard |
| `Ctrl+Shift+M` | Toggle device emulation |
| `Ctrl+Alt+S` | Toggle Split View |
| `Ctrl+,` | Settings |
| `F11` | Toggle fullscreen |

## Build

Requires Windows 11, Rust, and the WebView2 Runtime.

```powershell
cargo test --release
cargo build --release
```

## MCP Server

Edgey includes a stdio MCP server that lets AI apps inspect and control browser tabs over a local named pipe. **Settings > AI apps** connects Claude Code, Cursor and VS Code with one click. Other MCP clients can start it with:

```powershell
edgey.exe --mcp
```

You can follow along: Edgey shows the agent's tab when it starts working, moves a labelled cursor to each element and highlights it before clicking or typing. Go to another tab and the agent carries on in the background. Tabs that its pages open belong to it too, and it can answer alerts and other dialogs. An action that can't work, such as clicking a covered button, is reported as an error.

You stay in charge. When a login or a payment comes up, the agent can hand you the tab: a bar shows what it needs, and it can't see the tab until you press Done or Cancel. Right-click a tab to let agents only look at it, and list sites they must stay away from in **Settings > AI apps**.
