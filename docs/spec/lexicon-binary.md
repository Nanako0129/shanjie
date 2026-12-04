# 主詞庫預編譯檔（`lexicon-core.sjlx`，格式 `SJLX0001`）

主詞庫（基底 `mcbpmf-data.txt`、`overlay-add.tsv`、`sandhi-add.tsv`、`names-add.tsv`，套過 `variant-order.tsv`；`docs/spec/lexicon-and-packs.md` §1.1）可以預先編成一個二進位檔，執行時唯讀映射，不再從文字建。文字仍是唯一的來源：這個檔不進版控，建 App 與 Windows 安裝程式時用評測 CLI 從要出貨的那幾份文字建。程式在 `core/src/lexbin.rs`（格式、建檔、驗證）與 `core/src/lib.rs`（`Core` 的儲存）。

## 1. 誰建、誰讀

- **建**：`shanjie-eval lexbin build --out <檔> [--lexicon <資料夾>]`（§7）。用和執行時同一段程式（`engine::load_lexicon_core_text`，名單層開、目前的 neutral delta）從文字建好主詞庫，再寫成檔。
- **讀**：引擎建主詞庫時（`engine::load_lexicon_core`）資料目錄裡有 `lexicon-core.sjlx` 就映射它（§5）；沒有就照舊從文字建。評測 CLI 與 `shanjie-replay` 的 `--lexicon-bin <檔>` 強制映射指定的檔。
- 從文字建的主詞庫也存成同一種影像（只在記憶體，`Core::from_parts`；檔頭的雜湊欄位留零，不花時間算），所以兩條路讀表的程式完全相同；差別只在位元組來自配置的記憶體還是映射的檔。影像一次配到最終長度，建置的表邊寫邊釋放（寫完一段就放掉那張表）。文字超過影像的上限（§4.3：音節名個數、`manual`／`variants`／`overlay_extra` 的列數、異體列 `less`／`more` 的字串長度、手動詞的字數、手動列與異體列讀音的音節數（讀音含 64 個以上的 `-` 就拒絕）；影像總長超過 `MAX_FILE`（64 MiB）時回 `Size`）時，文字建法回一般的載入錯誤（`Error::LexiconCap`，帶那一條的錯誤種類），不 panic：`Core::from_parts` 走 `lexbin::decode`，和讀檔共用同一段解碼與 `container` 的版面檢查。文字建法不跑 `validate`，所以只有 `validate` 查的不變量（例如主讀音表的讀音超過 64 個音節、音節名超過 32 位元組或含控制字元）不在文字建法裡擋，只在 `lexbin build` 與讀檔時查，那兩處會明確失敗。

## 2. 檔頭

小端序。檔頭固定 544 位元組：

| 位移 | 長度 | 內容 |
|---|---|---|
| 0 | 8 | 魔術字 `SJLX0001` |
| 8 | 4 | 格式版本，必須是 1 |
| 12 | 4 | 建檔工具版本字串的長度（≤ 64） |
| 16 | 64 | 建檔工具版本字串（ASCII 可見字元或空白，`shanjie lexbin <crate 版本>`），其後補零 |
| 80 | 200 | 五個來源檔（依序 `mcbpmf-data.txt`、`overlay-add.tsv`、`sandhi-add.tsv`、`names-add.tsv`、`variant-order.tsv`）各 40 位元組：大小（u64）、SHA-256 |
| 280 | 4 | 含名單層：0 或 1 |
| 284 | 4 | 保留，0 |
| 288 | 8 | 第三聲常談列的 neutral delta（f64 的位元；有限且 ≥ 0） |
| 296 | 4 | `base_pool`（基底列之後的字串池長度） |
| 300 | 4 | 保留，0 |
| 304 | 208 | 13 段各 16 位元組：位移（u64）、長度（u64） |
| 512 | 32 | 內容雜湊（§3） |

不寫時間戳，雜湊表的走訪順序不進檔：同樣的輸入建兩次逐位元組相同。

## 3. 內容雜湊

整份檔案的 SHA-256，算的時候檔頭的雜湊欄位（512–543）當成零，檔頭也算在內（`eval::sha256_zeroed`，不複製檔案）。雜湊只防意外損壞，不是安全控制：能寫檔的人就能重算雜湊，所以雜湊相符不讓任何結構檢查略過（§4）。

## 4. 段與驗證

