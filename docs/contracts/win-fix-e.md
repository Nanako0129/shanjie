# WIN-FIX-E 契約：Windows 候選窗與 `↓` 候選範圍跟隨游標（對齊微軟注音）

> 基準分支：`origin/main` `86bbfaa6edd11188c7a2ea070c27d1b05b5665b4`（v1.0.0 發版前微軟注音對齊收斂，已獲維護者核准修改 `core/`，嚴格限 `key_scheme == 1` 路徑）。
> 目標：讓 Windows 版（`key_scheme == 1`）按 `↓` 開啟的候選窗位置與候選範圍（句首、句中、句尾、選字後游標移動）與 Windows 11 25H2 微軟注音完全一致，且打字時自動出現的被動預測清單（善解自有功能，保留）左緣亦跟隨游標所在字，不再退回詞段開頭。

---

## 1. 意圖、成果與非目標

### 意圖與問題根因
- 在 WIN-FIX-D（PR `#249`）之後，Windows TIP 候選窗左緣對齊 `Out.active_span_utf16_start`（目前作用詞段起點），核心在 `key_scheme == 1` 下按 `↓` 仍沿用往左取最長詞段規則（`[cursor - l, cursor)`）：
  - 句尾「他很喜歡」按 `↓`：微軟注音對齊最後一字「歡」、候選從「歡」開始；善解對齊「很」、候選從整段「很喜歡／喜歡／歡」開始。
  - 句中「他很喜歡」`← ←` 按 `↓`：微軟注音對齊游標處「喜」、候選「喜歡／喜／洗…」；善解往左取詞段、對齊「很」、候選「很／狠／哏」。
  - 打字中被動預測清單（`candidate_selected < 0`）：完成多字詞（例如「他很喜歡」）時 `active_span_utf16_start` 指向詞段開頭「很」，導致預測列往回跳到詞段開頭，未跟隨游標所在的字。
- 維護者檢視 WIN-FIX-D 修正後並排實測影片後，選定「改成跟微軟一樣」，並核准在 `key_scheme == 1` 路徑下修改 `core/`。

### 預期成果
1. **`key_scheme == 1` 按 `↓` 開窗（`core/src/engine.rs`）**：
   - 設組字長度為 `N`（`syls.len()`）、游標為 `cursor ∈ [0, N]`：
     - **錨點起點**：`start = if cursor < N { cursor } else { N - 1 }`（句首 `0`、句中 `1..N-1`、句尾 `N - 1`）。
     - **候選範圍**：從 `start` 往右取連續非標點音節段 `[start, start + avail)`（句尾時 `avail <= 1`，僅列最後一字；句首與句中時列出讀音等於 `syls[start .. start + l]` 的詞與單字，長度 `l` 由長至短），並由 `shown_first()` 將與 `span_text(start, start + l)` 相同的首筆詞庫項移至最前且選取。
     - **選字與游標移動**：點選或數字鍵選取長度為 `l` 的候選後，替換 `[start, start + l)` 並將 `cursor` 移至 `start + l`（句首選 2 字詞移至 `2`、句中選 1 字移至 `cursor + 1`、句尾選 1 字仍留句尾 `N`）。
     - **`active_span_utf16_*` 與 `forget_highlighted`**：開窗時 `active_span_utf16_start / len` 對應實際作用區間 `[start, start + l)`，故 `candlayout::anchor_span` 自動取 `start` 處首個 Unicode scalar，使窗左緣對齊該字（`0 px`）。
   - **100% 隔離 `key_scheme == 0`**：所有新行為嚴格由 `self.key_scheme == 1`（及開窗當下鎖定之 `Cands.anchor_start: Option<usize>`）控制；`key_scheme == 0`（含 macOS 與全部評測 CLI）行為逐位元組不變。
