# C ABI 的版本、回傳碼與相容規則

這份寫的是現在的行為。

範圍：核心（`core`）對殼的 C 介面怎麼演進、怎麼回報錯誤、記憶體歸誰、哪些呼叫順序與預設值是約定。宣告和每個函式的語意以 `core/include/shanjie.h` 為準（標頭註解就是函式參考），實作在 `core/src/ffi.rs`；這份不重抄函式清單，只寫版本、回傳碼、所有權與相容規則。按鍵規則見 `docs/spec/keys-and-composition.md`，隱私規則 R2 的全文見 `docs/spec/privacy.md`，殼怎麼呼叫見 `docs/spec/macos-shell.md`，Windows 的使用方式見 `docs/spec/windows-tip.md`。

## 1. 來源與優先順序

- 標頭 `core/include/shanjie.h` 與 `ffi.rs` 的 `#[repr(C)]` 型別、`extern "C"` 簽名、回傳碼必須逐項一致（欄位順序、型別、碼）。兩者不一致時以 `ffi.rs` 的實際行為為準，並在同一個改動裡把標頭改對。
- 標頭註解與這份規格不一致時，以標頭為準；這份只在版本、碼、所有權與相容規則上有發言權。
- 每個匯出函式的語意、預設值與例外寫在標頭裡它自己的註解，不在這裡重複。

## 2. 版本與相容

### 2.1 沒有版本號

- ABI 沒有版本號、版本查詢函式或功能探測；`core` crate 的版本固定是 `0.0.0`（`core/Cargo.toml`），不代表 ABI 版本。
- 相容靠「標頭與靜態庫來自同一個 commit 的同一次建置」。混用不同次建置的標頭與 `libcore.a` 是未定義行為。

### 2.2 一起建置

- `make rust` 先建 `libcore.a`（`cargo build --release --locked -p core`），Swift 套件才連結它（`make test-swift`、`make build`、`make bundle` 都依賴 `rust`）。
- 殼從原處匯入標頭：`macos/Sources/CShanjie/module.modulemap` 直接指到 `core/include/shanjie.h`，沒有複本可以漂移。
- Makefile 有兩道後備，避免 SwiftPM 沒有重編：`libcore.a` 比 Swift 產物新就刪掉產物重連結；標頭比產物新就刪掉 Clang 模組快取與相關產物（標頭預編譯模組有快取，只改標頭會拿舊宣告編譯）。
- App 把核心靜態連結進輸入法程式，所以執行期不會有版本錯配，只有建置期的錯配要防。

### 2.3 怎麼擴充

目前的做法，改 ABI 時照辦：

- **新增函式**：加在標頭與 `ffi.rs`，不改既有函式的簽名與意義。
- **輸出結構新增欄位**：只加在 `ShanjieOutput` 的尾端（`candidate_vertical`、`english_run_utf16_start`、`english_run_utf16_len` 就是這樣加的）；既有欄位的位置、型別、意義不改。輸出由核心配置、殼只讀，尾端新欄位不會破壞只讀前面欄位的程式，但殼仍要用新標頭重編，不混用。
- **新設定**：預設值要讓引擎和沒有這個功能時逐位元相同（例如 `set_fuzzy` 的 0 什麼都不改）；例外是 `set_tone3`（三聲變調與口語變調共用），預設開（`docs/spec/decoder.md` §6.6），0 才和沒有這兩個功能時相同。殼在每次建引擎後把所有設定重送一遍，因為重建的引擎一律從核心預設值開始（§6）。
- **位元遮罩**：未定義的位元回 2 且狀態不變（`new_packs` 的 `packs`、`set_fuzzy` 的 `flags`）；新增位元就是延伸可接受的遮罩（`set_fuzzy` 可接受 0–63，位元 0–3 四對模糊音、位元 4 鄰鍵打錯、位元 5 單一注音打錯；64 起回 2）。
- **移除或改簽名**：核心與殼在同一個改動裡改（舊的 `set_english_inline` 就是被 `set_english_overwrite` 取代後刪除，單字表的載入函式也是）。
- **改按鍵行為**：`docs/spec/keys-and-composition.md` 的規則表與 `shanjie.h` 在同一個改動裡一起改。
- 標頭是 C11，CI 用 `-std=c11 -Wall -Wextra -Werror` 編譯（§9），所以宣告不能有警告。

### 2.4 兩種使用方式

- **macOS**：Swift 經 `CShanjie` 模組匯入標頭，連結 `libcore.a`（`core` 的 crate-type 含 `staticlib`）。
- **Windows**：TSF DLL（`windows/tip`）把核心當 Rust 依賴（crate-type 含 `rlib`），直接呼叫 `core::ffi` 裡同名的 `extern "C"` 函式，不經過標頭；回傳碼、所有權與執行緒規則相同。核心在 Windows 上實作完整的 `LearnStore`（`docs/spec/windows-tip.md` §2.5），`learning_open` 與 `learning_clear` 正常存取 `learning.tsv`。

## 3. 型別約定

### 3.1 `ShanjieKey`

- `kind`：1 CHAR、2 SPACE、3 ENTER、4 BACKSPACE、5 DELETE、6 ESC、7 LEFT、8 RIGHT、9 UP、10 DOWN、11 HOME、12 END、13 TAB、14 PAGE_UP、15 PAGE_DOWN。不在 1–15 回 2。14、15 只有殼在直排候選窗開著且沒有修飾鍵時才送（規則見 `docs/spec/keys-and-composition.md`）。
- `ch`：`kind` 是 CHAR 時為 Unicode scalar（不按 Shift 的鍵帽字元；單按 Shift 的英數狀態下是鍵盤配置產生的字元）；不是合法 scalar（代理碼位或超過 U+10FFFF）回 2；其他 `kind` 時忽略。
- `modifiers`：bit0 Shift、bit1 Control、bit2 Option、bit3 Command、bit4 Caps Lock。bit5 以上的未定義位元不擋，照原樣交給引擎。