### 4.1 段（固定版面）

段數與順序在一個格式版本裡固定。第一段從檔頭結尾（544，已是 8 的倍數）開始，每一段的位移等於上一段結尾往上對齊到 8，補齊的位元組是零，最後一段剛好結束在檔尾，每段長度是元素大小的整數倍：重疊、空隙、尾端多餘的位元組都不可能出現。字串清單的元素大小記為 1，內容是一個接一個的「u32 長度＋UTF-8 位元組」。

| # | 段 | 元素 | 來源（`CoreParts` 的欄位） | 出貨資料 |
|---|---|---|---|---|
| 0 | `syl_names` | 字串清單 | `syl_names`（音節名，編號是位置） | 1,417 個，17,581 B |
| 1 | 常談音節名 | 字串清單 | `colloq_syls` 的鍵依值排序（編號接在 `syl_names` 之後） | 2 個，24 B |
| 2 | `key_pool` | u32 | `key_pool`（主讀音的鍵在前、常談讀音的鍵在後） | 4,999,668 B |
| 3 | `readings` | 12 B（`key_off`、`key_len`、`start`） | `readings` | 5,227,452 B |
| 4 | `ents` | 16 B（`off`、`len`、分數 f64 的位元） | `ents` | 8,627,312 B |
| 5 | `words` | 位元組 | `words`（字串池） | 4,331,293 B |
| 6 | `by_word` | u32 | `by_word` | 2,073,516 B |
| 7 | `manual` | 字串清單，兩個一組 | `manual`（詞、以 `-` 接的讀音），照 `ManualSet` 的順序 | 38 組，1,882 B |
| 8 | `variants` | u32 讀音索引＋三個字串（讀音、`less`、`more`） | `variants`，照 `variant-order.tsv` 的列序 | 35 列，1,601 B |
| 9 | `colloq` | 12 B | `colloq`（常談讀音） | 132 B |
| 10 | `main_ents` | u64，剛好一個 | `main_ents` | 8 B |
| 11 | `overlay_bits` | u64 | `overlay_bits` | 64,800 B |
| 12 | `overlay_extra` | 字串清單 | `overlay_extra` | 空 |

出貨資料（建檔時的 `data/lexicon`）的整個檔是 25,345,848 位元組。執行時由段重建的只有 `syl_ids`（由第 0 段）與 `colloq_syls`（由第 1 段，編號 S + 索引）兩個雜湊表；`max_len` 由主讀音的鍵長算出，不從檔裡讀。`Lexicon` 上的模糊輸入表照舊在第一次需要時才建。

### 4.2 檢查的順序

1. 檔頭的邊界（第 1 條）。
2. 內容雜湊（第 4 條）。
3. **每一次**都跑全部結構檢查：`Core::validate()`（第 1–3 條再查一次，然後第 5–27 條）。

只有一個驗證函式 `Core::validate()`：映射解碼後跑，`lexbin build` 寫出之前跑（建檔工具把剛建好的影像整個走一遍載入的檢查），測試裡也對從文字建的主詞庫跑（證明出貨資料過得了、驗證不比資料嚴）。從文字建的影像在記憶體裡、沒有算雜湊，所以第 4 條不在 `validate` 裡，而在讀檔時（`lexbin::parse`）於解碼之前查。驗證的成本最多 O(N log N)；配置的大小只用「段長 ÷ 元素大小」算出的數，從不用檔頭讀到的計數直接配置。「不 panic」靠這些檢查做到，不靠 FFI 的 `catch_unwind`。

### 4.3 不變量與錯誤種類

每條不成立回 `LexbinError` 的一個種類（只帶種類，不帶內容；R2）。上限：檔案 64 MiB（`MAX_FILE`，出貨檔的 2.6 倍）；音節名 32 位元組；鍵長 64；音節名個數 8,192（`MAX_SYLS`，`syl_names` 與常談音節名合計；設定時出貨資料是 1,417 + 2）；`overlay_extra`、`variants`、`manual` 各 4,096 個（建檔時出貨資料是 0、35、38）；手動詞與異體列的讀音最多 64 個音節（`-` 少於 64 個；出貨資料最多 7 個；字串長度不另設上限，只受段長限制）、異體列 `less`／`more` 的字串 256 位元組（`MAX_WORD_BYTES`＝64 個 4 位元組的字；出貨資料最長 21），手動詞最多 64 個字（字串長度同樣只受段長限制）。

