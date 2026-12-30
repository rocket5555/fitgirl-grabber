<div align="center">

**English** · [**ภาษาไทย (Thai)**](README.th.md)

<br />

<img src="icons/icon.png" alt="Fitgirl Grabber icon" width="80" height="80" />

# Fitgirl Grabber

**Fast, beginner-friendly Windows downloader for FitGirl links with a built-in high-speed engine, MDM, and IDM support.**

<br />

<a href="https://github.com/rocket5555/fitgirl-grabber/releases/latest/download/Fitgirl.Grabber.exe">
  <img src="https://img.shields.io/badge/⬇%20Download%20Fitgirl%20Grabber%20(.exe)-Windows%2010%20%2F%2011%20(6%20MB)-7F00FF?style=for-the-badge" alt="Download Fitgirl Grabber (.exe)" />
</a>

<br /><br />

[![Release](https://img.shields.io/github/v/release/rocket5555/fitgirl-grabber?style=flat-square&color=7F00FF)](https://github.com/rocket5555/fitgirl-grabber/releases/latest)
[![Build](https://img.shields.io/github/actions/workflow/status/rocket5555/fitgirl-grabber/release.yml?branch=main&style=flat-square)](https://github.com/rocket5555/fitgirl-grabber/actions)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue?style=flat-square)](LICENSE)

<sub>Direct 1-click download · No installer · No VS Code or compiling needed · Works right out of the box</sub>

</div>

> [!IMPORTANT]
> **New to GitHub? Read this first (takes 10 seconds):**
> - Click the big purple **Download Fitgirl Grabber (.exe)** button above to download the ready-to-run program directly (or pick it from the [**Releases**](https://github.com/rocket5555/fitgirl-grabber/releases/latest) page on the right).
> - **Do NOT click the green `<> Code` → `Download ZIP` button** (that only downloads raw source code for programmers, not the runnable app!).
> - You do **not** need VS Code, Rust, Python, IDM, or anything else. Just double-click the `.exe` and use it.

---

## Preview

<table>
  <tr>
    <td><img src="docs/preview-dark.png" alt="Fitgirl Grabber Dark Mode" /></td>
    <td><img src="docs/preview-light.png" alt="Fitgirl Grabber Light Mode (Thai)" /></td>
  </tr>
  <tr>
    <td align="center"><sub><strong>Dark Mode</strong> (Default) · English</sub></td>
    <td align="center"><sub><strong>Light Mode</strong> · Thai (ภาษาไทย)</sub></td>
  </tr>
</table>

---

## Quick Start (3 Easy Steps)

### 1. Download the app
Click [**Download Fitgirl Grabber (.exe)**](https://github.com/rocket5555/fitgirl-grabber/releases/latest/download/Fitgirl.Grabber.exe). Your browser will immediately download **`Fitgirl.Grabber.exe`** (`~6 MB`).

### 2. Double-click to open
Put `Fitgirl.Grabber.exe` anywhere you like (Desktop, Downloads, etc.) and double-click it. No installation required.

> [!NOTE]
> **If Windows shows a blue "Windows protected your PC" popup:**
> Because this is a free open-source app without a paid developer certificate, Windows shows this warning on new indie programs.
> 1. Click **More info**
> 2. Click **Run anyway**
>
> Every release `.exe` is compiled directly from this public source code on GitHub's own servers ([view build logs](https://github.com/rocket5555/fitgirl-grabber/actions)) and comes with a matching `SHA256SUMS.txt` checksum.

### 3. Paste a link and download
1. Right-click **`Filehoster: FuckingFast`** on the game page and choose **Copy link** *(or just copy the full FitGirl game page URL; the app finds the links automatically)*.
2. Click **Paste** inside Fitgirl Grabber (or press `Ctrl+V`).
3. Pick any **Language Packs** or **Optional Files** you want (optional bonus files are skipped by default to save space).
4. Choose your download engine:
   - **Built-in** *(Recommended: works immediately with no extra software, pause & resume anytime)*
   - **MDM** *(Mister Download Manager)*
   - **IDM** *(Internet Download Manager)*
5. Click **Download** and you're done!

---

## Why Use Fitgirl Grabber?

- **Zero Setup:** Single `~6 MB` standalone Windows app. No Python, no Node.js, no browser extensions, no random Chrome popups.
- **Fast Built-in Engine:** Multi-connection downloading with dynamic work-stealing, direct disk writes (no 99% rebuild stall), persistent Pause & Resume, auto-refresh for expired links, and smart parallel scheduling (`Auto` or `1–5` files at once).
- **MDM & IDM Integration:** Auto-detects Mister Download Manager and Internet Download Manager, queues files silently with `1–5` parallel downloads, and tracks total completion percentage.
- **Total Size & Low-Space Reminder:** Shows the total download size as you toggle files and gently warns you (with a 1-click **Change Folder** button) if your drive does not have enough free space.
- **Bilingual & Polished UI:** Smooth Liquid Glass design in **Dark** and **Light** modes, instant **English / Thai (`ภาษาไทย`)** switch, Mouse **M4 / M5** Back/Forward navigation, and clean scaling from `900p` to `8K`.

---

## Common Questions

<details>
<summary><strong>Do I need IDM or MDM installed to use this?</strong></summary>

No! The **Built-in** engine is selected by default and downloads at full speed without installing any other software. If you already use **Mister Download Manager (MDM)** or **IDM**, you can switch to them with one click.
</details>

<details>
<summary><strong>The app says a website check is needed. Is that normal?</strong></summary>

Yes. Occasionally the file host asks for a quick browser verification check. Fitgirl Grabber will ask your permission first, open a clean built-in verification window once, and continue downloading automatically after you pass the check.
</details>

<details>
<summary><strong>Where are my downloaded files saved?</strong></summary>

By default they go into your `Downloads\Fitgirl Downloads\<Game Name>` folder. You can change the folder anytime by clicking the folder pill in the app, and click **Folder** to open it immediately.
</details>

<details>
<summary><strong>Nothing happens when I double-click on an older Windows 10 PC</strong></summary>

Windows 11 and updated Windows 10 already include Microsoft Edge WebView2. On very old or stripped-down Windows 10 installs, install the official free [Microsoft Edge WebView2 Runtime](https://developer.microsoft.com/en-us/microsoft-edge/webview2/) (Evergreen Bootstrapper) once and reopen Fitgirl Grabber.
</details>

---

<details>
<summary><strong>For Developers Only: Build from Source</strong></summary>

Regular users do **not** need this section. Just download [`Fitgirl.Grabber.exe`](https://github.com/rocket5555/fitgirl-grabber/releases/latest/download/Fitgirl.Grabber.exe) above.

### Prerequisites
- [Rust (stable)](https://rustup.rs/)
- Windows 10 / 11 with WebView2 Runtime

### Commands
```powershell
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
# Output: target\release\fitgirl_grabber.exe
```
</details>

---

## License

Licensed under the [MIT License](LICENSE).