2. **被動預測清單（`candidate_selected < 0`）左緣跟隨游標（`windows/tip/src/candlayout.rs`）**：
   - 保留善解打字時自動出現的被動預測清單功能。
   - 被動預測列（`out.candidate_selected < 0`）不再優先錨定 `active_span_utf16_start`（詞段開頭），改依游標所在字定位：
     - 若 `cursor_utf16 < preedit.len()`（句首／句中）：取 `cursor_utf16` 處字元（1 或 2 個 UTF-16 code unit，不切破代理對）；
     - 若 `cursor_utf16 == preedit.len()` 且非空（句尾／打字中）：取游標前一字元（`cursor_utf16 - 1`，低代理項回退 `cursor_utf16 - 2`）。
   - `↓` 開啟之一般候選窗（`out.candidate_selected >= 0`）仍優先取 `active_span_utf16_*` 起點首個 Unicode scalar（依序回退 `english_run_utf16_*` 與上述游標字元規則），在 `key_scheme == 1` 下兩者對齊點完全重合，按 `↓` 零水平跳動。
   - 下方放不下改放上方、螢幕工作區左右往內推與右緣夾限（`candlayout::place`）維持原規則不變。
3. **文件同步更新（同一個 PR）**：
   - 更新 `docs/spec/windows-tip.md`（§3.7、§3.15、§4.2、§4.6、§6.11）、`docs/spec/keys-and-composition.md`（§4.1.1 規則 `15d`／`16u` 與說明，即原 `s3a.md` 併入後之現行規格檔）、`docs/windows/ms-zhuyin-ref.md`（補記本次句首／句中／句尾／選字後游標實測）與 `core/include/shanjie.h`（`shanjie_engine_set_key_scheme` 註解）。

### 非目標
- 不更改 `ShanjieOutput` C ABI 結構佈局或 `windows/proto` 線上協定版本（`PROTO` 不變）。
- 不更改 `key_scheme == 0`（Mac 版按鍵與開窗規則）與任何模型／詞庫／評測輸出。
- 不更改 `macos/`、`cli/`、`data/`、`eval/`、`scripts/`（`scripts/windows/` 除外）。
- 不更改 `candlayout::place` 的上下翻轉或螢幕工作區左右夾限規則。
- 不更改 `↑`（規則 `16u`）前兩次原地換游標前單字之行為（第三次開窗詳見 §3.1 處理）。

---

## 2. 微軟注音實測對照表（Win11 25H2 記事本，1920×1080 96 DPI，字寬 16 px）

> 註：未裝善解之乾淨 Win11 25H2 VM 實測；窗寬皆為 `142 px`，未觸及螢幕工作區右緣時每一筆誤差均為 **`+0 px`**。

### 2.1 `↓` 開窗：句首、句中（`←`、`← ←`、`← ← ←`、`→`）、句尾

| 位置與情境 | 測試句與按鍵序列 | 游標 (`cursor`) | 窗左緣對齊字 | `hl_x0` / `pop_l..pop_r` (`dx`) | 候選前 3 項（#1, #2, #3） |
|---|---|---|---|---|---|
| **句首 (`Home` + `↓`)** | `他很喜歡` + `Home` + `↓` | `0` | **`他` (idx 0)** | `64` / `64..205` (`+0 px`) | **`1 他`, `2 她`, `3 它`** |
| **句首 (`← ×4` + `↓`)** | `他很喜歡` + `← ×4` + `↓` | `0` | **`他` (idx 0)** | `64` / `64..205` (`+0 px`) | **`1 他`, `2 她`, `3 它`**（與 `Home` 全同） |
| **句首多字詞 (`Home` + `↓`)** | `今天天氣` + `Home` + `↓` | `0` | **`今` (idx 0)** | `64` / `64..205` (`+0 px`) | **`1 今天`, `2 今`, `3 金`**（先列起頭多字詞再列單字） |
| **句中 (`Home` `→` + `↓`)** | `他很喜歡` + `Home` `→` + `↓` | `1` | **`很` (idx 1)** | `80` / `80..221` (`+0 px`) | **`1 很`, `2 狠`, `3 ㄏㄣˇ`** |
| **句中 (`← ×3` + `↓`)** | `他很喜歡` + `← ×3` + `↓` | `1` | **`很` (idx 1)** | `144` / `144..285` (`+0 px`) | **`1 很`, `2 狠`, `3 ㄏㄣˇ`** |
| **句中 (`← ×2` + `↓`)** | `他很喜歡` + `← ×2` + `↓` | `2` | **`喜` (idx 2)** | `160` / `160..301` (`+0 px`) | **`1 喜歡`, `2 喜`, `3 洗`** |
| **句中 (`← ×3` `→` + `↓`)** | `他很喜歡` + `← ×3` `→` + `↓` | `2` | **`喜` (idx 2)** | `160` / `160..301` (`+0 px`) | **`1 喜歡`, `2 喜`, `3 洗`** |
| **句中 (`←` + `↓`)** | `他很喜歡` + `←` + `↓` | `3` | **`歡` (idx 3)** | `176` / `176..317` (`+0 px`) | **`1 歡`, `2 獾`, `3 驩`** |
| **句尾 (`↓`)** | `他很喜歡` + `↓` | `4` (`N`) | **`歡` (idx 3)** | `112` / `112..253` (`+0 px`) | **`1 歡`, `2 獾`, `3 驩`** |
| **長組字靠螢幕右緣 (`↓`)** | `他很喜歡`×7（28 字，記事本 `[1400, 1920]`）+ `↓` | `28` (`N`) | **`歡` (idx 27)** 夾回工作區 | `1856` / `1769..1910` (`-87 px`, 零裁切) | **`1 歡`, `2 獾`, `3 驩`** |

