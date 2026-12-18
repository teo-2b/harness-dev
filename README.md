# Harness

Native desktop interface (Rust + [GPUI](https://gpui.rs) via `gpui-kit`) for coding-agent harnesses:
**Claude Code**, **Codex** and **OpenCode**. Runs on Windows, macOS and Linux.

## Features
- Projects (local folders) and threads per project, persisted in the user data folder
  (`%APPDATA%\harness`, `~/Library/Application Support/harness`, `~/.local/share/harness`).
- Streaming conversation: assistant markdown, tool steps (commands, reads, edits), errors.
- Harness + model picker per thread; follow-up turns resume the harness session.
- Stop a running turn.
- Auto-update from GitHub Releases (see below).

## How each harness is driven
| Harness | Command (prompt sent on stdin unless noted) |
|---|---|
| Claude Code | `claude -p --output-format stream-json --verbose --permission-mode acceptEdits [--resume <id>]` |
| Codex | `codex exec [resume <id>] --json --full-auto --skip-git-repo-check -` |
| OpenCode | `opencode run --format json [--session <id>] <prompt>` |

The CLIs must be installed and on `PATH`. On macOS/Linux the app imports your login shell's
`PATH` at startup, so CLIs installed with npm, Homebrew or in `~/.local/bin` are found even when
the app is launched from Finder or a desktop launcher.

## Develop
```sh
cargo run
```
Linux build deps (Debian/Ubuntu):
```sh
sudo apt-get install -y build-essential pkg-config clang cmake libxkbcommon-dev libxkbcommon-x11-dev \
  libwayland-dev libvulkan-dev mesa-vulkan-drivers libfontconfig-dev libfreetype-dev libx11-xcb-dev \
  libxcb1-dev libssl-dev libzstd-dev libasound2-dev
```

## Releasing
Push a version tag; `.github/workflows/release.yml` builds every platform and publishes a GitHub Release:
```sh
git tag v0.2.0 && git push origin v0.2.0
```
The version in `Cargo.toml` is set from the tag during the build. Release assets:

| File | What it is |
|---|---|
| `harness-windows-x86_64.exe` | Portable Windows app (also the auto-update payload) |
| `harness-macos-aarch64.dmg` / `harness-macos-x86_64.dmg` | macOS app, drag to Applications |
| `harness-macos-aarch64` / `harness-macos-x86_64` | Raw macOS binaries (auto-update payload) |
| `harness-linux-x86_64.tar.gz` | Linux binary |
| `harness-linux-x86_64` | Raw Linux binary (auto-update payload) |

`.github/workflows/ci.yml` runs the tests on all three OSes on every push to `main` and on pull requests.

## Auto-update
Release builds embed the repository they were built from (`HARNESS_REPO`). At startup and every six hours
the app asks GitHub for the latest release; when it is newer, an **Update to x.y.z** button appears in the
title bar. Clicking it downloads this platform's binary, checks its size against what GitHub reports, and
replaces the running executable in place; **Restart to use x.y.z** then relaunches the app. No reinstall.

Notes:
- The app must be able to write to its own folder (fine for a portable `.exe` in your user folder or
  `/Applications/Harness.app`; not for `C:\Program Files` without admin rights).
- Builds are not code-signed: Windows SmartScreen and macOS Gatekeeper warn on first launch
  (macOS: right-click → Open). On macOS the app re-signs itself ad hoc after an update.
- The repository must be public, or its releases must be reachable without authentication.
- `HARNESS_UPDATE_API` overrides the GitHub API root, to test the updater against a local server.