### 3.2 `ShanjieOutput`

- `handled`：1 = 引擎處理了，殼不再把按鍵交給 App；0 = 直通：先插入 `commit`，再放行按鍵。
- `commit`、`preedit`：UTF-8，永遠不是 NULL，可以是空字串。`commit` 是要立刻插入的文字；`preedit` 是組字區顯示（未完成音節的注音插在游標處）。任何一個字串含 NUL 而建不出 C 字串時，整次呼叫回 4。
- `cursor_utf16`：游標在 `preedit` 裡的位置，單位是 UTF-16 code unit（給 `NSRange` 用），在未完成音節之後。
- `candidate_count`／`candidates`：這次輸出的候選數與陣列（收合時是目前這一頁 0–9 個，展開時是可見的排，直排時是可見的列，預測列最多 9 個）；數量為 0 時 `candidates` 是 NULL。
- `candidate_selected`：在這次輸出的 `candidates` 裡的位置；沒開候選時為 −1。−1 而 `candidate_count` > 0 是未進入的預測列（不顯示選取）。
- `candidate_columns`：0 = 收合的一列或直排；展開時橫排網格為 9、直排三欄展開為 3。`candidate_first`、`candidate_total`：`candidates[0]` 在整份清單的位置與清單長度；沒開候選時為 0。
- `candidate_vertical`：0 橫排或沒有候選；1 直排候選窗；2 直排預測列。
- `english_run_utf16_start`、`english_run_utf16_len`：英文段開著時，段在 `preedit` 裡的起點與長度（UTF-16 單位）；沒有英文段時兩個都是 0。
- `active_span_utf16_start`、`active_span_utf16_len`：組字區目前作用詞段在 `preedit` 裡的起點與長度（UTF-16 單位）；組字區為空時兩個都是 0。
- 輸出是快照：不論這次呼叫是按鍵、選取、重設或設定函式，欄位意義相同。

## 4. 回傳碼

### 4.1 碼的意義

| 碼 | 名稱 | 意義 |
|---|---|---|
| 0 | `SHANJIE_OK` | 成功 |
| 1 | `SHANJIE_ERR_NULL` | 必要的指標是 NULL（引擎、輸出指標、路徑、工作等） |
| 2 | `SHANJIE_ERR_INVALID` | 輸入不合法：字串不是 UTF-8、`ch` 不是合法 scalar、`kind`／layout／mode／profile／語意校正強度超出範圍、遮罩或旗標有未定義的位元、設定值不是 0 或 1（`set_fuzzy` 例外：任一位元）、標點表格式不合法或超過上限、`pick` 的 `index` 超出這次輸出或沒有候選窗也沒有預測列 |
| 3 | `SHANJIE_ERR_LOAD` | 資料載入失敗：資料檔或模型讀不到、格式錯、與模型不配對；`learning_open` 的 I/O 失敗或資料夾不歸目前帳號所有 |
| 4 | `SHANJIE_ERR_INTERNAL` | 內部錯誤：攔下的 panic、解碼錯誤，或輸出字串含 NUL |
| 5 | `SHANJIE_NO_CHANGE` | 只有 `shanjie_engine_rerank_apply` 與 `shanjie_engine_pred_apply` 會回：沒有改變 |

- 回傳非 0 時，輸出指標（`*out`、`*job`）一律設成 NULL，而且不配置任何記憶體；`out` 本身是 NULL 時什麼都不寫（回 1）。
- 碼 5：沒有結果（還沒 run，或 run 回 4）、結果過期、組字裡已不是工作記下的詞、候選窗開著、預測列已進入、每段都選第一名、同一個工作已經套用過（前幾項是 `rerank_apply`；`pred_apply` 的碼 5 見 §5.5）。
- 載入函式失敗時引擎維持原狀（沒有就沒有，有舊的就用舊的）：`load_lm`、`load_tinylm`、`load_colloquial`、`set_punctuation`。

### 4.2 各族函式怎麼用碼

- **按鍵與選取**（`shanjie_engine_key`、`shanjie_engine_pick`）：非 0 時殼當作「不處理」直通，而且不記錄這個按鍵。`pick` 回 2 時狀態不變。
- **重排的三個函式**（`rerank_take`、`rerank_run`、`rerank_apply`）：它們沒有對應的按鍵，非 0 **不代表**按鍵直通。`rerank_run` 沒有引擎，碼 4 不重設任何東西。
- **預測列的三個函式**（`pred_take`、`pred_run`、`pred_apply`，§5.5）：同上，沒有對應的按鍵，非 0 不代表直通；`pred_run` 沒有引擎，碼 4 不重設任何東西。`set_pred_async` 只回碼（0、1、2），沒有快照；`pred_pending`、`pred_catch_ups` 是只讀的查詢，碼 1 或 4，4 也不重設。
- **共用部分的三個函式**（`engine_share`、`engine_new_shared`、`shared_free`，§5.4）：`share` 回 1（NULL）或 3（引擎沒有載入 n-gram 模型，沒有東西可共用）；`new_shared` 的碼同 `new_packs`（1：`shared` 或 `out` 為 NULL、遮罩非 0 而 `packs_dir` 為 NULL；2：排列或遮罩超出範圍、`packs_dir` 不是 UTF-8；3：讀不了或解析不了某個檔；4：內部錯誤）。非 0 時 `*out` 一律是 NULL。
- **回傳快照的設定函式**：碼 1、2、4，成功回 0 與快照（`handled` 1、`commit` 空，除非這次設定結束了一個英文段而讓組字區到達第 128 個單位，那時 `commit` 是送出的整串）。
- **不回輸出的函式**（`set_punctuation`、`set_left_context`、`set_learning`、`set_learning_read`、`learning_*`、`rerank_levels`）：只有碼，沒有快照。`set_left_context` 收到不是 UTF-8 的字串回 2 並清掉前文；NULL 或空字串表示沒有前文。核心拿前文做三件事：結尾 ≤ 2 個漢字當 n-gram 的歷史詞與學習的鍵；最後 64 個字元裡兩個都是漢字的相鄰字元對集合給解碼的前文重現項（`docs/spec/decoder.md` §4.6，不保存原文）；會意模型宣告的前文長度，或結尾的英文詞，給重排與英文表。這些都不經 C ABI 回傳。

