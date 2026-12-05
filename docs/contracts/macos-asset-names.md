# MACOS-ASSET-NAMES 契約：Mac 版 Release 檔名標出平台

> 基準：`origin/main` `11c09b719325b61ba6641ad82df5715b39e0454a`（v1.0.0 發佈之後）。
> 級別：程式（改到 `release.yml`、建置腳本、Swift 安裝程式）。

## 1. 要做到什麼

v1.0.0 的 Release 同時放 Mac 與 Windows 的檔。Windows 的檔名寫出平台與架構（`bopomola-1.0.0-x64-setup.exe`、`bopomola-1.0.0-x64.msi`、`bopomola-1.0.0-arm64.msi`），Mac 的兩個 zip 沒有寫平台，一般使用者在 Release 頁看不出哪一個是 Mac 版。

從下一個版本起，Mac 的兩個檔改名：

| 用途 | 現在 | 改成 |
|---|---|---|
| 輸入法本體（Sparkle 更新、Homebrew cask、也內嵌在安裝程式裡） | `bopomola-<V>.zip` | `bopomola-<V>-macos.zip` |
| 安裝程式（手動下載用） | `bopomola-installer-<V>.zip` | `bopomola-<V>-macos-installer.zip` |

`<V>` 是版本號（不含 `v`），平台字放在版本號後面，與 Windows 的 `bopomola-<V>-x64-setup.exe` 同一個順序。

## 2. 要改的地方

名稱只在下面這些地方寫死；其他地方沿用變數，跟著改。

1. `.github/workflows/release.yml`：`ZIP`、`IZIP` 兩個變數的兩處定義（建置 job 與發佈 job），以及說明檔名的註解。內嵌 `Resources/$ZIP`、appcast enclosure 的核對、建立 Release 的上傳清單、cask 的 sha256 都用這兩個變數，不另改。
2. `Makefile`：建 zip 與安裝程式的目標（目前第 130–136、159 行一帶）。
3. `scripts/build-installer.sh`：檢查輸入 zip 名稱、複製進 `Resources/` 的檔名與結尾訊息。
4. `scripts/check-installer.sh`：預設的 zip 路徑、`Resources/` 裡唯一 zip 的名稱檢查與逐位元組比對。
5. `scripts/build-app.sh`：說明檔名的註解。
6. `packaging/Casks/bopomola.rb`：`url` 的檔名。
7. `macos/Sources/ShanjieInstall/InstallerPlan.swift`：`bundledZipBaseName(version:)` 回傳 `"bopomola-\(version)-macos"`；`macos/Sources/ShanjieInstaller/main.swift` 的說明註解。
8. `macos/Tests/ShanjieInstallTests/InstallerPlanTests.swift`：對應的期望值。
9. 文件：`README.md`、`docs/spec/install-and-update.md`、`docs/spec/release-and-ci.md`、`docs/spec/macos-shell.md`、`docs/releases/README.md`、`site/index.html` 與 `site/install.html`（「下載 `bopomola-installer` 開頭的 zip」改成新名字的寫法，保留「v0.9.1 及以前為 `shanjie-installer`」並補上 v1.0.0 為 `bopomola-installer`）。

實作者用下面這行列出全部出現處，逐一判斷（2026-12-06 在基準 commit 上跑過，命中 26 個檔）：

```
git grep -nP 'bopomola-installer|bopomola-(\$|<|&lt;|\{|#\{|\\\(|[0-9])' -- ':!eval/holdout' ':!docs/releases/v*.md' ':!appcast.xml'
```

命中裡屬於 Windows 的（`.msi`、`setup.exe`、`windows/`、`scripts/windows/`、`ci.yml` 的 MSI 與 setup 步驟、`docs/spec/windows-tip.md`、`docs/windows/`、`site/updates.html` 的 Windows 安裝檔）不改；已發佈版本的發版說明（`docs/releases/v*.md`）不改。

## 3. 不改的東西

- `appcast.xml` 裡已發佈版本的 enclosure（舊的 `shanjie-*`、`bopomola-<V>.zip` 網址）一律不動：已安裝的舊版靠它們更新到這些版本之前。
- 已發佈的 Release 不改名、不重傳。
- 對已發佈的 tag 重跑 `publish` 會因檔名不同而失敗，這是預期的，不加相容處理。
- Windows 的檔名不變。
- 核心、模型、詞庫、按鍵行為不變。

## 4. 怎麼看到它有效

1. `make test-swift` 通過（含 `InstallerPlanTests` 的新期望值）。
2. 本機 `make` 建出 `build/bopomola-<V>-macos.zip` 與安裝程式，`scripts/check-installer.sh` 通過：`Resources/` 裡只有一個 zip、名稱是 `bopomola-<V>-macos.zip`、和外面那個逐位元組相同。
3. 在 main 上的 release 乾跑（`gh workflow run release.yml --ref main`，合併後由 main 執行）產出 `bopomola-0.0.0-macos.zip` 與 `bopomola-0.0.0-macos-installer.zip`，沒有舊名字的檔。
4. 乾淨的 tart VM 裡，乾跑產出的 `bopomola-0.0.0-macos-installer.zip` 內的 `安裝善解輸入法.app` 走完複製安裝步驟（`.install`／`.copyToSystem`），找到並解開 `Contents/Resources/bopomola-0.0.0-macos.zip`，輸入法裝好能打字。
5. 下一次正式發版時：Release 頁上的 Mac 檔名是新名字；appcast 新項目的 enclosure 指向 `bopomola-<V>-macos.zip` 且下載得到；Homebrew cask 的 `url` 指到同一個檔、`brew fetch` 雜湊相符；從上一版用 Sparkle 更新成功。這一條在發版當下驗，不擋合併。

## 5. 驗收

第 4 節第 1–2 條在 PR 上由實作者跑過並附輸出；第 3–4 條在合併後、下一次推 tag 之前由 main 做完並記在發版紀錄；第 5 條隨下一次發版。合併關卡照程式級：兩個 fresh verifier（程式審查、結果驗收）沒有未處置問題、CI 全綠。

## 6. 停止條件

- 第 2 節的 grep 找到清單以外、會被使用者或外部程式讀到的寫死檔名（例如別的 repo、Homebrew tap 的自動化）：先列出來再決定，不自行擴大範圍。
- `check-installer.sh` 或安裝程式在新名字下找不到內嵌 zip：停下查原因，不改回舊名字了事。
- 乾跑或 VM 驗收失敗：不推 tag。

## 7. 範圍外

- Homebrew tap 儲存庫（`Nanako0129/homebrew-tap`）裡既有的 cask 檔：由下一次發版的 `publish` job 照新模板寫入，不手動改。
- 發版機器上（不進版控）的驗收腳本裡寫死的乾跑檔名：由 main 另外更新，不在這個 PR。
- Release 頁的說明表格（哪個檔給哪個平台）：已在 v1.0.0 的發版說明加過，這一片不改寫法。
