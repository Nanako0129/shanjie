<p align="center"><b>繁體中文</b> · <a href="README.en.md">English</a></p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/banner-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="docs/images/banner-light.png">
    <img src="docs/images/banner-light.png" alt="善解輸入法（BopoMola）— 打完一整句，不用回頭改同音字" width="840">
  </picture>
</p>

<h1 align="center">善解輸入法（BopoMola）</h1>

<p align="center">
  <strong>以「選字正確」為第一優先的開源注音輸入法：每按一鍵在本機整句解碼，停頓時以小模型重排前 8 名。</strong>
</p>

<p align="center">
  <a href="https://github.com/Nanako0129/BopoMola/releases/latest"><img src="https://img.shields.io/github/v/release/Nanako0129/BopoMola?style=flat-square&color=B83B28" alt="GitHub Release"></a>
  <img src="https://img.shields.io/badge/macOS-26%2B%20Apple%20Silicon-111111?style=flat-square&logo=apple" alt="macOS 26+ Apple Silicon">
  <img src="https://img.shields.io/badge/Windows-10%2022H2%20%2F%2011%20x64%20%26%20ARM64-0078D4?style=flat-square" alt="Windows 10/11 x64 & ARM64">
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-Apache--2.0-blue?style=flat-square" alt="License Apache-2.0"></a>
  <a href="https://bopomola.dev/try"><img src="https://img.shields.io/badge/線上試打-bopomola.dev%2Ftry-2E6F95?style=flat-square" alt="線上試打 bopomola.dev/try"></a>
</p>

<p align="center">
  <a href="#實機打字對照">實機打字對照</a> ·
  <a href="#本機選字流程">本機選字流程</a> ·
  <a href="#功能一覽">功能一覽</a> ·
  <a href="#安裝">安裝</a> ·
  <a href="#採用善解的開源專案">開源採用</a> ·
  <a href="#給唯音輸入法使用者">唯音辭典</a> ·
  <a href="#文件與授權">文件與授權</a> ·
  <a href="#贊助">贊助</a>
</p>

**善解輸入法（BopoMola）**（原名 `shanjie`）支援 macOS 26（Tahoe）以上（Apple 晶片）與 Windows 10 22H2／Windows 11（x64、ARM64），所有解碼、預測與選字記憶都在本機完成，除了檢查更新之外不連網。在 MacBook Air M1 實測 v1.0.0，每鍵 p95 處理時間為 `3.83 ms`，引擎記憶體 RSS 為聊天 `380 MB`／書面 `376 MB`，開發集 `dev302` 整句正確率為聊天 `95.0%`／書面 `95.7%`；詳細方法與完整數據見 https://bopomola.dev/how 與 https://bopomola.dev/benchmark 。

---

## 實機打字對照

<table>
  <tr>
    <td align="center" width="50%"><img src="docs/images/demo-github.gif" alt="macOS 實機錄影對照：蘋果內建注音與善解輸入法輸入「我 push 到 GitHub 了」" width="400"><br><sub><b>中英混打與大小寫</b> — 「我 push 到 GitHub 了」</sub></td>
    <td align="center" width="50%"><img src="docs/images/demo-pr.gif" alt="macOS 實機錄影對照：蘋果內建注音與善解輸入法輸入「幫我 review 這個 PR」" width="400"><br><sub><b>工作對話英文穿插</b> — 「幫我 review 這個 PR」</sub></td>
  </tr>
  <tr>
    <td align="center" width="50%"><img src="docs/images/demo-bug.gif" alt="macOS 實機錄影對照：蘋果內建注音與善解輸入法輸入「這個 bug 明天再修」" width="400"><br><sub><b>同音辨義與英文銜接</b> — 「這個 bug 明天再修」</sub></td>
    <td align="center" width="50%"><img src="docs/images/demo-anime.gif" alt="macOS 實機錄影對照：蘋果內建注音與善解輸入法輸入「三角初華好溫柔」" width="400"><br><sub><b>動漫與遊戲詞包</b> — 「三角初華好溫柔」</sub></td>
  </tr>
</table>

以上四段為無剪輯的 macOS 虛擬機實機錄影（錄製版本：善解 v0.9.1），將完全相同的按鍵序列同時送進蘋果內建注音與善解輸入法進行對照。

### Windows 11 實機輸入畫面

<p align="center">
  <img src="docs/images/demo-win11.gif" alt="Windows 11 記事本中以善解輸入法進行原生 TSF 組字與候選選字的實機畫面" width="720">