| # | 不變量 | 錯誤 |
|---|---|---|
| 1 | 檔案長度在 544 與 64 MiB 之間；魔術字；版本完全等於 1 | `Size`、`Magic`、`Version` |
| 2 | 工具字串 ≤ 64 位元組、可見 ASCII，其後補零；含名單旗標 0 或 1；neutral delta 有限且 ≥ 0；保留欄位是零（五個來源檔的欄位固定在檔頭，值不檢查：載入時另和資料目錄比，§5） | `Header` |
| 3 | 固定版面（§4.1），所有算術用 u64 的 checked 運算再轉 `usize`；`main_ents` 段剛好 8 位元組 | `Layout` |
| 4 | 內容雜湊相符 | `Hash` |
| 5 | `syl_names`：至少一個；每個非空、≤ 32 位元組、合法 UTF-8、沒有 `-` 與控制字元；兩兩不同 | `SylNames` |
| 6 | 常談音節名：同樣的規則、兩兩不同、和 `syl_names` 不相交；編號 S + 索引 | `ColloqSyls` |
| 7 | S + C < `u32::MAX`（哨兵值） | `SylCount` |
| 8 | 主讀音鍵的每個編號 < S；常談讀音鍵的每個編號 < S + C | `KeyIds` |
| 9 | 鍵長 1–64 | `KeyLen` |
| 10 | 鍵剛好鋪滿 `key_pool`：主讀音在前、常談讀音在後，第一個位移是 0，每個位移是前一個加上它的長度，總和等於 pool 長度 | `KeyPool` |
| 11 | 主讀音的鍵嚴格遞增，常談讀音的鍵也嚴格遞增（解碼後的數值序） | `KeyOrder` |
| 12 | `max_len` 由最長的主讀音鍵算出 | — |
| 13 | `readings[0].start == 0`；起點嚴格遞增；最後一個起點 < `main_ents`；`main_ents` ≤ 詞條數（`main_ents` 段的值放不進 `usize` 也算） | `Readings` |
| 14 | 沒有常談讀音時 `main_ents` 等於詞條數；有的話第一個起點等於 `main_ents`、嚴格遞增、最後一個 < 詞條數 | `Colloq` |
| 15 | 整個字串池是合法 UTF-8 | `PoolUtf8` |
| 16 | 每個詞條：`len ≥ 1`；`off + len` ≤ 池長（u64）；兩端都在字元邊界；分數有限 | `Entry` |
| 17 | 每個讀音裡（主讀音與常談讀音）分數不遞增 | `ScoreOrder` |
| 18 | 詞的字數等於讀音的音節數：常談詞，以及主詞條（出貨資料的自檢顯示主詞條全部成立，所以一併檢查） | `WordLen` |
| 19 | `base_pool` ≤ 池長 | `BasePool` |
| 20 | `by_word` 每個元素 < `main_ents` | `ByWordRange` |
| 21 | `by_word` 的詞照位元組序嚴格遞增 | `ByWordOrder` |
| 22 | 完整：每個主詞條的詞都在 `by_word` 裡（每筆一次二分搜尋） | `ByWordMissing` |
| 23 | 勝出規則：`by_word` 指到的是那個詞分數最高、同分取 `off` 最小（檔案裡最前面）的詞條；和第 22 條同一趟查 | `ByWordWinner` |
| 24 | `overlay_bits` 剛好 W/64 + 1 個字，第 W 位以上全是零 | `OverlayBits` |
| 25 | `overlay_extra`：非空、合法 UTF-8、嚴格遞增、都不在 `by_word`、≤ 4,096 個 | `OverlayExtra` |
| 26 | `variants`：照表檔列序（建檔與映射都不重排）；讀音索引 < R、列的音節等於那個讀音的鍵；`less ≠ more`，兩個詞都是那個讀音的詞條；(讀音, `less`) 不重複；沒有鏈（沒有一列的 `more` 等於任何一列的 `less`）；重複與鏈用排序過的暫存副本查；≤ 4,096 列 | `Variants` |
| 27 | `manual`：字數等於音節數、每個音節都是已知的名字、那個讀音下有這個詞條、≤ 4,096 組 | `Manual` |