### 4.3 碼 4 之後

- 解碼、載入、設定、重排工作與按鍵這一類呼叫回 4 時，引擎自動 `reset`（丟棄模式）：組字區、固定詞與前文清空，語言模型、設定與 ASCII 狀態保留，之後的輸出和新建、載入相同模型、使用相同設定的引擎相同。`set_profile` 回 4 時新的設定保留，只丟棄組字（設定是殼的意圖，組字才可能只改一半）。
- 不重設的例外：`shanjie_rerank_run`、`shanjie_pred_run`（沒有引擎）；沒有改任何狀態的函式（`rerank_levels`、`learning_status`、`pred_pending`、`pred_catch_ups`）；`set_punctuation`、`set_left_context`、`set_learning`、`set_learning_read`、`learning_open`、`learning_clear`（沒有組字狀態在半路上）。
- panic 一律變成碼 4，不會穿過 C 邊界。

## 5. 所有權與執行緒

### 5.1 輸出

- 非 NULL 的 `ShanjieOutput*` 由呼叫端用 `shanjie_output_free` 釋放，恰好一次。輸出自己擁有字串與候選陣列的副本，有效期到釋放為止，不受之後的 `key`、`reset`、`set_*`、`load_lm`、`engine_free` 影響。
- `shanjie_engine_free(NULL)`、`shanjie_output_free(NULL)`、`shanjie_rerank_free(NULL)`、`shanjie_pred_free(NULL)`、`shanjie_shared_free(NULL)` 什麼都不做。重複釋放、或釋放不是核心配置的指標，是未定義行為。
- 殼收到輸出後，在同一個呼叫裡複製成 Swift `String` 並立刻釋放，不保留輸出指標。

### 5.2 引擎

- 引擎 handle 不是 thread-safe：同一時間只能有一條執行緒在用它（殼裡是 IMK 主執行緒）。
- 建立（`shanjie_engine_new*`、`shanjie_engine_new_shared`）與 `load_*` 可以在另一條執行緒做完，再把整個 handle 交給之後使用它的執行緒；交接之後原本的執行緒不再碰它。
- `shanjie_engine_free` 可以在任何一條執行緒呼叫，只要沒有別的呼叫同時在用這個 handle；之後不得再用這個 handle。
- 不帶引擎的呼叫可以在任何執行緒：`shanjie_rerank_run`、`shanjie_rerank_free`（§5.3）、`shanjie_pred_run`、`shanjie_pred_free`（§5.5），以及 `shanjie_engine_new_shared`、`shanjie_shared_free`（§5.4）。
- 依據：`Engine` 是 `Send`（`ffi.rs` 與 `core/tests/engine_share.rs` 的編譯期斷言）；`core/tests/engine_share.rs` 與 `ffi.rs` 的 `share_and_new_shared_through_the_c_abi` 都在另一條執行緒建引擎、交回原本的執行緒打字。

### 5.3 重排工作

- `rerank_take` 交出上一次改變留下的工作（只交一次；沒有工作時回 0 且 `*job` 為 NULL）。交出的每個工作由殼恰好 `rerank_free` 一次。
- 工作只放擁有的資料（字串、分數、範圍、世代號、設定、模型），不借用引擎，所以引擎釋放之後工作仍可 `run` 或 `free`。
- `rerank_run` 可在任何執行緒呼叫，不能取消；之後的改變只會讓結果作廢。每次 `run` 開頭先清掉前一次的結果，所以 `run` 回 4 時不留任何結果（連之前那次 run 的也沒有）。
- `rerank_apply` 在引擎的執行緒、`run` 回傳之後呼叫；不釋放工作；同一個工作再 apply 一律回 5。
- 未定義行為：同一個工作 `free` 兩次、`free` 之後再 `run` 或 `apply`、`free` 不是 `rerank_take` 交出的指標、同一個工作同時在兩個執行緒使用（`run` 進行中同時 `apply` 或 `free`）。
- 過期：只有會重新解碼的改變讓結果作廢（完成音節、刪除、選字、預測列選字、標點、⌘⌫ 遺忘、改變解碼的設定、換模型、選字記憶的開檔與清除、切換 `set_learning_read`）；不重新解碼的鍵（游標移動、未完成的注音符號、進入預測列、直通鍵）、`set_learning` 與未改變值的 `set_learning_read` 不讓結果作廢。送出時還沒套用的工作作廢。細節見 `docs/spec/semantic-rerank.md`。
- 工作與結果內含候選文字：不寫進任何紀錄（含指標），`load_tinylm` 的路徑也不寫。

