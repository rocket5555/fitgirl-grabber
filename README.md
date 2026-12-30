<div align="center">

**English** · [**ภาษาไทย (Thai)**](README.th.md)

<br />

<img src="icons/icon.png" alt="Fitgirl Grabber icon" width="80" height="80" />

# Fitgirl Grabber

**Simple, fast Windows downloader for FitGirl links. Works right out of the box with a built-in high-speed downloader, plus optional MDM and IDM support.**

<br />

<a href="https://github.com/rocket5555/fitgirl-grabber/releases/latest/download/Fitgirl.Grabber.exe">
  <img src="https://img.shields.io/badge/⬇%20Download%20Fitgirl%20Grabber%20(.exe)-Windows%2010%20%2F%2011%20(6%20MB)-7F00FF?style=for-the-badge" alt="Download Fitgirl Grabber (.exe)" />
</a>

<br /><br />

[![Release](https://img.shields.io/github/v/release/rocket5555/fitgirl-grabber?style=flat-square&color=7F00FF)](https://github.com/rocket5555/fitgirl-grabber/releases/latest)
[![Build](https://img.shields.io/github/actions/workflow/status/rocket5555/fitgirl-grabber/release.yml?branch=main&style=flat-square)](https://github.com/rocket5555/fitgirl-grabber/actions)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue?style=flat-square)](LICENSE)

<sub>1-click download · No installation · No coding tools needed · Double-click and use</sub>

</div>

> [!IMPORTANT]
> **New to GitHub? Read this first (10 seconds):**
> - Click the big purple **Download Fitgirl Grabber (.exe)** button above to download the ready-to-run app right away (or grab it from [**Releases**](https://github.com/rocket5555/fitgirl-grabber/releases/latest) on the right).
> - **Do NOT click the green `<> Code` → `Download ZIP` button** (that only downloads raw code for programmers, not the runnable app).
> - You do **not** need VS Code, coding tools, IDM, or any setup. Just double-click the `.exe` and use it.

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
Click [**Download Fitgirl Grabber (.exe)**](https://github.com/rocket5555/fitgirl-grabber/releases/latest/download/Fitgirl.Grabber.exe). Your browser will immediately download `Fitgirl.Grabber.exe` (~6 MB).

### 2. Double-click to open
Move `Fitgirl.Grabber.exe` anywhere you like (Desktop, Downloads, etc.) and double-click it. No installation required.

> [!NOTE]
> **If Windows shows a blue "Windows protected your PC" popup:**
> This is normal for free indie apps that don't pay for a Microsoft publisher certificate.
> 1. Click **More info**
> 2. Click **Run anyway**
>
> Every release is automatically built by GitHub straight from the public code here so anyone can verify it is safe ([view build history](https://github.com/rocket5555/fitgirl-grabber/actions)).

### 3. Paste a link and download
1. Right-click **Filehoster: FuckingFast** on the FitGirl page and choose **Copy link** *(or just copy the full FitGirl game page URL; the app finds the links automatically)*.
2. Click **Paste** inside Fitgirl Grabber (or press `Ctrl+V`).
3. Pick any **Language Packs** or **Optional Files** you want (optional bonus files are unchecked by default to save space).
4. Choose how you want to download:
   - **Built-in** *(Recommended: works immediately with no extra apps, pause & resume anytime)*
   - **MDM** *(Mister Download Manager)*
   - **IDM** *(Internet Download Manager)*
5. Click **Download** and you're done!

---

## What It Does

- **Ready in Seconds:** Just one tiny ~6 MB file. No installer, no browser extensions, and no random Chrome popups.
- **Fast Built-in Downloader:** Downloads at full speed right out of the box, finishes cleanly with no 99% freeze, lets you pause & resume anytime, refreshes expired links automatically, and downloads 1 to 5 files at once (or picks the best speed automatically).
- **Works with MDM & IDM Too:** Finds Mister Download Manager and IDM on your PC automatically, queues all files silently with 1 to 5 files at once, and tracks overall progress.
- **Total Size & Low-Space Warning:** Shows the total download size as you check/uncheck files and gently warns you (with a 1-click **Change Folder** button) if your drive doesn't have enough space.
- **Clean, Comfortable Interface:** Dark & Light themes, instant English / Thai (`ภาษาไทย`) switch, mouse Back/Forward buttons supported, and looks sharp on any monitor.

---

## Common Questions

<details>
<summary><strong>Do I need IDM or MDM installed to use this?</strong></summary>

No! The **Built-in** downloader is selected by default and runs at full speed with no extra software needed. If you already use **Mister Download Manager (MDM)** or **IDM**, you can switch to them with one click.
</details>

<details>
<summary><strong>The app says a website check is needed. Is that normal?</strong></summary>

Yes. Sometimes the file host asks for a quick browser check to confirm you're human. Fitgirl Grabber asks you first, opens a small verification window once, and continues downloading automatically as soon as you pass it.
</details>

<details>
<summary><strong>Where are my downloaded files saved?</strong></summary>

By default they go into `Downloads\Fitgirl Downloads\<Game Name>`. You can change the save folder anytime by clicking the folder button in the app, and click **Folder** to open it right away.
</details>

<details>
<summary><strong>Nothing happens when I double-click on an older Windows 10 PC</strong></summary>

Windows 11 and up-to-date Windows 10 PCs already have everything needed. On very old or stripped-down Windows 10 installs, install Microsoft's free [Edge WebView2](https://developer.microsoft.com/en-us/microsoft-edge/webview2/) once, then open Fitgirl Grabber again.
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
