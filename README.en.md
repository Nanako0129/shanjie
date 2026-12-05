<p align="center"><a href="README.md">繁體中文</a> · <b>English</b></p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/banner-en-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="docs/images/banner-en-light.png">
    <img src="docs/images/banner-en-light.png" alt="BopoMola (善解輸入法) — open-source Bopomofo input method for macOS and Windows" width="840">
  </picture>
</p>

<h1 align="center">BopoMola (善解輸入法)</h1>

<p align="center">
  <strong>An open-source Traditional Chinese Bopomofo IME built for first-pass accuracy: whole-sentence decoding on every keystroke, local neural reranking on pause.</strong>
</p>

<p align="center">
  <a href="https://github.com/Nanako0129/BopoMola/releases/latest"><img src="https://img.shields.io/github/v/release/Nanako0129/BopoMola?style=flat-square&color=B83B28&label=Release" alt="GitHub Release"></a>
  <img src="https://img.shields.io/badge/macOS-26%2B%20Apple%20Silicon-111111?style=flat-square&logo=apple" alt="macOS 26+ Apple Silicon">
  <img src="https://img.shields.io/badge/Windows-10%2022H2%20%2F%2011%20x64%20%26%20ARM64-0078D4?style=flat-square" alt="Windows 10/11 x64 & ARM64">
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-Apache--2.0-blue?style=flat-square" alt="Apache-2.0 License"></a>
  <a href="https://bopomola.dev/try"><img src="https://img.shields.io/badge/Try%20Online-bopomola.dev%2Ftry-2E6F95?style=flat-square" alt="Try Online at bopomola.dev/try"></a>
</p>

<p align="center">
  <a href="#real-machine-demos">Demos</a> ·
  <a href="#how-local-decoding-works">How It Works</a> ·
  <a href="#features">Features</a> ·
  <a href="#installation">Installation</a> ·
  <a href="#open-source-projects-adopting-bopomola">Adopters</a> ·
  <a href="#for-vchewing-users">vChewing</a> ·
  <a href="#documentation-licensing--contributing">Docs &amp; Licensing</a> ·
  <a href="#sponsor">Sponsor</a>
</p>

**BopoMola (善解輸入法)** (formerly `shanjie`) is an open-source Traditional Chinese Bopomofo (Zhuyin) input method for macOS and Windows focused on picking the right homophone on the first pass.

On every keystroke, BopoMola decodes the entire sentence locally using text already committed before the cursor. When you pause or commit, a compact on-device language model reranks the top candidates in the background. Other than checking for updates, BopoMola does not connect to the internet.