### 5.4 共用部分的 handle

- 用途：切換詞包時建新引擎不再重讀模型檔，也不再重建常開的詞庫。`shanjie_engine_share` 在引擎自己的執行緒取出可共用的部分（只複製參照，不讀檔，微秒級）；`shanjie_engine_new_shared` 在任何執行緒用它建新引擎；`shanjie_shared_free` 釋放。做法和重排工作相同：取出在引擎的執行緒、使用在任何執行緒、handle 不借用引擎。
- 內容（`engine::Shared`）：n-gram 模型（內含的通語 `.sjlm`、辨類 `classes.sjc`、承接 `kn.sjkn` 與兩張連文表 `trigram*.sjt3` 皆為唯讀 mmap）、會意的小模型（其 `tinylm.sjtl` 為唯讀 mmap）、常談的表（其 `.sjlm` 為唯讀 mmap）、數字表、英文後接詞表（後四樣來源引擎有載入才有），讀音表，常開的詞庫（主詞庫：基底、疊加層、變調層、名單層，不含詞包列與重排保護詞）、它封頂後的結果（連同預測索引與數字合法表的主詞庫部分，建好之後才有），以及資料目錄的路徑。全部是建好後不變的資料，所以來源引擎釋放之後仍可使用；`Send + Sync` 來自欄位的型別，沒有新增 `unsafe impl`：上述唯讀映射檔皆經同一個 `mmap::Mapped`（它的 `unsafe impl Send + Sync` 只讀不寫）進到模型、常談表與小模型裡；會意在 Apple 平台的可清除記憶體狀態全在 `Mutex` 裡（只有整數），`Send + Sync` 來自欄位型別。會意模型檔在小模型活著的期間一直映射著（handle 與用它建的引擎都算），所以那段時間檔案不可原地改寫或截斷（`docs/spec/models.md` §2.2）。
- 讀音表只在來源引擎與新引擎的詞包列都沒有單音節讀音的列時沿用（讀音表只讀單音節讀音下的單字詞，鍵是音節編號，詞包的音節編號接在基底之後）；否則照 `load_lm` 從詞庫與檔案重建。出貨的五個詞包都沒有單音節的列（`core/tests/engine_share.rs` 斷言）。
- `new_shared` 的結果等同 `new_packs`（資料目錄是來源引擎的）之後接 `load_lm`、`load_tinylm`、`load_colloquial`，輸出逐鍵相同（`core/tests/engine_share.rs`）。它建的只有詞包那一層（`docs/spec/lexicon-and-packs.md` §1.5）：詞包層、層的封頂、預測索引與數字合法表的層部分、數字後接詞裡被層改掉的詞；常談的 k 直接讀引擎自己帶層的詞庫；中英混合詞表、降權表與重排保護詞對疊好的詞庫重做。
  - 讀的檔：啟用的詞包檔（整檔讀進一份暫時的文字，引擎交出之前釋放；層記著封頂與常談 k 要的資料，不留詞包文字）、`demote.tsv`、`variant-order.tsv`、`rerank-protect.tsv`、`mixed-words.tsv`、`word-boost.tsv`（選用，`docs/spec/decoder.md` §4.8：每次都重讀；位元組和來源引擎讀到的相同時沿用它檢查過的表，不同時重新檢查格式並逐行讀 `mcbpmf-data.txt`、`overlay-add.tsv`、`names-add.tsv` 重新檢查；檔案不見就沒有這一項，有一列不成立回 3）與 `std-exempt.tsv`（讀音表沿用時也讀一次並解析）。
  - 不讀的檔：模型與表（上面列的），以及常開詞庫與封頂用的四個檔 `mcbpmf-data.txt`、`overlay-add.tsv`、`sandhi-add.tsv`、`names-add.tsv`。所以取出共用部分之後這四個檔壞掉或不見，`new_shared` 不會發現（從檔案建的 `new_packs`，與 `load_lm` 重新封頂時，照舊逐行讀 `overlay-add.tsv`、`names-add.tsv`）。
  - 例外：讀音表不能沿用而要重建時（上一條），重建照 `load_lm` 的做法逐行讀 `mcbpmf-data.txt`，讀不了回 3。出貨的詞包不會走到這裡。
  - 詞包檔不得有 `colloq` 列（第三聲常談列）：層的建構遇到就失敗，回 3（`docs/spec/lexicon-and-packs.md` §1.5）。
- 全有或全無：每一步都成功才回 0；任何一步失敗回非 0、`*out` 是 NULL，已建好的部分全部丟掉，不會交出「有詞庫、沒有模型」的引擎。這一點和從檔案建不同（那條路的 `load_lm`、`load_tinylm`、`load_colloquial` 各自失敗時引擎仍留著）。所以回 0 時，handle 裡有的每一樣在新引擎上都算載入成功。
- 新引擎的狀態和 `new_packs` ＋ 三個 `load_*` 都成功之後相同：設定都是核心預設值，選字記憶沒有開檔；殼照現在把每一個設定重送一遍。輸出（解碼、候選、預測）和同一個遮罩從檔案建的引擎逐鍵相同（`core/tests/engine_share.rs`）。
- 所有權：`share` 交出的每個 handle 由呼叫端恰好 `shanjie_shared_free` 一次。同一個 handle 可以給好幾次 `new_shared` 用，一次一個呼叫。`shared_free` 只能在用它的每一個 `new_shared` 都返回之後呼叫。
- 未定義行為（不做執行期檢查，和 §5.3 同一種寫法）：`new_shared` 還在進行時釋放它用的 handle、同一個 handle 釋放兩次、釋放之後再拿去 `new_shared`、釋放不是 `shanjie_engine_share` 交出的指標。
- 裡面沒有使用者輸入：沒有前文、組字、選字記憶、候選文字；只有模型、表與資料目錄的路徑。路徑不寫進任何紀錄。
- Rust API 同名：`Engine::share()`、`Engine::new_shared()`。評測 CLI 與重播不用它們。