字串清單的長度超出段、不是 UTF-8、手動詞的字串不是兩個一組，或數量超過音節名個數與第 25–27 條的上限，或手動詞超過 64 個字、手動詞與異體列的讀音含 64 個以上的 `-`、異體列的 `less`／`more` 超過 256 位元組，在解碼時就回那一段的錯誤種類（第 5、6、25、26、27 條）。這些上限在解碼時就數、在切音節或切字之前就查（讀音與詞的字串本身只受段長限制，段長已被 `MAX_FILE` 限住），超過的部分不配置，所以解碼配置的記憶體是段長的一個小常數倍，從不由檔裡讀到的計數決定；音節名個數的上限也限住由它建的雜湊表與第一次模糊查詢才建的容錯表。

**位元組序**：小端位元組直接逐位元組比較的順序不等於數值順序（1 的位元組 `01 00 00 00` 排在 256 的 `00 01 00 00` 之後）。所有排序檢查、二分搜尋與層的 gallop 都先解碼再比（`lexbin/tests.rs` 的 `keys_are_ordered_by_number_not_by_bytes`）。

## 5. 執行時

- **映射**：`Mapped::open_bounded(path, Some(MAX_FILE))`（`core/src/mmap.rs`；這個檔新增的 `unsafe` 只有這個呼叫點，`docs/spec/privacy.md`；預測索引的預編譯檔 `predidx-core.sjpi` 另有自己的一個呼叫點，`docs/spec/prediction-index-binary.md` §5），接著 `lexbin::parse`（§4.2）。映射的乾淨頁不算 `phys_footprint`。映射由主詞庫（`Arc` 共用）持有，最後一個共用它的擁有者釋放時一起 `munmap`，不洩漏成 `&'static`。
- **留在映射裡的表**：`readings`、`ents`、`words`、`by_word`、`colloq`、`overlay_bits`、`key_pool`。每次讀一個元素就地以 `from_le_bytes` 解碼（`Core::reading`、`ent`、`by_word_at`、`pool_str` 等），不轉型成結構指標、不重解讀切片；詞的字串每次用 `str::from_utf8` 取（驗證過不會失敗；取不出時回空字串）。以前回傳 `&[Ent]` 整段的 `Lexicon::core_ent_list` 改成一次解碼一個詞條的 `core_ent(p)`。查詢路徑上沒有 `unsafe`。
- **讀音鍵**：`key_pool` 不複製到 heap。`Core::key_of`、`Lexicon::key_of`、`reading_syl_ids` 回 `KeyIds`：直接看影像位元組的唯讀視圖，逐項以 `from_le_bytes` 解碼成 u32，比較一律比數值（`docs/spec/prediction-index-binary.md` §8）；詞包層自己的讀音鍵也存成小端位元組，用同一個型別。
- **解碼到 heap 的表**：`syl_names` 與兩個雜湊表、`manual`、`variants`、`overlay_extra`。出貨資料上 `key_pool` 是 5.08 MiB（1,331,053 項），其餘解碼到 heap 的約 0.14 MiB；留在映射的其他表 20.44 MiB（`engine.rs` 的測試 `core_size::the_core_fields_of_the_shipped_data` 逐欄位加總 `len × size_of`，雜湊表用 hashbrown 的配置估計）。
- **過期與設定**：每次載入（App 也一樣）在映射與 `lexbin::parse`（雜湊、解碼、`validate`）之後，先比對檔頭的建檔設定（含不含名單、neutral delta）和這次執行的設定，不同就是詞庫載入失敗（`Settings`），不退回文字建法；再比對檔頭記的五個來源檔大小和資料目錄裡的實際大小（五次 `stat`），不同也一樣（`Stale`）。評測 CLI 與重播用 `--lexicon-bin` 時另外重算五個來源檔的 SHA-256 和檔頭比對（`SourceHash`，印出是哪一個檔）；`--lexicon-bin` 和 `--no-names` 一起用直接拒絕，和不同的 `--neutral-delta` 一起用由 `Settings` 拒絕。
- **App 不重算文字的雜湊**：bundle 裡的 `.sjlx` 與文字由 `scripts/build-app.sh` 同時產生、`scripts/check-app.sh` 核對（§7），執行時只比大小。
- **來源記錄**：`Lexicon::core_source()`／`Engine::lexicon_source()` 回 `mmap` 或 `text`。評測 CLI、`shanjie-replay` 與 `pack_switch_bench` 在 stderr 印一行 `lexicon: source=mmap` 或 `lexicon: source=text`；摘要行、`--rowstats`、`--picks` 不變。App 不為此改程式，C ABI 不變：要確認 App 走映射，看輸入法行程有沒有映射 bundle 裡的 `lexicon-core.sjlx`（`lsof -p <PID>`）。
- **分段計時**：`phase-timing` 編譯時，`new_with_packs` 的分段多出 `lexbin_map`、`lexbin_hash`（含檔頭檢查）、`lexbin_decode`、`lexbin_validate`、`lexbin_sources`（來源檔的大小或雜湊）。`pack_switch_bench phases <放了 .sjlx 的資料夾> data/packs data/lm <遮罩> <輪數>` 在 stderr 的 `laps new_with_packs` 那行印出。
- **資料目錄裡的同名項目**：`lexicon-core.sjlx` 完全不存在才走文字建法；壞掉的符號連結（`symlink_metadata` 看得到、打不開）算載入失敗，不退回文字。
- **記憶體**（1 列 `shanjie-eval --lm data/lm/bigram.sjlm --profile formal --dev 302 --limit 1`，`/usr/bin/time -l` 的 peak memory footprint，Mac、交錯 3 輪、1 分鐘負載約 3.1，不是閒置窗）：映射 95.6–95.8 MB；文字建法 130.8–131.2 MB；這個格式之前的文字建法（`d3f450ea`）117.7–119.4 MB；影像改成一次配到最終長度、邊寫邊釋放表之前的文字建法（`9b21a6bf`，影像邊寫邊倍增、最後再縮成剛好大小）150.4–150.7 MB。文字建法仍比 `d3f450ea` 高約 12 MB，沒有再拆是哪一段造成的。
- 封頂後的主詞庫、預測索引與數字合法表的主詞庫部分不在檔裡：它們依賴模型（`load_lm` 之後才有）。`load_lm` 為封頂遮罩仍逐行讀 `overlay-add.tsv` 與 `names-add.tsv`，讀音表仍讀 `mcbpmf-data.txt`，所以四份文字照舊留在 bundle 與安裝資料夾裡。