Try it in your browser at [bopomola.dev/try](https://bopomola.dev/try), or visit [bopomola.dev](https://bopomola.dev) for guides and documentation.

---

## Real-Machine Demos

Each clip below was recorded unedited (BopoMola v0.9.1) inside a macOS virtual machine by sending the exact same keystroke sequence into Apple's built-in Bopomofo IME and BopoMola side by side.

<table>
  <tr>
    <td align="center" width="50%">
      <img src="docs/images/demo-github.gif" alt="macOS VM recording comparing Apple Bopomofo and BopoMola on mixed English and brand casing" width="400"><br>
      <sub><b>Mixed English &amp; Brand Casing</b><br>Keys: <code>ㄨㄛˇ push ␣ ㄉㄠˋ GitHub ␣ ㄌㄜ˙ ↵</code><br>Apple Bopomofo: <code>我調Ｇㄌㄧㄜ˙</code> · BopoMola: <code>我 push 到 GitHub 了</code></sub>
    </td>
    <td align="center" width="50%">
      <img src="docs/images/demo-pr.gif" alt="macOS VM recording comparing Apple Bopomofo and BopoMola on inline English in chat" width="400"><br>
      <sub><b>Inline English in Chat</b><br>Keys: <code>ㄅㄤ ㄨㄛˇ review ␣ ㄓㄜˋ ㄍㄜ˙ PR ␣ ↵</code><br>Apple Bopomofo: <code>幫我這個ＰＲ</code> · BopoMola: <code>幫我 review 這個 PR</code></sub>
    </td>
  </tr>
  <tr>
    <td align="center" width="50%">
      <img src="docs/images/demo-bug.gif" alt="macOS VM recording comparing Apple Bopomofo and BopoMola on homophone disambiguation after English" width="400"><br>
      <sub><b>Homophone Resolution After English</b><br>Keys: <code>ㄓㄜˋ ㄍㄜ˙ bug ␣ ㄇㄧㄥˊ ㄊㄧㄢ ㄗㄞˋ ㄒㄧㄡ ↵</code><br>Apple Bopomofo: <code>這個咪贏天在修</code> · BopoMola: <code>這個 bug 明天再修</code></sub>
    </td>
    <td align="center" width="50%">
      <img src="docs/images/demo-anime.gif" alt="macOS VM recording comparing Apple Bopomofo and BopoMola on Anime and Games proper nouns" width="400"><br>
      <sub><b>Domain-Pack Proper Nouns</b><br>Keys: <code>ㄙㄢ ㄐㄧㄠˇ ㄔㄨ ㄏㄨㄚˊ ㄏㄠˇ ㄨㄣ ㄖㄡˊ ↵</code><br>Apple Bopomofo: <code>三角出華好溫柔</code> · BopoMola: <code>三角初華好溫柔</code></sub>
    </td>
  </tr>
</table>

<p align="center">
  <img src="docs/images/demo-win11.gif" alt="Windows 11 Notepad recording showing BopoMola native TSF composition and candidate popup" width="720"><br>
  <sub><b>Windows 11 Notepad</b> — native TSF composition and candidate popup running the shared core engine and models.</sub>
</p>

---

## How Local Decoding Works

```mermaid
flowchart LR
  K["Keystrokes and cursor context
(up to 64 chars on same line)"] --> D["Whole-sentence decoder
(every keystroke, 3.83 ms p95 on M1)
Bigram, trigram, word-class, KN models"]
  D -->|"Top 64 paths"| M["Local selection memory
(per-context corrections
and 2-4 char learned words)"]
  D -->|"Top 8 on pause"| R["Semantic reranker SJ-SR-10-31M
(~30.57M params, up to 62-char context)
Background pass, no unseen words"]
  R --> C["Candidate and composition state
(on-device only)"]
  M --> C
```

1. **Whole-sentence decoding**: Every keystroke scores word sequences across the composition buffer using the lexicon, bigram (`SJ-LM-7-9.7M`), word-class (`SJ-WC-6-512C`), Kneser–Ney (`SJ-KN-2-397K`), trigram (`SJ-CX-2-7.7M` / `SJ-CX-2-950K`), and colloquial (`SJ-CL-2-69K`) tables, alongside pronunciation priors and same-line context repetition (up to 64 characters before the cursor, 2 characters in terminals, none in password fields).
2. **Background semantic reranking**: On a typing pause or before commit, the ~30.57M-parameter character language model (`SJ-SR-10-31M`) reads up to 62 characters before the cursor and reranks the top 8 candidates without introducing unseen characters.
3. **Local selection memory**: Corrections made in the candidate window and picks from prediction are saved per context inside the local app sandbox and never leave the device.

On v1.0.0 measured on a MacBook Air M1, replaying `dev302` gives **3.83 ms** per-key p95 latency (both Chat and Formal profiles), **380 MB** (Chat) / **376 MB** (Formal) resident memory (RSS), and **95.0%** (Chat) / **95.7%** (Formal) whole-sentence accuracy. Full methodology and benchmark tables live at [bopomola.dev/how](https://bopomola.dev/how) and [bopomola.dev/benchmark](https://bopomola.dev/benchmark).

---

## Features

| Area | What BopoMola provides |
|---|---|
| **Keyboard & Punctuation** | Standard and Eten Bopomofo layouts; Microsoft Bopomofo key habits option on Windows; optional Wheat Bopomofo (`小麥注音`) punctuation layout; customizable half-width symbol keys; `Option` + symbol full-width characters and Chinese punctuation on macOS |
| **Decoding & Profiles** | Per-keystroke whole-sentence decoding with pronunciation priors, tone-sandhi and colloquial reading support, and Chat / Formal profiles (automatic per-app switching or manual override) |
| **Semantic Reranking** | Background ~30.57M-parameter character LM (`SJ-SR-10-31M`) reranking the top 8 candidates with selectable strength: Conservative, Standard, Aggressive, or Off |
| **Prediction & Fuzzy Input** | Live next-word and multi-syllable prediction (`Tab` to enter, `↓` to expand); optional omit-finals prediction (initials-only or toneless); optional fuzzy pairs (`ㄣ`/`ㄥ`, `ㄓ`/`ㄗ`, `ㄔ`/`ㄘ`, `ㄕ`/`ㄙ`), adjacent-key tolerance on Standard layout, and single-symbol typo recovery |
| **Mixed English** | Inline English without switching input modes (`Shift`-started words with completions and automatic detection when keys cannot form Bopomofo), canonical casing for 200+ brands and acronyms, 82 EN–ZH hybrid terms (`K書`, `CP值`), optional single-`Shift` toggle (left, right, or both on macOS), and optional auto-spacing |
| **Lexicon & Domain Packs** | 5 built-in packs—Anime & Games, Tech & AI, Beauty & Skincare, Memes & Streaming, and Movie Quotes (off by default)—plus an 8,516-entry proper-noun layer |
| **Candidate Window & Memory** | Horizontal or vertical candidate window, light/dark appearance (plus Liquid Glass depth on macOS), per-context correction memory, 2–4 character word learning, and `⌘⌫` (macOS) to forget an entry |

---

## Installation

### macOS

Requires **macOS 26 (Tahoe) or later** on **Apple Silicon**. Choose one installation method below and do not mix them. Full installation, switching, and uninstall steps are at [bopomola.dev/install](https://bopomola.dev/install).

**Installer (recommended)**: Download `bopomola-<version>-macos-installer.zip` (`bopomola-installer-<version>.zip` for v1.0.0, `shanjie-installer-<version>.zip` for v0.9.1 and earlier) from [GitHub Releases](https://github.com/Nanako0129/BopoMola/releases/latest), unzip it, and open **安裝善解輸入法** (BopoMola Installer). The welcome screen offers two installation scopes:

- **This Mac** (`/Library/Input Methods`): available to every account on the Mac and stays active when an app enables Secure Input (password managers, Terminal secure keyboard entry); prompts for an administrator password on install and update.
- **Only my account** (`~/Library/Input Methods`): installs without a password and updates in one click; macOS pauses user-scoped input methods while Secure Input is active.

**Homebrew** (current user account only):

```sh
brew install --cask nanako0129/tap/bopomola
"$HOME/Library/Input Methods/善解輸入法.app/Contents/MacOS/shanjie" install
```

The second command registers and enables BopoMola if macOS has not registered it yet. If it exits with code `3`, open **System Settings → Keyboard → Input Sources**, click **+**, select **善解輸入法** under **Traditional Chinese**, and click **Add**.

**Manual** (current user account only): Download `bopomola-<version>-macos.zip` (`bopomola-<version>.zip` for v1.0.0, `shanjie-<version>.zip` for v0.9.1 and earlier) from Releases, unzip it in Finder, and run `scripts/install-ime.sh <path to extracted 善解輸入法.app>` from the repository root.

After installing, select **善解輸入法** from the menu bar input menu and open **善解設定…** (Settings) from the same menu. Built-in Sparkle updates are available under **Settings → About** and the input menu; when enabled, BopoMola checks GitHub at most once per day and verifies the EdDSA signature before installing.

### Windows

Supports **Windows 10 22H2** and **Windows 11** (64-bit, **x64** and **ARM64**). Installation requires administrator privileges and installs BopoMola for all users on the machine. **Systems with UAC disabled are not supported.**

> **Unsigned installer notice:** The Windows installers are currently **unsigned**. Windows SmartScreen will block execution—click **"More info" → "Run anyway"**—and the UAC prompt will show **"Unknown publisher"**. Check the `.sha256` file on the release page before installing (`Get-FileHash .\<installer-file> -Algorithm SHA256` in PowerShell).

- **x64**: Download `bopomola-<version>-x64-setup.exe` from [GitHub Releases](https://github.com/Nanako0129/BopoMola/releases/latest) and run it. For bulk deployment, use `bopomola-<version>-x64.msi` with `msiexec /i bopomola-<version>-x64.msi /qn`.
- **ARM64**: Download `bopomola-<version>-arm64-setup.exe` from the same page and run it. For bulk deployment, use `bopomola-<version>-arm64.msi` with `msiexec /i bopomola-<version>-arm64.msi /qn`. On an ARM64 PC use the `arm64` files: the x64 installer shows a notice on ARM64 and exits.
- **Using & updating**: Press `Win + Space` to select **善解輸入法 (BopoMola)**. Left-click the taskbar **解 / 英** icon to toggle Chinese/English, right-click for quick switches and settings, or open **善解輸入法設定** from the Start menu. Updating on Windows is manual by running a newer installer; settings and selection memory are preserved. Full Windows guide: [bopomola.dev/install#windows](https://bopomola.dev/install#windows).

---

## Official Distribution Channels

Official builds are distributed only through:

- This GitHub repository's [Releases](https://github.com/Nanako0129/BopoMola/releases/latest)
- Homebrew cask `nanako0129/tap/bopomola`
- [bopomola.dev](https://bopomola.dev)

---

## Open-Source Projects Adopting BopoMola

BopoMola's lexicon and models are open for other Bopomofo input methods to reuse. These projects are maintained independently by their respective authors:

| Project | Description |
|---|---|
| [FeatherKey (輕羽注音)](https://github.com/tavricccc/featherkey) | Windows Bopomofo IME built on BopoMola's input core, lexicon, and models; please report issues in that repository |
| [vChewing (唯音輸入法)](https://github.com/vChewing/vChewing-macOS) | Can load dictionaries converted from BopoMola's lexicon and models (see below) |

## For vChewing Users

vChewing can load [`vchewing-dict-2`](https://github.com/Nanako0129/BopoMola/releases/tag/vchewing-dict-2), a dictionary exported from BopoMola's lexicon and models using vChewing's 5.1.0 third-party build specification (its Traditional column preserves BopoMola's own orthography without `ChtOrthographySpec.md` adjustments; see the Release notes). It supports both Traditional and Simplified modes and requires vChewing 5.1.2+ (5.1.3 recommended; 5.1.1 is only recommended on Apple Silicon Macs, and the earlier Traditional-only `vchewing-dict-1` has been retired). Background on the collaboration and loading instructions are documented in [issue #143](https://github.com/Nanako0129/BopoMola/issues/143).

---

## Documentation, Licensing & Contributing

| Topic | Links & Paths |
|---|---|
| Website & Online Try | [bopomola.dev](https://bopomola.dev) (overview, installation, user guide, FAQ) and [bopomola.dev/try](https://bopomola.dev/try) |
| Architecture, Models & Benchmarks | [bopomola.dev/how](https://bopomola.dev/how) and [bopomola.dev/benchmark](https://bopomola.dev/benchmark) |
| Release History & Known Issues | [bopomola.dev/updates](https://bopomola.dev/updates) and [`docs/releases/`](docs/releases/) |
| Specifications & Contributing | [`docs/spec/`](docs/spec/) and [`CONTRIBUTING.md`](CONTRIBUTING.md) (development setup and reporting misselected characters) |
| Licenses | Code: Apache-2.0 ([`LICENSE`](LICENSE)); bundled Sparkle updater (macOS): MIT ([`LICENSES/Sparkle-MIT.txt`](LICENSES/Sparkle-MIT.txt), including third-party notices); lexicon and model data sources: [`LICENSES/data.md`](LICENSES/data.md) and [bopomola.dev/licenses](https://bopomola.dev/licenses) |

---

## Sponsor

BopoMola is an independent, free open-source project developed in spare time. Sponsorship helps cover cloud compute for model training, testing and release infrastructure, and ongoing work on selection accuracy.

[![Support BopoMola on Patreon](https://img.shields.io/badge/Support_on_Patreon-FF424D?style=for-the-badge&logo=patreon&logoColor=white)](https://www.patreon.com/cw/Nanako0129/membership)