### 2.2 選字後游標移動（選字後再按 `↓` 實測）

| 情境 | 操作序列 | 替換區間 `[start, start+l)` | 選字後 `cursor` 與再按 `↓` 對齊字 | `hl_x0` / `pop_l..pop_r` (`dx`) | 再按 `↓` 候選前 3 項 |
|---|---|---|---|---|---|
| **句首選 2 字詞** | `今天天氣` + `Home` + `↓` + `1`（今天）+ `↓` | `[0, 2)` (`l=2`) | `cursor = 2` → **`天` (idx 2)** | `96` / `96..237` (`+0 px`) | **`1 天氣`, `2 天`, `3 添`** |
| **句中選 1 字** | `他很喜歡` + `← ×2` + `↓` + `2`（喜）+ `↓` | `[2, 3)` (`l=1`) | `cursor = 3` → **`歡` (idx 3)** | `112` / `112..253` (`+0 px`) | **`1 歡`, `2 獾`, `3 驩`** |
| **句尾選 1 字** | `他很喜歡` + `↓` + `2`（獾）+ `↓` | `[3, 4)` (`l=1`) | `cursor = 4` (句尾) → **`獾` (idx 3)** | `112` / `112..253` (`+0 px`) | **`1 獾`, `2 歡`, `3 驩`**（目前字排第 1） |

---

## 3. 設計規格與受影響模組

### 3.1 `core/src/engine.rs`（全部嚴格以 `key_scheme == 1` / `Cands.anchor_start` 隔離）

1. **`Cands` 新增 `anchor_start: Option<usize>`**：
   - `None`：`key_scheme == 0` 全部路徑，以及 `up_swap`（規則 `16u`）第 1–2 次原地換單字。既有公式 `[0, l)`（`cursor == 0`）或 `[cursor - l, cursor)`（`cursor > 0`）一字不改。
   - `Some(start)`：`key_scheme == 1` 開窗鎖定之起始音節索引。
   - `Cands::new(...)` 維持預設 `anchor_start: None`（零誤觸既有呼叫點），僅在 `key_scheme == 1` 開窗路徑明確設為 `Some(start)`。
2. **輔助函式**：
   - `ms_down_anchor(&self) -> Option<usize>`：`if self.syls.is_empty() { None } else if self.cursor < self.syls.len() { Some(self.cursor) } else { Some(self.syls.len() - 1) }`。
   - `avail_for(&self, anchor_start: Option<usize>) -> usize`：
     - `None`：呼叫原 `self.avail()`（零改動）。
     - `Some(start)`：`(start..self.syls.len()).take_while(|&i| !self.is_punct(i)).count()`。（句尾 `start = N - 1` 時，非標點為 `1`、標點為 `0`；句首／句中為從 `start` 往右連續非標點段長。）
   - `cand_span(&self, anchor_start: Option<usize>, l: usize) -> (usize, usize)`：
     - `Some(s)`：`(s, (s + l).min(self.syls.len()))`。
     - `None`：`if self.cursor == 0 { (0, l.min(self.syls.len())) } else { (self.cursor.saturating_sub(l), self.cursor) }`。
