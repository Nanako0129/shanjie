# WIN-FIX-D 契約：候選窗與預測列左緣對齊目前字／詞段

> 候選窗（含打字時自動出現的被動預測列與按 `↓`／`Tab` 開啟的選字窗）的左緣必須跟隨目前這組候選所屬的字／詞段（`active_span_utf16_*` 起點），不再固定釘死在整段組字的起點；原本的放不下翻轉上方與螢幕工作區左右往內推維持不變。

## 目錄

- [1. 意圖與要做到什麼](#1-意圖與要做到什麼)
- [2. 微軟注音同機同 App 實測對照表](#2-微軟注音同機同-app-實測對照表)
- [3. 子範圍 `GetTextExt` 選取策略與回退鏈](#3-子範圍-gettextext-選取策略與回退鏈)
- [4. 模組改動與規格同步](#4-模組改動與規格同步)
- [5. 怎麼看到它有效](#5-怎麼看到它有效)
- [6. 驗收條件](#6-驗收條件)
- [7. 停止條件、回退與風險邊界](#7-停止條件回退與風險邊界)
- [8. 範圍與範圍外](#8-範圍與範圍外)

---

## 1. 意圖與要做到什麼

在既有版本（基準 `origin/main` `a4d173ed`）中，`windows/tip/src/cand.rs` 的 `capture()` 直接對整段組字 `composition.GetRange()` 呼叫 `ITfContextView::GetTextExt`，再由 `candlayout::place()` 以該矩形的左下角擺放視窗。因此，使用者連續輸入一句較長的組字（例如「他在家裡在ㄗㄞˋ」或「她ㄏㄣ」）時，被動預測列與候選窗左緣始終停在組字第一個字下方，視覺焦點與正在輸入或選字的位置脫節。

`WIN-FIX-D` 將錨點矩形改為取**目前候選所屬詞段起點字元**的子範圍 `GetTextExt`：
1. 打字時自動出現被動預測列（含未完成注音如「她ㄏㄣ」、剛解出的目前詞段、或中英混打英文段）時，視窗左緣跟著目前字／詞段往右移動。
2. 句中按 `←`／`→` 移動游標再按 `↓` 開啟候選窗時，視窗左緣對齊目前這組候選實際對應的那個字／詞段起點（與微軟注音一致）。
3. 視窗放不下下方時改放上方、超出螢幕工作區右緣／左緣時往內推（允許超出編輯器視窗右框但嚴格夾在螢幕工作區內）之既有 `candlayout::place()` 行為完全保留。

---

## 2. 微軟注音同機同 App 實測對照表

量測環境：Windows 11 25H2（zh-TW，`clean-base`，1920×1080，96 DPI／100%，工作區 `SPI_GETWORKAREA = [0, 0, 1920, 1032]`），微軟注音完全預設設定，新版記事本（Per-Monitor V2 座標）；記事本預設字體每全形中文字寬精確為 **16 px**，微軟注音直排候選窗寬 **142 px**。

| 情境 | 測試輸入與操作 | 記事本視窗 X 範圍 | 組字起點 `text_x0` | 目標字索引與左緣 X | 微軟注音實測窗 `pop_l..pop_r` | `pop_l - 目標字左緣` | 觀察結論 |
|---|---|---|---|---|---|---|---|
| 情境 1a：打字進行中（未按 `↓`） | `他很喜歡`（未完成組字）與 `他ㄏㄣ`（未完成注音），以及 `他` + `Enter` | `[104, 1544]` | `128` | — | 無彈窗（預設不開聯想／預測列） | — | 預設微軟注音打字中不自動開窗；善解於此顯示被動預測列，採與情境 1b／2 相同規則：對齊 `active_span` 起點字元（例如 `他ㄏㄣ` 對齊 `ㄏ`、`他很喜歡` 對齊目前詞段起點） |
| 情境 1b：打字至句尾按 `↓` | `他很喜歡` + `↓`（候選為第 4 字「歡」，索引 3） | `[104, 1544]` | `128` | `歡`（idx 3）：`128 + 3×16 = 176` | `176..317`（寬 142） | **`0 px`** | 左緣精確對齊目前候選所屬字「歡」，非組字起點 `128` 亦非游標右側 `192` |
| 情境 2a：句中移游標 `←×3` + `↓` | `他很喜歡` + `←×3` + `↓`（候選為第 2 字「很」，索引 1） | `[104, 1544]` | `128` | `很`（idx 1）：`128 + 1×16 = 144` | `144..285`（寬 142） | **`0 px`** | 左緣精確對齊「很」 |
| 情境 2b：句中移游標 `←×2` + `↓` | `他很喜歡` + `←×2` + `↓`（候選為「喜歡／喜」，起點第 3 字索引 2） | `[104, 1544]` | `128` | `喜`（idx 2）：`128 + 2×16 = 160` | `160..301`（寬 142） | **`0 px`** | 多字詞候選「喜歡」左緣精確對齊詞段起點「喜」 |
| 情境 2c：句中移游標 `←×1` + `↓` | `他很喜歡` + `←×1` + `↓`（候選為第 4 字「歡」，索引 3） | `[104, 1544]` | `128` | `歡`（idx 3）：`128 + 3×16 = 176` | `176..317`（寬 142） | **`0 px`** | 左緣精確對齊「歡」 |
| 情境 2d：左右來回 `←×3 →` + `↓` | `他很喜歡` + `←×3 →` + `↓`（回索引 2「喜」） | `[104, 1544]` | `128` | `喜`（idx 2）：`160` | `160..301`（寬 142） | **`0 px`** | 與 2b 逐像素一致 |
| 情境 3a：28 字長組字逼近**記事本右框**（距螢幕右緣尚遠） | `他很喜歡` ×7（28 字未斷行、低於微軟注音 31 音節上限）+ `↓`（第 28 字「歡」，索引 27） | `[40, 560]`（寬 520） | `64` | `歡`（idx 27）：`64 + 27×16 = 496` | `496..637`（寬 142） | **`0 px`** | 左緣精確對齊第 28 字「歡」，**直接超出記事本右框 `560` 達 77 px**，僅受螢幕工作區夾限、不夾於 App 視窗邊框 |
| 情境 3b：28 字長組字逼近**螢幕工作區右緣** | 同 3a，記事本貼齊螢幕工作區右緣（右邊框 = `1920`）+ `↓` | `[1400, 1920]`（寬 520） | `1424` | `歡`（idx 27）：`1424 + 27×16 = 1856`（未夾限右緣 `1997 > 1920`） | `1769..1910`（寬 142，距工作區右緣 9 px） | 往左推 `87 px` | 超出螢幕工作區右緣時整窗往左推回 `work.right` 內，維持全窗可見不截斷 |

> **說明（核心游標方向差異）：** 善解核心在句中移游標後按 `↓` 時，候選清單對應**游標前**的字／詞（僅於 `cursor == 0` 時對應游標後第 1 詞），且核心透過 `Out.active_span_utf16_start`／`active_span_utf16_len` 精確回報該組候選實際替換的 UTF-16 範圍（亦即組字底線 `DISPLAY_ATTR_ACTIVE` 所標示的詞段）。因此對齊 `active_span` 起點即可在打字中與句中選字時都精確對齊「目前這組候選所屬的那個字／詞段」。

---

## 3. 子範圍 `GetTextExt` 選取策略與回退鏈

```mermaid
flowchart TD
    A["Out 抵達 cand::capture()"] --> B["candlayout::anchor_span(out) 計算 UTF-16 單字元錨點子範圍"]
    B -->|"active_span 有效 (len > 0 且不越界)"| C["取 active_span 起點之首個 Unicode scalar (1 或 2 UTF-16 units)"]
    B -->|"否則 english_run 有效"| D["取 english_run 起點之首個 scalar"]
    B -->|"否則 preedit 非空"| E["取 cursor_utf16 前一個 scalar（若 cursor == 0 取第 0 個 scalar）"]
    B -->|"preedit 空"| F["None -> 直接用整段 range"]
    C & D & E --> G["doc::sub_range(ec, &range, start, len) 透過 Clone + Collapse(START) + ShiftEnd + ShiftStart"]
    G -->|"成功且非空"| H["view.GetTextExt(ec, &sub, &mut r, &mut clipped)"]
    H -->|"S_OK 且 r.bottom > r.top"| I["採用 r 作為錨點矩形"]
    G -->|"失敗或為空"| J["回退 view.GetTextExt(ec, &range, &mut r, &mut clipped)"]
    H -->|"失敗 (如 TF_E_NOLAYOUT) 或退化矩形 (r.bottom <= r.top)"| J
    F --> J
    I & J --> K["candlayout::place(anchor, w, h, work) 維持既有下方／上方翻轉與工作區左右夾限"]
```

### 3.1 為什麼取 `active_span` 起點之「首個 Unicode scalar」而非整段 `active_span`

| 考量點 | 取整段 `active_span` 的風險 | 取 `active_span` 首個 scalar（1 或 2 UTF-16 units）的優點 |
|---|---|---|
| 單行顯示（一般情境 1、2、3） | `left`/`top`/`bottom` 與首個字元相同 | 與微軟注音實測完全一致（`0 px` 誤差），且自動覆蓋 1 字與多字詞候選 |
| 長組字在窄視窗換行（多字詞跨行斷開） | 2 字詞若「喜」在行尾、「歡」在行首，`GetTextExt` 回傳跨兩行的聯合外框，其 `left` 會跳回下一行最左側 | 首個 scalar 永不跨行，`GetTextExt` 必回傳該詞段首字精確矩形，絕不跳回行首 |
| 代理對（Surrogate Pair，如擴展 B 區漢字／emoji） | 若盲目只切 `1` 個 UTF-16 code unit 會劈開高／低代理對，造成部分宿主 `GetTextExt` 失敗 | 依 `out.preedit` UTF-16 陣列偵測高代理（`0xD800..=0xDBFF`）後接低代理（`0xDC00..=0xDFFF`），完整取 2 個 UTF-16 code units，絕不劈開代理對 |
| `active_span` 為空或宿主不支援子範圍 `GetTextExt` | 若無回退會導致候選窗不顯示或畫在 `(0, 0)` | 依序回退 `english_run` → 游標前／首字元 → 整段 `composition.GetRange()`；若子範圍 `GetTextExt` 失敗或回退化矩形（`bottom <= top`），無縫退回整段 `range` `GetTextExt` |

> **備註（`capture_hint` 英文斷開提示）：** `cand::capture_hint()`（「空白：英文斷開」）現行簽章未傳 `Out`（僅於英文段出現），若改用 `english_run_utf16_start` 亦受惠，但本片以維護者回報之候選窗與被動預測列（`cand::capture()`）為核心；若實作時不增耦合可一併保持 `capture_hint()` 單純或選擇性對齊，以不擴張不必要風險為原則（非本片必要範圍）。

---

## 4. 模組改動與規格同步

| 模組 | 變更項目 | 測試與安全不變量 |
|---|---|---|
| `windows/tip/src/candlayout.rs` | 新增純函式 `pub fn anchor_span(out: &shanjie_win_proto::Out) -> Option<(u32, u32)>`（依序：`active_span_utf16` 首 scalar → `english_run_utf16` 首 scalar → `cursor_utf16` 前一 scalar 或首 scalar，完整處理代理對、越界夾限與空 `preedit`）；新增 `pub fn rect_usable(left: i32, top: i32, right: i32, bottom: i32) -> bool`（`bottom > top`）供 `cand.rs` 判定退化矩形 | 純整數無 Windows 相依，於 macOS／Linux／Windows 皆編譯與單元測試；既有 `place()` 飽和算術、上下翻轉與 `work` 左右夾限不變，補齊針對錨點在長句尾端靠近視窗／工作區右緣與左緣之 `place()` 單元測試 |
| `windows/tip/src/doc.rs` | 將 `apply_attrs` 內既有 `range.Clone() -> Collapse(TF_ANCHOR_START) -> ShiftEnd -> ShiftStart -> !IsEmpty` 抽出共用內部輔助 `pub(crate) unsafe fn sub_range(ec: u32, range: &ITfRange, start: u32, len: u32) -> Option<ITfRange>`，由 `apply_attrs` 與 `cand::capture` 共用 | 嚴守 `len > 0`、`i32::try_from` 飽和轉換與 `!IsEmpty`，零 COM 參考洩漏；不變動既有 `DISPLAY_ATTR_ACTIVE` 邏輯 |
| `windows/tip/src/cand.rs` | `capture()` 中在 `view.GetTextExt` 處改為：若 `candlayout::anchor_span(out)` 回傳 `Some((start, len))` 且 `doc::sub_range(ec, &range, start, len)` 成功，優先對 `&sub` 呼叫 `view.GetTextExt(ec, &sub, &mut r, &mut clipped)`；僅當成功且 `candlayout::rect_usable(r.left, r.top, r.right, r.bottom)` 時採用，否則無縫回退對整段 `&range` 呼叫 `view.GetTextExt` | 既有 `privacy_gate`（5 種密碼／PIN `InputScope`、`ES_PASSWORD`）、`BrowserFirstSyllable`、UILess `BeginUIElement`、R2 候選字清零與事件 68 計時記錄（`EV_CAND_POS` 繼續記錄實際錨點矩形與最終視窗 `(x, y)`）全部維持不變 |
| `docs/spec/windows-tip.md` | 同步更新 §3.7（`cand::capture` 以子範圍 `GetTextExt` 取目前候選所屬詞段起點矩形並具回退）與 §3.15「主題與位置」／事件 68（明確寫出左緣對齊目前候選所屬詞段起點、回退至游標字元／整段組字範圍，以及維持既有下方／上方翻轉與工作區左右往內推；更新事件 68 說明為錨點矩形） | 確認全檔 §3.7、§3.14、§3.15、§4.3 敘述一致，無殘留「對齊整段組字起點」或互相矛盾的說法 |

---

## 5. 怎麼看到它有效

由開發者與獨立 `pilotfish-verifier` 在 188 的 Win11（與 Win10）VM 記事本中實打並輸出**微軟注音 vs 善解 1:1 並排對照截圖**與像素量測表，直接用肉眼與像素座標驗證三種情境：
1. **情境 1（打字中自動出現的被動預測列）**：打「他在家裡在ㄗㄞˋ」與「她ㄏㄣ」時，善解直排／橫排清單左緣跟隨目前詞段／未完成注音右移，不再停在行首「他／她」。
2. **情境 2（句中移游標後按 `↓`）**：打「他很喜歡」後用 `←`／`→` 移動游標再按 `↓`，善解候選窗左緣對齊該組候選實際對應的字／詞段起點（與微軟注音同機同 App 並排對照）。
3. **情境 3（長組字逼近視窗右緣與螢幕工作區右緣）**：28 字長組字在 520 px 寬記事本中逼近視窗右緣時，善解候選窗左緣對齊尾端目標字並允許超出記事本右框；記事本貼齊螢幕工作區右緣時，善解候選窗往左推回工作區內不裁切。

---

## 6. 驗收條件

| 編號 | 驗收項目 | 通過標準 | 驗證方式 |
|---|---|---|---|
| AC-1 | `candlayout` 單元測試（Mac／188／CI） | 新增並通過單元測試涵蓋：(1) `anchor_span` 對 `active_span`（單字、多字詞、未完成注音、句中移游標）、`english_run`、空 `active_span` 回退游標前／首字元、UTF-16 代理對（不劈開）、越界／空 `preedit` 回退；(2) `rect_usable` 邊界值；(3) `place` 搭配長句尾端錨點之右緣往左推、左緣夾限、下方放不下翻轉上方 | `cargo +stable test -p shanjie-tip --lib`（Mac 與 CI Windows 全過，0 warnings） |
| AC-2 | 規格一致 | `docs/spec/windows-tip.md` §3.7 與 §3.15 已更新為對齊目前詞段起點與回退規則，全檔與 §4.3 敘述一致、無殘留整段組字起點對齊之矛盾敘述 | `grep` 與程式碼審查確認 |
| AC-3 | 雙 fresh `pilotfish-verifier` 與 CI | 1 名 fresh `pilotfish-verifier` 程式審查 `CONFIRMED`＋1 名 fresh `pilotfish-verifier` 結果驗收 `CONFIRMED`＋GitHub Actions Windows CI 全綠；零凍結路徑改動 | 雙 verifier＋CI |
| AC-4 | 188 實機三情境並排截圖對照（微軟注音 vs 善解） | 188 Win11（與 Win10 回歸確認）記事本實打三種情境：情境 1（打字中自動出現清單：「她在家裡在ㄗㄞˋ」「她ㄏㄣ」）、情境 2（句中 `←`／`→` 後按 `↓`）、情境 3（長組字逼近視窗右緣與螢幕工作區右緣），各產出微軟注音與善解並排對照圖並量測像素座標，確認窗左緣精確對齊目標字／詞段且未裁出工作區 | 188 VM 實測（腳本先過 fresh verifier、fullspeed、結束驗證 `RECOVER-RESULT`） |
| AC-5 | 無回歸 | 既有 `candlayout`、`doc`、UILess、密碼欄抑制（`privacy_gate`）、R2 測試全過，且記事本／執行方塊一般打字與翻頁選字功能正常 | CI＋188 實測 |

---

## 7. 停止條件、回退與風險邊界

| 項目 | 規格 |
|---|---|
| 停止條件 | (1) 任何改動需觸及凍結路徑（`core/`、`cli/`、`data/`、`macos/`、`Cargo.*`）；(2) 實機量測發現子範圍 `GetTextExt` 在 Win11 記事本或 Win10 記事本／執行方塊出現誤偏移、回傳 `(0, 0)` 或導致候選窗消失；(3) 任一情境並排截圖仍停在組字起點或裁出螢幕工作區 |
| 回退方式 | 獨立分支與獨立 PR（`fix/win-tip-cand-anchor-cursor`），以單一 merge commit 進 `main`，必要時可單純 `git revert -m 1 <merge_sha>` 完整回退至整段組字錨點，無資料格式或登錄檔變更 |
| 預算與範圍控管 | 僅改 `windows/tip/src/{cand.rs,candlayout.rs,doc.rs}`、`docs/spec/windows-tip.md` 與本契約；不重寫 `candlayout::place()` 既有的上下翻轉與工作區夾限邏輯 |

---

## 8. 範圍與範圍外

| 歸類 | 內容 |
|---|---|
| **範圍內** | `windows/tip/src/{cand.rs,candlayout.rs,doc.rs}`（含 `candlayout` 單元測試）、`docs/spec/windows-tip.md`、`docs/contracts/win-fix-d.md` |
| **範圍外** | `core/`、`cli/`、`data/`、`macos/`、`Cargo.toml`／`Cargo.lock`（發版凍結路徑，禁止改動）；修改核心 `active_span` 演算法或游標選字方向（核心已精確送出 `active_span_utf16_*`）；更改候選窗尺寸、字型、配色或 6 種版面配置；`WIN-FIX-C` 與 PR `#223`（分開進行） |
