# Edgey

A fast, personal Windows 11 web browser built with Rust and WebView2.

## Design
- **Carbon Matte + Silver** flush borderless top bar (`70px`), elevation-only active tab, borderless omnibox, and Adblock Shield on the toolbar right.
- Fixed `200px` tabs that smoothly slim down to `44px`, MRU tab closing, and isolated Workspaces.
- **Opera mouse gestures** (invisible, no trails or popups) matching the latest official Opera bindings.

## Features
- **Multi-window & session restore**: Full multi-window session persistence (`session_windows` / `window_session_tabs`), closing the last tab returns to Speed Dial, and `Ctrl+Shift+X` saves & closes all windows at once.
- **Workspaces & custom tab context menu**: Isolated tabs & pinned tabs per workspace (`Ctrl+Alt+1..9`), duplicate, mute, hibernate, move to workspace/new window.
- **`Ctrl+K` Command Palette**: Fuzzy search across tabs/commands/bookmarks/history, inline calculator, background audio controls, and quick actions.
- **Adblock & Privacy**: `adblock-rust` with EasyList/EasyPrivacy + binary cache, Element Zapper, tracking parameter stripper, HTTPS-Only mode, and DNS-over-HTTPS presets.
- **Local Password Vault**: DPAPI + AES-256-GCM encrypted SQLite vault unlocked via Windows Hello, native login autofill overlay, and 20-char/passphrase generator.
- **Scratchpad, Reader Mode, Per-Site Zoom/CSS, Screenshots & Speed Dial**: Sidebar notes with clipped web snippets, Carbon Matte Shadow DOM reader mode, per-host zoom & custom CSS, viewport/full-page screenshot capture, and draggable Speed Dial folders with cached favicons.
- **OTA Updates**: Powered by [Velopack](https://velopack.io) delta updates via GitHub Releases. Checks automatically in the background on startup and lets you 1-click **Update & Restart** (preserving all open windows and tabs).

## Install
Download `Edgey-win-Setup.exe` from the [Releases](https://github.com/robbss/edgey-browser/releases) page and run it. Future updates are delivered automatically inside the browser.

## Keyboard Shortcuts
| Shortcut | Action |
| --- | --- |
| `Ctrl+T` | New Tab (Speed Dial) |
| `Ctrl+N` / `Ctrl+Shift+N` | New Window / New Private Window |
| `Ctrl+W` | Close Tab (last tab resets to Speed Dial) |
| `Ctrl+Shift+T` | Reopen Closed Tab |
| `Ctrl+Shift+X` | Save & Close All Windows |
| `Ctrl+L` | Focus Omnibox |
| `Ctrl+K` | Command Palette (fuzzy search + calculator) |
| `Ctrl+B` | Toggle Sidebar |
| `Ctrl+Alt+1..9` | Switch Workspace |
| `Ctrl+Alt+R` | Toggle Reader Mode |
| `Ctrl+Shift+S` | Copy Screenshot to Clipboard |
| `Ctrl+,` | Open Settings |

## Build Locally
```powershell
cargo test --release
cargo build --release
```

## Cutting a Release
GitHub Actions builds tests, packages the Velopack installer + delta update packages (`vpk`), and publishes a GitHub Release whenever a `v*` tag is pushed:
```powershell
git tag -a v1.1.0 -m "Edgey v1.1.0"
git push origin v1.1.0
```
You can also trigger a release manually from the **Actions → Release** tab with `workflow_dispatch`.