3. **`dispatch_key` 與 `open_candidates_with_anchor(&mut self, rows: Vec<Pred>, anchor_start: Option<usize>)`**：
   - `KeyKind::Down if ms`：呼叫 `self.open_candidates_with_anchor(Vec::new(), self.ms_down_anchor()); self.shown_first();`（不將往左方向算出的 `self.pred` 預測列混入 `↓` 候選清單最前，避免「他很喜歡」在句尾把「很喜歡」插在「歡」前面，亦避免 `choose` L6961 誤套用往左區間；打字中無開窗時的被動預測列完全不受影響）。
   - `KeyKind::Space | KeyKind::Down`（`!ms`，即 `key_scheme == 0`）：呼叫 `self.open_candidates_with_anchor(old, None)` — 100% 走原路徑。
   - `up_swap`（`↑`，規則 `16u`）第 3 次開窗（`run.steps.is_empty()`，此時必有 `a > 0`）：呼叫 `self.open_candidates_with_anchor(Vec::new(), Some(a - 1))` 並設單字上限（或若 `a == self.syls.len()` 則與 `ms_down_anchor()` 全同、僅列最後一字 `a - 1`；若 `0 < a < self.syls.len()` 亦對齊被 `↑` 剛換過的 `a - 1` 並限 `max_len = 1` 單字清單，確保 `↑` 只動游標前那一字且 `k18_*` 與 `engine_pred_async` 測試維持一致）後接 `self.shown_first()`。
   - 實作上可在 `open_candidates_with_anchor(rows, anchor_start, max_l_cap: Option<usize>)` 傳入 `max_l_cap`：`↓` 傳 `None`（句尾因 `avail == 1` 自然僅列單字；句首／句中列 `[start..start+l)` 長詞到單字），`up_swap` 第 3 次傳 `Some(1)`（永遠只列 `syls[a - 1..a]` 的單字清單並將目前字置頂，與 §4.1.1 規則 `16u` 與 `docs/windows/ms-zhuyin-ref.md` 實測完全一致）。
   - `avail == 0` 時之 `touching`：`anchor_start.unwrap_or_else(|| if a == 0 { 0 } else { a - 1 })`；若 `touching` 為英文／數字／標點 token 並建出 `Cands`，亦寫入 `c.anchor_start = anchor_start`（註：在 `anchor_start.is_some()` 且 `cursor < syls.len()` 時，`digit_syllable_alt` 不應跨游標往左覆蓋，僅在 `anchor_start.is_none() || self.cursor == self.syls.len()` 時附加 `dalt`）。
4. **`window_list_for`、`variant_move_for`、`open_with_rows_for`**：
   - `mixed_item()` 與 `whole_item()` 本身已要求 `self.cursor == self.syls.len()`（僅句尾成立），在 `ms` 句尾仍保留「CP值」等中英混合詞置首行為（維持 `key_scheme_1_keeps_the_mixed_word_first` 測試通過）；在句首／句中因 `cursor < syls.len()` 自然為 `None`。
   - `ld_now` 與 `ls_now` 僅在 `anchor_start.is_none() || self.cursor == self.syls.len()` 時附加。
   - 詞庫與模糊／變調迴圈改以 `let (from, to) = self.cand_span(anchor_start, l);` 切 `&self.syls[from..to]`，最大長度為 `max_l_cap.unwrap_or(usize::MAX).min(avail)`。
   - `variant_move_for` 同步改用 `self.cand_span(anchor_start, l)` 讀該項讀音。
5. **`shown_first`**：
   - `lo` 跳過 `c.rows.len() + usize::from(c.mixed.is_some()) + usize::from(has_whole)`（若存在 `whole` 亦不覆蓋）。
   - 比對區間改用 `let (s, e) = self.cand_span(c.anchor_start, *l);` 查 `self.span_text(s, e) == *w`。
6. **`choose`**：
   - `c.short`、`c.dalt`、`c.rows`、`whole_item`、`c.mixed` 分支維持在前（皆於句尾或 `anchor_start == None` 觸發）。
   - 一般選字分支（原 L7003）：
     - `let (start, end) = self.cand_span(c.anchor_start, l);`（防呆：`if start >= end { return Ok(()); }`）。
     - 若 `c.anchor_start.is_some()`，於替換完成（`self.fixed.sort_by_key(...)` 與 `self.refresh()?`）後設定 `self.cursor = end`（即 `start + l`，完全符合 §2.2 三筆微軟實測）。
     - 若 `c.anchor_start.is_none()`，不改動 `self.cursor`。