</p>

Windows 版與 Mac 版共用同一套核心引擎、語言模型與詞包，在記事本等原生程式中使用 Windows TSF 組字列與直排／橫排候選窗。

---

## 本機選字流程

```mermaid
flowchart LR
    KEY["按鍵輸入
組字與讀音"] --> DEC["N-gram 與詞庫
即時整句解碼"]
    DEC -->|"停頓或送出前"| SR["會意小模型
看游標前文重排前 8 名"]
    SR --> MEM[("改選記憶
僅存本機沙盒")]
```

每一次按鍵都會依詞庫、詞頻搭配與讀音機率在本機重算整句候選；打完略作停頓或送出前，約 3,057 萬參數的小型字元模型「會意」（`SJ-SR-10-31M`）在背景讀取游標前最多 62 個字元，從既有的前 8 名候選中重排更通順的一句。你在候選窗改選的字只依前文記在本機沙盒資料夾，密碼欄與安全輸入時自動停讀前文與停學。

---

## 功能一覽

| 項目 | 說明 |
|---|---|
| 整句解碼與語意重排 | 內附 7 個本機模型：每鍵依詞庫與 6 張統計模型表即時解碼，停頓時由「會意」看前文重排前 8 名；提供聊天／書面設定並可依 App 自動切換 |
| 中英數混打與自動補空格 | 組字區內直接混打英文與數字並一起送出；macOS 支援單按 Shift（可選左／右／雙側）暫切英文，並可開啟中英文自動補空格 |
| 台灣詞庫與五大主題詞包 | 內建台灣常用詞庫與 8,516 個常見專有名詞（車站、醫院、公司、商場、地名等），並附動漫與遊戲、資訊與 AI、經典台詞、美妝與保養、迷因與實況用語詞包 |
| 容錯與省略韻母 | 支援三聲變調、口語讀音與輕聲容錯；可開啟四組模糊音、標準排列鄰鍵打錯、單一注音打錯，以及僅打聲母或無聲調的預測列「可省略韻母」 |
| 標點排列與半形符號 | 支援標準與倚天鍵盤，提供「macOS 注音」與「小麥注音」標點排列，並可自訂常用符號直接輸出半形並留在組字區 |
| 本機隱私與雙平台架構 | 解碼、預測與選字記憶皆在本機完成，密碼欄不學不讀；macOS 與 Windows 共用同一核心引擎 |

---

## 安裝

### macOS

Mac 版需要 macOS 26（Tahoe）以上、Apple 晶片，下面三種方式擇一，不要混用；完整步驟、更新、換安裝方式與解除安裝見 https://bopomola.dev/install 。