### 5.5 預測列工作

預測列的背景算法（`docs/spec/prediction.md` §12）。所有權、執行緒與碼照 §5.3 的重排工作；差別只在下面幾條。

- 函式：`shanjie_engine_set_pred_async(engine, on)`（碼 0／1／2，沒有快照；`on` 只能是 0 或 1，預設 0）、`shanjie_engine_pred_take(engine, **job)`、`shanjie_pred_run(job)`、`shanjie_engine_pred_apply(engine, job, **out)`、`shanjie_pred_free(job)`、`shanjie_engine_pred_pending(engine, *pending)`、`shanjie_engine_pred_catch_ups(engine, *count)`。型別 `ShanjiePredJob` 對 C 不透明。
- `set_pred_async` 關著（預設）時，這一組函式都用不到，`key`、`pick`、`rerank_apply` 的輸出和之前逐位元組相同。打開時，這三個呼叫不在呼叫裡算預測列，輸出的預測列是空的（`candidate_count` 0）；輸出結構沒有加欄位。
- `pred_take` 交出上一次規劃留下的工作，只交一次；沒有工作時（沒規劃過、這一列不需要查詢、已經取走、或之後列被清空、補算或重新規劃）回 0 且 `*job` 為 NULL。
- 工作只放擁有的資料與 `Arc`（查詢說明、模型狀態、數字與英文的表與快取），不借用引擎，所以引擎釋放之後仍可 `run` 或 `free`。`run` 不碰引擎，可在任何執行緒、不能取消；每次 `run` 開頭先清掉前一次的結果，回 4 時不留結果。
- `pred_apply` 在引擎的執行緒、`run` 回傳之後呼叫，不釋放工作。回 0 時附快照（`handled` 1、`commit` 空，含這一列）。回 5（`*out` 為 NULL、什麼都不改）：沒有結果、這份工作已經不是「還欠著」的那一份（它讀的東西變了、列已被按鍵或設定同步補算、列被清空或重新規劃）、同一個工作已經套用過。回 5 時殼什麼都不畫：畫面由讓它過期的那個呼叫的輸出決定。
- `pred_pending`：`*pending` 為 1 表示預測列還欠著（規劃過，之後沒被套用、補算或清空），否則 0。殼在一個呼叫沒取到新工作時用它分辨「等的那一列還會來」和「不會有列」。
- `pred_catch_ups`：`*count` 是引擎建立以來，按鍵、`pick` 或設定自己補算還欠著的列的次數（診斷用，殼的計時紀錄讀它）。
- 補算（`docs/spec/prediction.md` §12.4）：過了「進入列的按鍵」之後的每一個鍵、窗關著的 `pick`，以及改了列讀的東西卻保留列的設定，遇到還欠著的列時先用呼叫前的狀態同步算完，這份工作之後套用回 5。直通鍵與被核心吃掉的鍵（規則 1o）不補算，列仍欠著。清空列的呼叫（`set_prediction`、`set_profile`、提交…）直接結束欠著。
- 工作與結果內含打出來的文字：不寫進任何紀錄（含指標）。

## 6. 呼叫順序與預設值

### 6.1 順序約定

- `load_lm` 在啟動時載一次，此時組字區是空的；它不重算目前的顯示，下一次組字改變才用新模型解碼。成功的 `load_lm` 會丟掉小模型與依賴舊模型的快取，所以 `load_tinylm` 要在它之後呼叫。
- `load_colloquial`（常談表）與 `load_lm`、`load_tinylm` 的先後無關；它會讓進行中的重排工作作廢。
- 語意校正強度（`set_rerank_level`）在沒有小模型時也記下；`load_lm`、`load_tinylm` 保留它。殼在每次建引擎、`load_tinylm` 之後送一次存起來的強度。
- 設定函式在每次建立引擎之後都要呼叫一遍（重建的引擎一律從核心預設值開始）；`set_left_context` 在可能開始組字的鍵之前呼叫（沒有修飾鍵或只有 Shift 的字元鍵而且不在組字中；不是每個鍵），核心在送出、重設、碼 4、規則 22 直通之後自己清掉前文；沒有先呼叫就在空組字區開始組字時（例如 Ctrl+\、Backspace 刪到空之後），核心在這個鍵進來時把前文清掉，舊前文不會用在新的組字上；`set_learning` 由殼在每個按鍵之前取樣隱私閘門後呼叫。
- 換排列、換詞包（建立時的參數）要建另一個引擎；詞包的詞在建立時疊在常開的詞庫上（`docs/spec/lexicon-and-packs.md` §1.5），開關在引擎生命期內固定。換詞包時可以先在引擎的執行緒 `share`，在另一條執行緒 `new_shared`（§5.4），新引擎建好後再釋放舊的；`new_shared` 回 0 的引擎已經載入了模型、小模型與常談表（handle 裡有的），不必再呼叫 `load_*`，設定照樣要重送。
- `set_profile` 在載入語言模型之前設定也會被記住，載入後生效。

### 6.2 建立時的預設值