7. **`forget_highlighted`**：
   - L6821 先判別選中項是否為 `c.mixed`（`c.mixed.as_ref() == Some(&(word.clone(), l))`）或 `whole_item`（`l == 2 && self.whole_item() == Some((word.clone(), l))`）：兩者首單位皆為英文 token，無學習紀錄可忘記，直接回傳 `Ok(())`（絕不以 `anchor_start = Some(N - 1)` 誤指到末尾漢音節而竄改學習檔或誤刪 `c.list` 並留下懸空 `c.mixed`）。
   - 其餘項目改用 `let (start, end) = self.cand_span(c.anchor_start, l);`，並守 `if start >= end || self.is_punct(start) { return Ok(()); }`。
8. **`active_span`**：
   - L4860–4867（`c.list.get(c.sel)`）：若選中項為 `c.mixed` 或 `whole_item`（僅句尾），區間為 `(self.cursor.saturating_sub(l), self.cursor)`；其餘一律使用 `self.cand_span(c.anchor_start, l)` 並輸出 `span_utf16(s, e)`。
   - 驗證：
     - 句尾「他很喜歡」按 `↓`：`anchor_start = Some(3)`、選中 `歡` (`l = 1`) → `active_span = (3, 1)`（起點 `3`＝「歡」）。
     - 句中「他很喜歡」`← ←` 按 `↓`：`anchor_start = Some(2)`、選中 `喜歡` (`l = 2`) → `active_span = (2, 2)`（起點 `2`＝「喜」）；箭頭移到 `2 喜` (`l = 1`) → `active_span = (2, 1)`（起點仍為 `2`＝「喜」）。
     - 句首「今天天氣」`Home` 按 `↓`：`anchor_start = Some(0)`、選中 `今天` (`l = 2`) → `active_span = (0, 2)`（起點 `0`＝「今」）。

### 3.2 `windows/tip/src/candlayout.rs`（被動預測列左緣跟隨游標所在字）

- `anchor_span(out: &shanjie_win_proto::Out) -> Option<(u32, u32)>`：
  - 新增共用游標字元計算 `cursor_scalar(pre, cursor_utf16)`：
    - `cur = (cursor_utf16 as usize).min(pre.len())`
    - 若 `cur < pre.len()`（句首／句中）：取起點 `cur` 的單一 Unicode scalar（UTF-16 長度 `1` 或代理對 `2`）。
    - 若 `cur == pre.len()`（句尾／打字中，且 `pre` 非空）：取 `cur` 之前最後一個 Unicode scalar（若 `pre[cur - 1]` 為低代理項且 `pre[cur - 2]` 為高代理項則回傳 `(cur - 2, 2)`，否則 `(cur - 1, 1)`）。
  - 分流規則：
    - **被動預測清單與已進入之直排預測列（`out.candidate_selected < 0 || out.candidate_vertical == 2`）**：直接回傳 `cursor_scalar(pre, out.cursor_utf16)`，不再優先回退到 `active_span_utf16_start`（詞段開頭）或 `english_run_utf16_start`！如此無論是被動預測（`candidate_selected == -1`）或按 `Tab` 進入直排預測列（`Mode::VerticalPred`，`candidate_vertical == 2`、`candidate_selected == 0`），左緣皆維持在同一個游標字元，零水平跳動。
      - 驗證：「他在家裡在ㄗ」（`cur=6, len=6`）→ 對齊 `idx 5`「ㄗ」；再打 `9`（「他在家裡在ㄗㄞ」，`cur=7, len=7`）→ 對齊 `idx 6`「ㄞ」；「他很喜歡」（`cur=4, len=4`）→ 對齊 `idx 3`「歡」（不再退回「很」，按 `Tab` 進入直排預測列時亦保持對齊「歡」）；「他很|喜歡」（`cur=2, len=4`）→ 對齊 `idx 2`「喜」。
    - **一般候選窗（`out.candidate_selected >= 0 && out.candidate_vertical != 2`）**：維持優先取 `active_span_utf16_*` 首個 Unicode scalar → `english_run_utf16_*` 首個 scalar → `cursor_scalar(pre, out.cursor_utf16)`。在 `key_scheme == 1` 下 `active_span_utf16_start` 已等於 `start`（句首 `0`、句中 `cursor`、句尾 `N - 1`），與預測列游標對齊點完全一致，開窗零跳動。
