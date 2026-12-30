<div align="center">

**English** · [**ภาษาไทย**](README.th.md)

<img src="icons/icon.png" alt="Fitgirl Grabber" width="72" height="72" />

# Fitgirl Grabber

**Blazing-fast FitGirl downloader for Windows. Zero IDM required.**

<a href="https://github.com/rocket5555/fitgirl-grabber/releases/latest/download/Fitgirl.Grabber.exe">
  <img src="https://img.shields.io/badge/⬇%20Download%20.exe-Windows%2010%20%2F%2011%20(6%20MB)-7F00FF?style=for-the-badge" alt="Download Fitgirl Grabber (.exe)" />
</a>

<br />

<sub>Hit the purple button above to grab the <code>.exe</code> (skip the green <code>Code → Download ZIP</code> button, that's just raw code).</sub>

</div>

<br />

<p align="center">
  <img src="docs/preview-dark.png" alt="Dark Mode (English)" width="100%" />
</p>
<p align="center">
  <img src="docs/preview-light.png" alt="Light Mode (Thai)" width="100%" />
</p>

## 3 Steps & Done

1. **Download & open** `Fitgirl.Grabber.exe` *(if Windows asks: **More info → Run anyway**)*.
2. **Copy** any FitGirl game page or **FuckingFast** link and hit `Ctrl+V`.
3. **Click Download** and find something to eat.

## Why Use This?

- **Built-in full-speed engine:** hits max speed right out of the box, with pause & resume anytime.
- **Smooth operatorrr with MDM & IDM:** switch in one click, download 1 to 5 files at once.
- **i gotchu fam:** skips optional extras by default, shows total size, and warns before your drive fills up.
- **Miata size 6 MB `.exe`:** no install, Dark & Light themes, English & Thai built in.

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