## 6. 映射期間的檔案

映射期間檔案不能被原地改寫或截斷（`core/src/mmap.rs` 的既有規則：讀到新結尾之後的頁是 SIGBUS，讀到驗證之後才改的位元組會破壞已驗過的不變量）。App 更新是整個 bundle 以改名換掉；Windows 安裝程式先停常駐程序再換檔；`lexbin build` 一律先寫同資料夾的暫存檔再改名換上，從不開目標檔來寫。其餘情況程式擋不了，是操作的人的承諾：`--lexicon-bin` 指的任意檔、開發時用 `cp` 蓋過去的那份（`cp` 以 O_TRUNC 原地開舊檔）、引擎執行中被拔掉的外接碟上的資料夾；違反時是 SIGBUS 或讀到驗證之後才變的位元組。使用者自己資料夾裡的那份，同一個使用者的程序本來就能改，和 `bigram.sjlm`、`tinylm.sjtl` 的情況相同。

## 7. 建檔與打包

- `shanjie-eval lexbin build --out <檔> [--lexicon <資料夾>]`（預設 `data/lexicon`）：建好影像、跑一次 §4.2 的全部檢查（含雜湊），再寫到 `<檔>` 旁邊的 `.<檔名>.tmp<PID>`（`create_new`）、`sync`、改名換上；建好暫存檔之後的任何失敗都刪掉它，暫存名已經有別的檔（`create_new` 拒絕）時不碰那個檔、直接失敗。
- **macOS**：`scripts/build-app.sh` 先 `cargo build --release --locked -p cli --bin shanjie-eval`，把四份文字與 `variant-order.tsv` 複製進 `Contents/Resources` 之後，從那幾份複本建 `Resources/lexicon-core.sjlx`，照現行規則簽章（bundle 的簽章封存它）。`scripts/check-app.sh` 要求這個檔存在，並用同一個評測 CLI 在新的 `mktemp -d` 資料夾從 repo 的 `data/lexicon` 重建一次，和 bundle 裡的逐位元組比對，不同就失敗。CC BY-SA 的署名檔列出它（它由 `overlay-add.tsv` 與 `names-add.tsv` 等建成）。同一個資料夾的 `predidx-core.sjpi` 照同樣的做法打包，見 `docs/spec/prediction-index-binary.md` §5。
- **Windows**：`scripts/windows/build-msi.ps1 binaries` 另外編 `shanjie-eval`（repo 自己的 target 資料夾）並建 `<dir>\bin\lexicon-core.sjlx`（資料，不簽章）；`windows/installer/shanjie.wxs` 把它裝到 `data\lexicon\`；`scripts/windows/check-msi.ps1` 用同一個評測 CLI 從 repo 的 `data\lexicon` 重建並比對雜湊，署名檔的第一段也要列出它。
- `macos/Tests/ShanjieKitTests/Support.swift` 的資源資料夾也有這個檔（每次測試行程用 `target/release/shanjie-eval` 從 `data/lexicon` 建一次），所以 Swift 測試的引擎和 App 一樣走映射；CI 的 Swift 工作與 `make test-swift`（及 `test-swift-timing`）因此先編評測 CLI（`cargo build --release --locked -p cli --bin shanjie-eval`），新的樹不缺、舊的不會被沿用。

## 8. 測試

- `core/src/lexbin/tests.rs`：
  - 每條檢查各至少一個壞檔案例（`container_cases`、`syllable_cases`、`key_and_reading_cases`、`entry_cases`、`by_word_cases`、`bit_extra_variant_and_manual_cases`）；`main_ents` 段 16 位元組（後面的段跟著移、版面其餘都對）回 `Layout`。解碼時就數的上限（音節名個數剛好 8,192 可以、多一個不行；1 MiB 的 `-` 讀音、65 個音節、65 個字、超過長度的詞）另外只跑 `decode`，斷言解碼本身就拒絕。
  - 文字超過上限（4,200 列手動詞、4,200 列異體、4,200 個 `overlay_extra` 詞、8,193 個音節名）回 `Error::LexiconCap`，不 panic（`text_past_a_cap_is_an_error`）。除了「內容雜湊不符」那一例，每個案例改完內容後重算雜湊（或從改過的表重新編碼），讓檔案通過雜湊、碰到後面的結構檢查，並斷言回的是上表指定的錯誤種類。第 7 條要四十億個音節名才能違反，只在程式裡以 u64 比較。
  - 往返與文字主詞庫的驗證（`an_image_round_trips_and_the_text_core_passes_the_same_checks`）、位元組序對數值序（`keys_are_ordered_by_number_not_by_bytes`）。
  - 模糊測試：固定種子，2,000 次隨機改 1–3 個位元（`random_byte_mutations_are_refused_or_safe`）與 600 次照結構改計數、位移、讀音起點、鍵長、`by_word`、詞條分數的低 32 位元（`structured_mutations_are_refused_or_safe`；每次都改到位元組，和原值相同就重抽），每次重算雜湊；被接受的檔都要往返成立，並跑完整個查詢面（每個讀音的詞條開關常談各一次、每個詞的 `by_word` 查詢、`colloq_range`、音節；結構突變另建封頂主詞庫、預測索引、疊一個詞包的層）不 panic。
  - 過期與設定、壞掉的符號連結（`a_stale_file_or_other_settings_are_refused`）、原子改名（`the_build_replaces_the_file_by_rename`：目標的 inode 改變，舊的映射照讀舊位元組；暫存名已有別的檔時寫入失敗、那個檔留著）。
  - 出貨資料（release）：從文字建的主詞庫與映射的主詞庫逐欄位相同（分數按位元）、表的位元組相同、建兩次相同、往返成立、文字主詞庫過 `validate`（`the_shipped_core_mapped_equals_the_core_built_from_the_text`）。
- `core/tests/pack_layer.rs`：32 種遮罩的結構比對另跑一份「主詞庫來自映射」（`every_pack_mask_reads_as_the_lexicon_parsed_from_one_text_over_the_mapped_core`），並以 `same_lexicon` 比映射的主詞庫與文字建的主詞庫；文字那一邊斷言來源是 `text`。
- `cli/tests/lexbin.rs`：`lexbin build` 的檔可重現、`--lexicon-bin` 對不帶的摘要行與 `--rowstats` 逐位元組相同且 stderr 是 `source=mmap`、`--no-names` 與不同的 `--neutral-delta` 被拒絕；壞掉的檔在評測 CLI 與 `shanjie-replay` 都印出是哪一條（`bad lexicon-core.sjlx (Hash)`）。