- `candlayout::place`（上下翻轉、工作區左右往內推、右緣夾限）與 `cand::capture`（`GetTextExt` 子範圍失敗時回退整段組字範圍）保持不變。

### 3.3 文件同步清單（同一個 PR 一次改齊）
- `core/include/shanjie.h`（L212–215 `shanjie_engine_set_key_scheme` 註解：載明 `key_scheme == 1` 下 `↓` 依游標位置開窗、句首／句中往右、句尾取末字、選字後游標移至 `start + l`）。
- `docs/spec/keys-and-composition.md`（原 `s3a.md` 現行按鍵規則表：§4.1.1 規則 `15d`、`16u` 與備註 L190–199，以及 §6.1–§6.2 L294–304 補上 `key_scheme == 1` 候選範圍與選字後游標移動之交叉參照）。
- `docs/spec/prediction.md`（§5 L194–198：載明 `key_scheme == 1` 的 S2 `↓` 與第 3 次 `↑` 候選窗不夾帶往左方向算出之被動預測列項目；S1 未完成音節與 `key_scheme == 0` 規則不變）。
- `docs/spec/windows-tip.md`（§3.7 L228、§3.15 L347、§4.2 L401、§4.6 L531–535「不照微軟的列」、§6.11 L1021 說明更新）。
- `docs/windows/ms-zhuyin-ref.md`（補記 Win11 25H2 `↓` 句首／句中／句尾／選字後游標實測對照）。

---

## 4. 驗收條件、測試與回滾

### 驗收條件（AC）
- **AC-1（核心單元測試與 `key_scheme == 0` 隔離）**：
  - `core/tests/engine_scheme.rs` 新增與更新測項，覆蓋 `key_scheme == 1` 下：
    1. 句首（`Home` / `←×N`）按 `↓`：列 `[0..l)` 多字詞與單字、目前顯示項置首、`active_span` 起點為 `0`、選長度 `l` 後游標移至 `l`；
    2. 句中（`←`、`← ←`、`→`）按 `↓`：列 `[cursor..cursor+l)` 多字詞與單字、目前顯示項置首、`active_span` 起點為 `cursor`、選長度 `l` 後游標移至 `cursor + l`；
    3. 句尾按 `↓`：僅列最後一字 `[N-1..N)`、目前顯示字置首、`active_span` 起點為 `N - 1`、選字後游標仍留 `N` 且再按 `↓` 以新字排第 1；
    4. 句尾中英混合詞（`key_scheme_1_keeps_the_mixed_word_first`）與在 `c.mixed` 項目上按 `Cmd+Backspace`（`forget_highlighted` 不改動 `c.list`、`c.mixed` 與學習狀態）；既有 `↑` 換字測項（`k18_scheme0_*`、`k18_three_presses_*`、`k18_a_shown_character_*`、`k18_short_lists`、`k18_only_the_character_before_the_cursor_changes`、`k18_ignored_*`、`k18_a_key_in_between_*`、`k18_calls_that_are_not_keys`、`k18_down_then_esc_then_up_is_up`）維持不變且全過；
    5. 依新 `key_scheme == 1` 語意同步更新兩項舊測項（不弱化覆蓋）：
       - `core/tests/engine_scheme.rs::k18_down_opens_with_the_shown_item_first`：於 2 音節 `"甲乙"`／`"丙丁"` 測試改先按 `Home` 再按 `Down` 驗證句首 2 字詞置首與選後游標移至 `2`，並補測句尾直接按 `Down` 僅列末字；
       - `core/tests/engine_w8_core.rs::vertical_expand_reclamped_on_cmd_backspace`：將 `hao_count` 個單字改放於 `ㄋㄧˇ` 並於開窗前按 `Home`，使 2 字新詞 `taught`＋`two_w` 與單字清單在 `key_scheme == 1` 下仍完整驗證 `10→9` 收合與 `28→27` 維持展開之轉態；
    6. `key_scheme == 0` 全部既有測試（含 `mac_scheme0_*`、`setting_scheme_0_equals_the_default_field_by_field`）不改動且全過。
  - 於 Mac 執行 `make test-rust` 全部通過（含 `core`、`cli`、`windows/proto`、`windows/tip`、`windows/host` 等）。