| 設定 | 預設 |
|---|---|
| profile | 0（聊天） |
| `set_demote` | 1 |
| `set_prediction` | 1 |
| `set_candidate_vertical` | 0（橫排） |
| `set_key_scheme` | 0（現行規則；1 是微軟注音的按鍵習慣，只有 Windows 版的文字服務呼叫） |
| `set_vertical_expand` | 0（關閉；1 允許 `key_scheme` 1 的直排候選窗在 `candidate_total > 9` 時以 `Tab` / `Shift+Tab` / `→` 展開為三欄 3×9，最多 27 項） |
| `set_punct_layout` | 0（蘋果注音的標點鍵；1 是小麥注音的排列，`docs/spec/keys-and-composition.md` §8.1，只有 macOS 的殼呼叫） |
| `set_half_punct` | `0`（`uint32_t` 27 位元遮罩；`SHANJIE_HALF_PUNCT_DEFAULT_MASK = 0x006099FFu`、`SHANJIE_HALF_PUNCT_ALL_MASK = 0x07FFFFFFu`；未定義位元回 2 且狀態不變；回傳快照 `handled = 1`、`commit = ""`；只有 macOS 的殼呼叫，`docs/spec/keys-and-composition.md` §8.1） |
| `set_abbreviation` | 0 |
| `set_candidate_length_cap` | 0 |
| `set_english` | 0 |
| `set_english_overwrite` | 1 |
| `set_english_key_order` | 1 |
| `set_english_reversal_guard` | 1 |
| `set_english_auto` | 1（沒有 `english.tsv` 時不生效） |
| `set_fuzzy` | 0 |
| `set_tone3` | 1（三聲變調與口語變調，一個開關；`docs/spec/decoder.md` §6.6、§8.7） |
| `set_ascii` | 0 |
| `set_rerank` | 0 |
| `set_rerank_level` | 1（標準） |
| `set_pred_async` | 0（預測列在呼叫裡算；只有殼打開，`docs/spec/prediction.md` §12.2） |
| `set_learning` | 0（失敗時關閉：沒有明確開就不學） |
| `set_learning_read` | 1（允許解碼、候選窗、預測列與重排讀取記憶體中的學習資料；0 遮蔽所有讀取路徑而不清除記憶體） |
| 標點候選表 | 核心內建的預設表（`set_punctuation` 成功後才換） |

殼不依賴這些預設值：它把自己持有的值每次都送出。

## 7. 隱私與錯誤處理

- 每個匯出函式包在 `guard`（`catch_unwind` 加靜音的 panic hook）裡；`ffi.rs` 有 `#[cfg(panic = "abort")] compile_error!`，把 release 設定改成 abort 時建置失敗。
- 靜音 hook 用 `std::sync::Once` 在第一次呼叫匯出函式時安裝（`|_| {}`），不在 `Engine::new` 裡裝，所以引擎單元測試仍保有 panic 訊息。hook 是行程全域的，會取代宿主行程原有的 hook；輸入法行程只有這個函式庫，所以沒有影響，呼叫匯出函式的測試都在子行程裡跑，免得影響同一個測試執行檔裡別的測試。
- 錯誤只有碼，沒有文字。錯誤訊息與 stderr 不得含任何輸入或資料內容（讀音、組字、候選）。引擎與 FFI 不用 byte 位移切 `str`（用 `char_indices` 或已知邊界）；建 `CString` 失敗走碼 4、不 `unwrap`；裝著輸入文字的型別（`ShanjieKey`、`Key`、`Output`、`Engine`、重排工作）不 `derive(Debug)`；`expect`、`assert`、`unreachable` 只用靜態字串。
- 給殼的規則（寫在標頭開頭）：輸出的內容是輸入，不得傳給 `NSLog`、`print`、`debugPrint`、`dump`、`os_log` 或任何紀錄；`fatalError`、`precondition` 的訊息不得內插輸入文字；語言模型與小模型的路徑、重排工作與它的指標也不寫進紀錄。

## 8. 資料目錄

`shanjie_engine_new`／`_new_packs` 的 `data_dir` 與 `load_lm` 的模型旁邊必須有的檔，缺一個或格式錯都回 3（細節在 `docs/spec/lexicon-and-packs.md`、`docs/spec/models.md`、`docs/spec/decoder.md`）：

