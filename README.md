<div align="center">

**English** · [**ภาษาไทย**](README.th.md)

<img src="icons/icon.png" alt="Fitgirl Grabber" width="72" height="72" />

# Fitgirl Grabber

**Fast FitGirl link downloader for Windows. No IDM required.**

<a href="https://github.com/rocket5555/fitgirl-grabber/releases/latest/download/Fitgirl.Grabber.exe">
  <img src="https://img.shields.io/badge/⬇%20Download%20.exe-Windows%2010%20%2F%2011%20(6%20MB)-7F00FF?style=for-the-badge" alt="Download Fitgirl Grabber (.exe)" />
</a>

<br />

<sub>Click the purple button above to download (don't use the green <code>Code → Download ZIP</code> button).</sub>

</div>

<br />

<table>
  <tr>
    <td><img src="docs/preview-dark.png" alt="Dark Mode" /></td>
    <td><img src="docs/preview-light.png" alt="Light Mode (Thai)" /></td>
  </tr>
</table>

## How to Use

1. **Download & open** `Fitgirl.Grabber.exe` *(if Windows asks: **More info → Run anyway**)*.
2. **Copy** a FitGirl game page or **FuckingFast** link, then press `Ctrl+V` in the app.
3. **Click Download** and you're done!

## Highlights

- **Built-in fast downloader:** works immediately with no extra apps (pause & resume anytime).
- **MDM & IDM supported:** switch engines in one click, 1 to 5 files at once.
- **Smart file picker:** skips optional bonus files by default, shows total size, warns if disk space is low.
- **Clean UI:** Dark & Light mode, English & Thai, single 6 MB `.exe` (no install).

---

<details>
<summary><strong>FAQ & Troubleshooting</strong></summary>

- **Need IDM or MDM?** No, the Built-in engine works out of the box.
- **Where do files save?** `Downloads\Fitgirl Downloads\<Game Name>` (changeable anytime).
- **Website check popup?** Normal. Click confirm once and downloads continue automatically.
- **Won't open on old Windows 10?** Install [Microsoft Edge WebView2](https://developer.microsoft.com/en-us/microsoft-edge/webview2/) once and reopen.
</details>

<details>
<summary><strong>For Developers: Build from Source</strong></summary>

Requires [Rust](https://rustup.rs/) on Windows:
```powershell
cargo test
cargo build --release
```
All releases are built automatically via [GitHub Actions](https://github.com/rocket5555/fitgirl-grabber/actions). Licensed under [MIT](LICENSE).
</details>