- **AC-2（`key_scheme == 0` 評測與重播逐位元組不變證明，照 `docs/spec/evaluation.md` §7.10）**：
  - 在 `86bbfaa6` 與本 PR head 各編譯 `shanjie-eval` 與 `shanjie-replay`：
    1. `shanjie-eval` 於 v1.0.0 出貨設定下跑全部 3 個公開集合（`dev302`、`typing76` 打字測驗、`user-reported` 錯字回報）× 兩種設定（`chat`、`formal`），共 **6 份 `--rowstats`** 檔案逐位元組相同（`cmp` 與 SHA-256 全符）；
    2. `shanjie-replay --correct`（實際執行 `core/src/engine.rs` 開窗與選字路徑）於 v1.0.0 出貨設定下跑 `dev302`（`chat`、`--learn off`）與 `user-reported`（`chat`、`--learn off` 與 `--learn on`），共 **3 組 `--rowstats` 與 `--keys`** 逐位元組相同；
    3. 將全部完整指令與 SHA-256 對照表寫入 PR 說明。
- **AC-3（`windows/tip` 單元測試）**：
  - `windows/tip/src/candlayout.rs` 新增／更新測試，驗證：
    1. 預測列（`candidate_selected == -1` 與進入直排預測列 `candidate_vertical == 2 && candidate_selected == 0`）：完成多字詞句尾（`他很喜歡`, `cur=4`, `active_span=(1,3)`）→ 錨定 `idx 3`「歡」（且 `selected == -1` 與 `vertical == 2 && selected == 0` 兩者錨點完全相同，按 `Tab` 零跳動）；未完成注音（`他在家裡在ㄗㄞ`, `cur=7`, `active_span=(5,2)`）→ 錨定 `idx 6`「ㄞ」；句中游標（`cur=2`）→ 錨定 `idx 2`「喜」；句首游標（`cur=0`）→ 錨定 `idx 0`「他」；UTF-16 代理對（4-byte emoji）不切破代理對。
    2. 一般候選窗（`candidate_selected >= 0 && candidate_vertical != 2`）：優先對齊 `active_span_utf16_*` 首個 scalar，回退 `english_run_utf16_*` 與游標字元；`candlayout::place` 上方翻轉與螢幕工作區右緣夾限不變。
  - GitHub Actions PR CI（含 `windows`、`windows-tests`、`windows-msi`、`core`、`debug` 等全部 jobs）於審過的同一個 head 全綠。
- **AC-4（雙 fresh verifier 與 PR 關卡）**：
  - 兩個 fresh `pilotfish-verifier`（程式審查、結果驗收）在審過的完整 head SHA 上皆 `CONFIRMED`，無未處置問題；PR 不自行合併，寄完整 40 碼 head SHA 給指揮合併。
- **AC-5（合併後 188 新 MSI 實打重錄）**：
  - 合併後取得新 `main` MSI（核對版本、`.sha256` 與落地 DLL 雜湊），在 188 Win11 VM 以微軟注音與善解重錄 5 段並排影片（段 1 打「他在家裡在ㄗㄞ」、段 2 打「他很喜歡」停 1.5 s 按 `↓`、段 3 `Esc` + `← ←` + `↓`、段 4 `Esc` + `Home` + `↓` 句首開窗、段 5 記事本靠右 28 字長組字 + `↓`），附 `side-by-side.mp4`、`ms.mp4`、`sj.mp4`、每段結束截圖與逐像素對齊表（確認善解與微軟在段 2／3／4 目標字與 `pop_l` 皆對齊且段 1 被動列跟隨游標、段 5 夾回工作區零裁切），錄完 VM 還原 `Off`／`clean-base` 並歸還 188 時段。

### 回滾方式
- 單一獨立 PR（未改 ABI／線上協定）；若需回滾直接 `git revert` 該 merge commit 即可無痛還原，不影響任何使用者設定檔、學習檔或 macOS 輸出。

### 停損條件
- 若 `86bbfaa6` vs PR head 任何一格 `rowstats` 出現 1 個位元組差異，立即停止排查，不得帶差異進 PR。
- 若 188 錄影中出現任一段目標字、窗左緣對齊或選字替換異常，停下來修正後重跑完整驗收。