- 建立時：`mcbpmf-data.txt`、`overlay-add.tsv`、`sandhi-add.tsv`、`names-add.tsv`、`variant-order.tsv`、`demote.tsv`、`rerank-protect.tsv`。疊加層依 `overlay-add.tsv`、`sandhi-add.tsv`、`names-add.tsv`、啟用的詞包這個固定順序接起來（前一份沒有結尾換行就補一個）。
- `load_lm`：再讀一次 `overlay-add.tsv`、`names-add.tsv`（這兩個逐行串流）、`demote.tsv`、`variant-order.tsv`（建構之後被移走也是 3）、`std-exempt.tsv`（`rerank-protect.tsv` 只在建立時讀，`load_lm` 不再讀）；模型檔旁必須有 `classes.sjc`；有選用的 `kn.sjkn`、`trigram.sjt3`、`trigram-chat.sjt3` 時，壞了或與模型不配對就整個載入失敗（缺哪張只關哪個設定的那一層）。
- 選用：`lexicon-core.sjlx`（主詞庫的預編譯檔，`docs/spec/lexicon-binary.md`：不存在就從上面四份文字建主詞庫；存在就唯讀映射它當主詞庫，任何一條檢查不成立、檔頭記的來源檔大小和資料目錄的不同、建檔設定不同都回 3，不退回文字。四份文字照舊必須在：建立時要比它們的大小，`load_lm` 與讀音表要讀。映射期間（引擎，或還沒釋放、可以活得比引擎久的 `ShanjieShared`、`ShanjiePredJob`，以及帶常談項的 `ShanjieRerankJob` 仍持有映射時）檔案不可原地改寫或截斷，換檔一律整個改名換上。函式與參數不變）、`predidx-core.sjpi`（預測索引主詞庫部分的預編譯檔，`docs/spec/prediction-index-binary.md`：不存在就照舊在 `load_lm` 時建；存在就在 `load_lm` 時唯讀映射，任何一條檢查不成立、綁定的 `lexicon-core.sjlx`、模型或封頂不同，或主詞庫不是映射來的，`load_lm` 回 3，不退回建表。映射期間的規則同 `lexicon-core.sjlx`。函式與參數不變）、`digits.tsv`（缺或壞時數字層靜靜關閉）、`mixed-words.tsv`（缺或壞時沒有中英混合詞：候選清單的那一項、解碼器裡的混合詞、Shift＋字母的切分與預測列都沒有，`docs/spec/english-mixed.md` §5.7）、`english.tsv`（缺或壞時完成鍵上不比較英文或注音，`docs/spec/english-mixed.md` §16.5）、`english-next.tsv`（不存在就關閉；存在卻讀不了或解析失敗回 3，免得出貨錯誤讓功能無聲消失）、`word-boost.tsv`（指定詞加分表，`docs/spec/decoder.md` §4.8：不存在就關閉；存在卻讀不了、或有一列不成立（格式、重複、層欄、不在它寫的那一層）回 3。只在建立時讀，`load_lm` 不再讀；檢查層的時候逐行讀 `mcbpmf-data.txt`、`overlay-add.tsv`、`names-add.tsv` 裡用得到的檔）。
- 詞包：`new_packs` 的 `packs` 是位元遮罩（1 動漫與遊戲、2 經典台詞、4 資訊與 AI、8 迷因與實況用語、16 美妝與保養；檔案 `acg-add.tsv`、`quotes-add.tsv`、`it-add.tsv`、`meme-add.tsv`、`beauty-add.tsv` 依這個順序讀）。遮罩有未定義的位元、layout 超出範圍、路徑不是 UTF-8 回 2；`packs` 非 0 而 `packs_dir` 為 NULL 回 1；檔案存在卻讀不了或解析失敗回 3；檔案不存在就什麼都不加（引擎和沒有詞包時逐位元相同）。詞包的詞怎麼計分見 `docs/spec/lexicon-and-packs.md`。

## 9. 驗證

- **`core/src/ffi.rs` 的單元測試**：
  - R2 panic：用子行程跑（`std::process::Command` 執行 `current_exe()`，以環境變數指定子測試，並加 `--nocapture --exact`，否則 libtest 會攔下輸出，測試變成空包彈）。子行程經 `shanjie_engine_key` 輸入一段標記字串，觸發 `#[cfg(test)]` 的注入點，panic payload 含該標記。斷言：回傳碼 4、`*out` 為 NULL、子行程真正的 stdout 與 stderr 都不含標記、下一鍵回傳 0 且組字區為空。
  - 正向對照：同一個子行程改用預設 hook 時 stderr 必須看得到標記；看不到就代表測試沒測到東西。
  - 經 C ABI 的重播：子行程裡經 C ABI 跑完前 20 列（`c_abi_replay_20_rows_prints_only_harness_lines`），結果與按鍵重播測試相同；子行程的 stdout、stderr 除了 libtest 自己的 harness 行之外沒有其他內容，也不含任何一列的句子或讀音。
  - 兩個 free 函式傳 NULL 不崩潰；各種錯誤碼的情境回傳正確的碼且 `*out` 為 NULL。
  - 共用部分（§5.4）：`share_and_new_shared_through_the_c_abi`（子行程；`share` 的碼 1、3，`new_shared` 的碼 1、2、3（壞的詞包檔）且 `*out` 為 NULL；資料目錄的複本上移走 `std-exempt.tsv` 之後遮罩 0 與 29 都回 3、沒有引擎，放回去之後同一個 handle 回 0 而且打得出字；來源引擎釋放之後仍建得出；另一條執行緒 `new_shared` 的同時來源引擎在原本的執行緒打字）。輸出和從檔案建的引擎逐鍵相同、哪幾樣共用、讀音表何時重建，見 `core/tests/engine_share.rs`。
  - 各族的碼：`child_lm`（`load_lm` 的碼 1、2、3，失敗時保留原本的模型，`reset` 保留模型與設定）、`rerank_codes_through_the_c_abi`（`load_tinylm`、`set_rerank`、take／run／apply 的所有 NULL 組合、沒有工作時 NULL、還沒 run 就 apply 回 5、同一個工作再 apply 回 5、apply 注入 panic 回 4、引擎釋放後工作仍可 run 與 free）、`r2_rerank_run_panic_is_silent`（第二次 run 在注入點 panic 回 4，不留結果，apply 回 5）、`pred_codes_through_the_c_abi`（`set_pred_async` 的碼、`pred_take`／`pred_run`／`pred_apply`／`pred_free` 的 NULL 組合、預設關時沒有工作、打開後輸出沒有列而套用後的列等於同步模式、Tab 補算後工作過期回 5 且補算次數加一、重新規劃後舊工作過期、`pred_run` 與 `pred_apply` 注入 panic 回 4、引擎釋放後工作仍可 run 與 free）、`rerank_level_through_the_c_abi`（強度的碼與遮罩）、`english_codes_through_the_c_abi`（含 `set_ascii`）、`fuzzy_codes_through_the_c_abi`、`candidate_vertical_through_the_c_abi`、`digits_through_the_c_abi`、`expand_and_pick_through_the_c_abi`、`half_punct_through_the_c_abi`。