**安裝程式**（推薦）：從 [Releases 的 Latest](https://github.com/Nanako0129/BopoMola/releases/latest) 下載 `bopomola-<版本>-macos-installer.zip`（v1.0.0 為 `bopomola-installer-<版本>.zip`，v0.9.1 及以前為 `shanjie-installer-<版本>.zip`），解壓後點兩下「安裝善解輸入法」。歡迎頁可選「這台 Mac」（每個帳號都能用，有程式開著安全輸入時照常能用，安裝與更新各要一次管理員密碼）或「只有我的帳號」（不需要密碼）。

**Homebrew**（只裝在你的帳號）：

```bash
brew install --cask nanako0129/tap/bopomola
"$HOME/Library/Input Methods/善解輸入法.app/Contents/MacOS/shanjie" install
```

第二行在系統還不認得善解時註冊並啟用輸入方式；結束碼是 3 時，到「系統設定 → 鍵盤 → 輸入方式」按「+」，選「繁體中文」裡的「善解輸入法」，按「加入」。

**手動安裝**（只裝在你的帳號）：從 Releases 下載 `bopomola-<版本>-macos.zip`（v1.0.0 為 `bopomola-<版本>.zip`，v0.9.1 及以前為 `shanjie-<版本>.zip`），用 Finder 解壓，在這個 repo 的根目錄執行 `scripts/install-ime.sh <解壓出來的 善解輸入法.app 路徑>`。

裝好後在選單列的輸入法選單選「善解輸入法」；選單裡的「善解設定…」打開設定視窗。v0.4.7 起可以在設定的「關於」頁直接檢查並更新。

### Windows

支援 Windows 10 22H2 與 Windows 11（64 位元，x64 與 ARM64）。

> **注意：** 本版安裝檔未簽章，執行時 SmartScreen 攔下請按「其他資訊」→「仍要執行」，UAC 視窗發行者會顯示「未知」，確認是你剛開的安裝檔後按「是」；關掉 UAC 的電腦不能用。

**x64**：從 [Releases 的 Latest](https://github.com/Nanako0129/BopoMola/releases/latest) 下載 `bopomola-<版本>-x64-setup.exe`（大量部署用同頁的 `bopomola-<版本>-x64.msi`，以系統管理員執行 `msiexec /i … /qn`）。

**ARM64**：從同一頁下載 `bopomola-<版本>-arm64-setup.exe`（大量部署用同頁的 `bopomola-<版本>-arm64.msi`，以系統管理員執行 `msiexec /i … /qn`）。ARM64 的電腦請用 `arm64` 的檔；x64 的安裝程式在 ARM64 上會提示改用 `arm64` 的並結束。

下載後可核對同頁的 `.sha256`；裝好後按 `Win`＋空白鍵選「善解輸入法」，工作列會顯示「解／英」圖示可切換中英或按右鍵開啟設定。完整步驟見 https://bopomola.dev/install#windows 。

**官方版本只從這裡發佈**：這個 repo 的 Releases、Homebrew 的 `nanako0129/tap/bopomola` 與 https://bopomola.dev 。

---

## 採用善解的開源專案

善解希望讓開源注音輸入法的選字更正確，詞庫與模型歡迎其他專案採用。下面這些開源專案用了或可以載入善解的詞庫與模型，各自由原作者維護：

| 專案 | 說明 |
|---|---|
| [輕羽注音](https://github.com/tavricccc/featherkey) | Windows 注音輸入法，輸入核心、詞庫與模型來自善解；使用上的問題請回報到該專案 |
| [唯音輸入法（vChewing）](https://github.com/vChewing/vChewing-macOS) | 可以載入從善解詞庫與模型轉出的辭典，見下一節 |

---

## 給唯音輸入法使用者

唯音輸入法（vChewing）可以用一份從善解的詞庫與模型轉出來的辭典：[`vchewing-dict-2`](https://github.com/Nanako0129/BopoMola/releases/tag/vchewing-dict-2)，依唯音 5.1.0 的第三方建置規範建出（繁體欄照善解詞庫本身的用字，沒有依唯音的 `ChtOrthographySpec.md` 再整理，見 Release 說明），繁體、簡體模式都能用，需要唯音 5.1.2 以上、建議 5.1.3（5.1.1 只建議 Apple Silicon 的 Mac，見 Release 說明；第一版 `vchewing-dict-1` 只有繁體欄，已撤下）。兩個專案合作的經過與唯音那邊的載入方式見 [issue #143](https://github.com/Nanako0129/BopoMola/issues/143)。

---

## 文件與授權

| 項目 | 說明與位置 |
|---|---|
| 官方網站與線上試打 | https://bopomola.dev （介紹、安裝、使用說明、常見問題）與 https://bopomola.dev/try |
| 選字原理與實測數字 | https://bopomola.dev/how 與 https://bopomola.dev/benchmark |
| 版本變化與發佈說明 | https://bopomola.dev/updates （每版變化、已合併改動與已知問題）與 [`docs/releases/`](docs/releases/) |
| 行為規格與開發參與 | [`docs/spec/`](docs/spec/) 與 [`CONTRIBUTING.md`](CONTRIBUTING.md)（參與開發、回報選錯的字） |
| 程式與資料授權 | 程式碼為 Apache-2.0（[`LICENSE`](LICENSE)）；App 內含的 Sparkle 為 MIT（[`LICENSES/Sparkle-MIT.txt`](LICENSES/Sparkle-MIT.txt)，含它附帶的第三方授權）；資料見 [`LICENSES/data.md`](LICENSES/data.md) 與 https://bopomola.dev/licenses |

---

## 贊助

善解是一個人利用空閒時間開發、免費開源的專案。贊助會用在模型訓練的雲端運算、測試與發版的基礎設施，以及持續改進選字的時間。如果善解對你有幫助，可以在 Patreon 支持它的開發。

[![在 Patreon 支持善解](https://img.shields.io/badge/Support_on_Patreon-FF424D?style=for-the-badge&logo=patreon&logoColor=white)](https://www.patreon.com/cw/Nanako0129/membership)
