<div align="center">

<img src="icons/icon.png" alt="Fitgirl Grabber icon" width="76" height="76" />

# Fitgirl Grabber

**Fast, lightweight native Windows downloader with a Liquid Glass UI, Built-in multi-connection engine, Mister Download Manager (MDM), and IDM integration.**

[![Release](https://img.shields.io/github/v/release/rocket5555/fitgirl-grabber?style=flat-square&color=7F00FF)](https://github.com/rocket5555/fitgirl-grabber/releases/latest)
[![Build](https://img.shields.io/github/actions/workflow/status/rocket5555/fitgirl-grabber/release.yml?branch=main&style=flat-square)](https://github.com/rocket5555/fitgirl-grabber/actions)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue?style=flat-square)](LICENSE)
[![Platform: Windows](https://img.shields.io/badge/Windows-10%20%2F%2011-0078D6?style=flat-square)](https://github.com/rocket5555/fitgirl-grabber/releases/latest)

[Download Latest Release](https://github.com/rocket5555/fitgirl-grabber/releases/latest) · [Features](#features) · [How to Use](#how-to-use) · [Build from Source](#build-from-source)

</div>

---

## Preview

<table>
  <tr>
    <td><img src="docs/preview-dark.png" alt="Fitgirl Grabber Dark Mode (Gen X Soft Club)" /></td>
    <td><img src="docs/preview-light.png" alt="Fitgirl Grabber Light Mode (Frutiger Aero)" /></td>
  </tr>
  <tr>
    <td align="center"><sub><strong>Dark Mode</strong> (Default) · English</sub></td>
    <td align="center"><sub><strong>Light Mode</strong> · Thai (ภาษาไทย)</sub></td>
  </tr>
</table>

---

## Features

- **3 Download Engines in One App (`Built-in | MDM | IDM`)**
  - **Built-in Engine (Default, zero extra software needed):** Native Rust multi-segment HTTP/1.1 downloader with dynamic work-stealing, pre-allocated direct offset writes (zero 99% rebuild pause), persistent Pause & Resume, auto-refresh for expired links, size-aware adaptive concurrency (`Auto` or `1–5`), and early tail pre-start overlap so speeds never dip between parts.
  - **Mister Download Manager (MDM):** Auto-detection, silent queuing, `1–5` parallel files in both *Fast* and *Fresh Links* modes, and live batch progress tracking.
  - **Internet Download Manager (IDM):** Auto-detection, silent queue feeding, `1–5` concurrent queue control, and live batch progress tracking.
- **Smart Link & Package Detection**
  - Supports PrivateBin encrypted paste links, direct filehost lists, `.txt` drag-and-drop, and automatic extraction when pasting a full webpage URL.
  - Automatically separates main archive parts from **Language Packs** (`fg-selective-*`) and **Optional Files** (`fg-optional-*`, skipped by default).
- **Total Size & Low-Friction Disk Space Reminder**
  - Shows total download size dynamically as you select/deselect files and displays a calm, non-blocking warning banner with a one-click **Change Folder** button if free disk space is lower than required.
- **Polished, Native & Fast**
  - Single standalone `~6 MB` Windows executable built with Rust + Tauri v2 (no Python, Node.js, or external Chrome required).
  - Smooth Liquid Glass UI in **Dark Mode** and **Light Mode**, full **English & Thai (`ภาษาไทย`)** support with zero layout shift, responsive from `900p` to `8K` and ultrawide/triple-screen setups, plus Mouse **M4 / M5** Back/Forward navigation.

---

## Download & Install

1. Go to [**Releases**](https://github.com/rocket5555/fitgirl-grabber/releases/latest) and download **`Fitgirl Grabber.exe`**.
2. Double-click **`Fitgirl Grabber.exe`** to run — no installer needed.

> **Note about Windows SmartScreen:** Because this is a free open-source indie app without a paid code-signing certificate, Windows may show *"Windows protected your PC"* on the first launch. Click **More info → Run anyway**. Every release `.exe` is compiled transparently from this public source code via GitHub Actions and published with a matching `SHA256SUMS.txt` checksum.

---

## How to Use

1. Copy a supported paste link, filehost list, or webpage URL (or drag-and-drop a `.txt` file).
2. Click **Paste** (or press `Ctrl+V`).
3. Review your files, toggle any optional or language packs, and pick **Built-in**, **MDM**, or **IDM**.
4. Click **Download** — progress, speed, ETA, and folder organization are handled automatically.

---

## Build from Source

### Prerequisites
- [Rust (stable)](https://rustup.rs/)
- Windows 10 / 11 with Microsoft Edge WebView2 Runtime (pre-installed on Windows 11 and modern Windows 10)

### Commands
```powershell
# Run strict lint & tests
cargo clippy --all-targets -- -D warnings
cargo test

# Build optimized release binary
cargo build --release
# Output: target\release\fitgirl_grabber.exe
```

---

## License

Licensed under the [MIT License](LICENSE).
