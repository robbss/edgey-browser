<div align="center">

<img src="docs/logo.svg" alt="Edgey logo" width="84" height="84" />

# Edgey

**A native Windows 11 web browser built with Rust, Direct2D, and WebView2.**

Native GPU-rendered browser chrome with zero HTML UI overhead, power-user tools out of the box, zero-account encrypted sync, built-in BitTorrent & P2P file sharing, and a first-class MCP server for AI agents.

[![Latest Release](https://img.shields.io/github/v/release/robbss/edgey-browser?style=flat-square&color=10b981)](https://github.com/robbss/edgey-browser/releases/latest)
[![Build](https://img.shields.io/github/actions/workflow/status/robbss/edgey-browser/release.yml?branch=main&style=flat-square)](https://github.com/robbss/edgey-browser/actions/workflows/release.yml)
[![Platform](https://img.shields.io/badge/platform-Windows%2011-0078d4?style=flat-square)](https://github.com/robbss/edgey-browser/releases/latest)
[![Built with Rust](https://img.shields.io/badge/built%20with-Rust-dea584?style=flat-square)](https://www.rust-lang.org/)
[![License: MIT](https://img.shields.io/badge/license-MIT-64748b?style=flat-square)](LICENSE)

[**Download Installer**](https://github.com/robbss/edgey-browser/releases/latest) · [Screenshots](#screenshots) · [Install](#install) · [Features](#features) · [AI Apps & MCP](#ai-apps--mcp-server) · [Shortcuts](#keyboard-shortcuts) · [Build](#build-from-source)

</div>

<br />

## Screenshots

<p align="center">
  <img src="docs/screenshots/speed-dial.png" alt="Edgey Speed Dial" width="100%" />
  <br />
  <sub><em>Speed Dial — native Direct2D chrome, workspaces, folders, and recent rail. Click any thumbnail below to view full size.</em></sub>
</p>

<table>
  <tr>
    <td align="center" width="50%">
      <img src="docs/screenshots/command-palette.png" alt="Command Palette" /><br />
      <sub><strong>Command Palette</strong> (<code>Ctrl+K</code>)</sub>
    </td>
    <td align="center" width="50%">
      <img src="docs/screenshots/split-view.png" alt="Split View" /><br />
      <sub><strong>Split View</strong> (<code>Ctrl+Alt+S</code>)</sub>
    </td>
  </tr>
  <tr>
    <td align="center" width="50%">
      <img src="docs/screenshots/ai-agent-cursor.png" alt="AI Agent Live Cursor" /><br />
      <sub><strong>AI Agent Live Cursor &amp; Status</strong> (MCP)</sub>
    </td>
    <td align="center" width="50%">
      <img src="docs/screenshots/ai-agent.png" alt="AI Agent Login Handoff" /><br />
      <sub><strong>Human-in-the-Loop Login Handoff</strong> (MCP)</sub>
    </td>
  </tr>
  <tr>
    <td align="center" width="50%">
      <img src="docs/screenshots/downloads.png" alt="Downloads and BitTorrent" /><br />
      <sub><strong>Downloads, BitTorrent &amp; P2P Share</strong> (<code>Ctrl+J</code>)</sub>
    </td>
    <td align="center" width="50%">
      <img src="docs/screenshots/device-studio.png" alt="Device Emulation" /><br />
      <sub><strong>Device Emulation</strong> (<code>Ctrl+Shift+M</code>)</sub>
    </td>
  </tr>
</table>

---

## Install

1. Download **`Edgey-win-Setup.exe`** from [GitHub Releases](https://github.com/robbss/edgey-browser/releases/latest) and run it.
2. Edgey automatically checks for updates via [Velopack](https://velopack.io).

> **Requirements:** Windows 11 and the Microsoft Edge WebView2 Runtime (pre-installed on Windows 11).
>
> **Switching from another browser?** Edgey detects and imports bookmarks from **Chrome**, **Microsoft Edge**, **Opera**, and **Opera GX**.

---

## Features

### Native Performance
- **Zero-HTML browser chrome** — Tabs, address bar, menus, command palette, and Speed Dial are rendered directly with **Direct2D** and **DirectWrite** (no Electron or HTML chrome processes).
- **Single-process multi-window runtime** — Pre-warmed WebView2 tab pool for instant new tabs, async ad-block initialization, background SQLite writes, and automatic idle tab hibernation.

### Tabs, Workspaces & Power-User Navigation
- **Speed Dial** — Responsive grid with local clock/date, workspace switcher/creator popover, Recently Closed & Recent rail, drag-and-drop reordering, animated pop-out folders with inline rename, and `1`–`9` tile shortcuts.
- **Workspaces & Split View** — Organize tabs into workspaces with optional per-workspace isolated cookie profiles, view two tabs side-by-side (`Ctrl+Alt+S`), group tabs, close in MRU order, and restore multi-window sessions.
- **Command Palette (`Ctrl+K`)** — Search open tabs, bookmarks, full-text page history (SQLite FTS5), saved Read Later articles, workspaces, and browser actions — plus an inline calculator and unit/currency/timezone converter.
- **Mouse Gestures, Macros & Recorder** — Right-click mouse gestures (`gestures.toml`), keyboard/action macros (`macros.toml`), and a built-in action recorder.

### Privacy, Security & Zero-Account Sync
- **Built-in Ad & Tracker Blocking** — Powered by `adblock-rust` (EasyList, EasyPrivacy, uBlock Origin lists), plus an interactive element zapper, popunder blocking, tracking-parameter stripping, HTTPS-Only mode, and DNS-over-HTTPS presets (Cloudflare, Quad9, Mullvad, or custom).
- **Per-Site Controls** — Manage camera, microphone, location, notifications, and other site permissions directly behind the address bar lock icon, with a full overview in Settings.
- **Local Password Vault** — Encrypted with **AES-256-GCM** and **Windows DPAPI**, unlocked via **Windows Hello**, with login autofill (`Ctrl+\`) and a built-in password generator.
- **Zero-Account Encrypted Sync** — Sync bookmarks, Speed Dial, gestures, macros, search keywords, site settings, and preferences across PCs through any folder you choose (such as OneDrive). No Edgey server or account; passwords, history, and open tabs stay local to each PC.
- **Full JSON Backup** — Export and import your complete setup (settings, gestures, macros, bookmarks, Speed Dial, keywords, workspaces, site prefs, zapper rules, and recorded flows).

### Downloads, BitTorrent & P2P File Sharing
- **Download Manager & BitTorrent Client (`Ctrl+J`)** — Toolbar progress badge and dropdown list alongside a full downloads view with built-in magnet/torrent support (`librqbit`). Unfinished torrents resume automatically after a restart.
- **Direct Browser-to-Browser File Sharing** — Share any file with a link that opens in any browser. Transfers run peer-to-peer over WebRTC (both peers must stay online; strict corporate or mobile NATs may block direct connections).

### Extensions, Reading & Developer Tools
- **Chrome Extensions** — Install extensions from the Chrome Web Store, `.crx`/`.zip` archives, or unpacked folders, with automatic update checks and toolbar pinning.
- **Device Emulation Toolbar (`Ctrl+Shift+M`)** — Responsive drag handles, device presets, DPR, touch simulation, color-scheme emulation, and CPU/network throttling.
- **Developer & Content Helpers** — Automatic JSON and Markdown formatting, per-site zoom and custom CSS, and one-key screenshot capture (`Ctrl+Shift+S`).
- **Reading & Media** — Distraction-free Reader mode (`Ctrl+Alt+R`), offline Read Later archiving with images (`Ctrl+Alt+L`), video Picture-in-Picture (`Ctrl+Alt+P`), and on-demand page or selection translation via Google Translate (`Ctrl+Alt+T` — data is only sent when you trigger it).

---

## AI Apps & MCP Server

Edgey includes a built-in stdio **Model Context Protocol (MCP)** server that lets AI assistants inspect and drive real browser tabs over a local named pipe — without spawning a separate headless browser.

### One-Click Setup
Open **Settings > AI apps** to connect **Claude Code**, **Cursor**, or **VS Code** with one click.

For any other MCP client, point it at `edgey.exe --mcp`:

```json
{
  "mcpServers": {
    "edgey": {
      "command": "edgey.exe",
      "args": ["--mcp"]
    }
  }
}
```

### Built to Follow Along — and Stay in Control
- **Visual agent feedback** — Edgey brings the agent's tab into view when it starts, moves a labelled cursor to each target, and highlights elements before clicking or typing. Switch to another tab and the agent continues working in the background; popups and alerts opened by its pages stay scoped to it, and blocked clicks (like covered buttons) surface as clear errors.
- **Human-in-the-loop handoff** — When a login, 2FA prompt, or payment comes up, the agent can hand the tab to you. A banner explains what it needs, and the agent is blinded from the tab until you click **Done** or **Cancel**.
- **Granular guardrails** — Right-click any tab to make it **read-only** for agents, and maintain a **blocked sites** list in **Settings > AI apps**.

---

## Keyboard Shortcuts

<details>
<summary><strong>View all keyboard shortcuts</strong></summary>

#### Tabs & Windows
| Shortcut | Action |
| --- | --- |
| `Ctrl+T` | New tab (Speed Dial) |
| `1`–`9` | Launch Speed Dial tile or open folder (on Speed Dial) |
| `Ctrl+W` | Close tab (last tab returns to Speed Dial) |
| `Ctrl+Shift+T` | Reopen closed tab |
| `Ctrl+N` / `Ctrl+Shift+N` | New window / New private window |
| `Ctrl+Shift+X` | Save and close all windows |
| `Ctrl+Alt+S` | Toggle Split View |
| `Ctrl+Alt+1..9` | Switch workspace |
| `F11` | Toggle fullscreen |

#### Navigation & Library
| Shortcut | Action |
| --- | --- |
| `Ctrl+L` | Focus address bar |
| `Ctrl+K` | Command palette |
| `Ctrl+F` | Find in page |
| `Ctrl+D` | Bookmark current page |
| `Ctrl+H` | History |
| `Ctrl+Shift+O` | Bookmarks |
| `Ctrl+J` | Downloads and torrents |
| `Ctrl+,` | Settings |

#### Tools & Content
| Shortcut | Action |
| --- | --- |
| `Ctrl+\` | Autofill login |
| `Ctrl+Alt+R` | Toggle reader mode |
| `Ctrl+Alt+L` | Save page for later |
| `Ctrl+Alt+P` | Toggle picture-in-picture |
| `Ctrl+Alt+T` | Translate page or selection |
| `Ctrl+Shift+S` | Copy screenshot to clipboard |
| `Ctrl+Shift+M` | Toggle device emulation |

</details>

---

## Configuration & CLI

<details>
<summary><strong>Config files & command-line flags</strong></summary>

User configuration lives in `%LOCALAPPDATA%\Edgey\`, including:
- `gestures.toml` — Custom right-click mouse gestures for pages, links, selected text, and images.
- `macros.toml` — Custom browser macros.

#### CLI Flags
| Flag | Description |
| --- | --- |
| `edgey.exe [url]` | Open a URL in the running window (or launch a new window) |
| `--private` | Open a new private window |
| `--new-window` | Force opening in a new window instead of reusing an existing one |
| `--mcp` | Run the stdio MCP server bridge |
| `--register-default-browser` | Register Edgey as an available Windows default browser (HKCU) |
| `--pos X,Y` | Launch the window at a specific screen coordinate |

</details>

---

## Build from Source

Requires **Windows 11**, **Rust** (stable, `x86_64-pc-windows-msvc`), and the **WebView2 Runtime**.

```powershell
cargo test --release
cargo build --release
```

### Tech Stack

| Layer | Technology |
| --- | --- |
| UI Chrome & Compositing | Rust, Direct2D, DirectWrite, Win32 (`windows` crate) |
| Web Engine | Microsoft Edge WebView2 (`webview2-com`) |
| Ad & Tracker Blocking | `adblock-rust` |
| BitTorrent | `librqbit` |
| Storage & Full-Text Search | SQLite (`rusqlite`, FTS5) |
| Vault & Sync Crypto | `aes-gcm` (AES-256-GCM), Windows DPAPI, Windows Hello |
| Packaging & Auto-Updates | Velopack |

---

## License

Edgey is licensed under the [MIT License](LICENSE).