- **C 標頭冒煙測試**（`core/tests/c/abi_smoke.c`）：`cargo test` 只從 Rust 呼叫匯出函式，看不到標頭與 Rust 結構是否一致，所以要用 C 編譯器實際編譯、連結一次。驅動程式只 include `shanjie.h`，參數是資料目錄（第二個參數是語言模型路徑，第三個是學習資料夾）：
  - 兩種排列各做一次：`shanjie_engine_new` 回 0；依排列送出「你好」的按鍵（標準 `s u 3 c l 3`、倚天 `n e 3 h z 3`），每鍵都 `shanjie_output_free`；Enter 之後 `handled == 1`、`commit` 是「你好」、`preedit` 是空字串、`cursor_utf16 == 0`、`candidate_count == 0`、`candidates == NULL`、`candidate_selected == -1`；再送 `ㄋㄧˇ` 和空白鍵，候選已開（`candidate_count` 在 1–9、`candidates[0]` 不是 NULL、`candidate_selected == 0`）；`shanjie_engine_reset(e, 1, &o)` 之後 `commit`、`preedit` 都是空字串；`shanjie_engine_free(e)`，最後對 `shanjie_engine_free(NULL)`、`shanjie_output_free(NULL)` 各呼叫一次。
  - 有語言模型的檢查（編號 301–317：`load_lm`、`set_profile`、`reset` 保留模型；820–826、870–877：`set_abbreviation` 與 `set_candidate_length_cap` 的回傳碼及預測列重算；860–867：`set_punct_layout` 與 `reset` 模式 2、3）、選字記憶（501–526，含 `set_learning_read` 的 NULL／無效值／0／1，518–521 要第三個參數）、重排（901–918：沒有 n-gram 時 `load_tinylm` 回 3、NULL 回 1、不存在的檔案回 3；`rerank_free(NULL)`）、預測列工作（919–928：`pred_take`、`pred_run`、`pred_apply` 的 NULL 組合與沒有工作時 NULL、`set_pred_async` 的 0／1／2、`pred_pending` 與 `pred_catch_ups` 的值與 NULL、`pred_free(NULL)`）、強度（951–960）、常談表（961–963）、模糊輸入（1101–1107：位元超出回 2 且 `*out` 為 NULL）、共用部分（1201–1215：沒有模型時 `share` 回 3、NULL 回 1、`new_shared` 的碼 1 與 2 且 `*out` 為 NULL、來源引擎釋放後建出的引擎打得出「你好」、詞包檔不存在時照樣建成、`shared_free(NULL)`）、部分符號使用半形（1216–1226，`run_half_punct`：`SHANJIE_HALF_PUNCT_*` 常數、`shanjie_engine_set_half_punct` 的 NULL 與無效位元回傳碼、`` Shift+` `` 出 `~` 與恢復 `0` 後出 `～`）。
  - 全部通過時 exit 0；任何一項不符時只印項目編號（不印任何字串內容）並 exit 1。
  - 新增欄位與介面驗證（`run_w8_core`，編號 1301–1342）：`active_span_utf16_start`／`active_span_utf16_len`、`shanjie_engine_set_vertical_expand` 與 `shanjie_engine_page`。
  - 指令（repo 根目錄，`$T` 是暫存目錄；CI 在 macOS runner 上做同樣的事，另加 `--locked`，並先檢查擷取的連結參數不是空的，因為 macOS 的 `cc` 不帶這些旗標也能連結）：

    ```sh
    cargo build --release --locked -p core
    cc -std=c11 -Wall -Wextra -Werror -Icore/include core/tests/c/abi_smoke.c target/release/libcore.a \
      $(cargo rustc --color never --release -p core --crate-type staticlib -- --print native-static-libs 2>&1 | sed -n 's/.*native-static-libs: //p') \
      -o "$T/abi_smoke"
    "$T/abi_smoke" data/lexicon data/lm/bigram.sjlm
    "$T/abi_smoke" data/lexicon data/lm/bigram.sjlm "$T/learn"
    ```

    連結參數以 `--print native-static-libs` 實際印出的為準（macOS 上印出 `-lSystem -lc -lm`，連結器會警告重複的 `-lSystem`，無害）；`--color never` 是因為 CI 設了 `CARGO_TERM_COLOR=always`，不關掉的話最後一個旗標會接上色碼而連結失敗。
  - 反向檢查：把 `shanjie.h` 裡 `ShanjieOutput` 的 `commit` 和 `preedit` 兩個欄位對調後重新編譯，驅動程式必須失敗；檢查完把標頭還原。
  - 這個測試不在 `cargo test` 裡；CI 的「C header smoke test」步驟跑它。
- **按鍵到輸出的行為**：`core/tests/engine*.rs`，見 `docs/spec/keys-and-composition.md`。

## 10. 已知限制

- 沒有 ABI 版本號與功能探測；相容只靠同一次建置。
- panic hook 是行程全域的；把核心嵌進別的宿主行程時會取代宿主的 hook。
- 引擎 handle 不是 thread-safe，由呼叫端保證同一時間只有一條執行緒在用；重排工作（§5.3）與共用部分 handle（§5.4）的未定義行為不做執行期檢查。
- 標頭是人讀的註解，沒有機器可讀的 ABI 描述；一致性靠 `ffi.rs` 的測試、C 冒煙測試與審查。
- `ffi.rs` 的 `shanjie_engine_new_packs` 文件註解只寫了位元 0 與 2，漏了經典台詞（值 2）；以標頭為準。
