# 預測索引主詞庫部分的預編譯檔（`predidx-core.sjpi`，格式 `SJPI0001`）

預測索引的主詞庫部分（`IndexCore`，`docs/spec/prediction.md` §3）有三張大表：`ents`、`rd_to_lex`、`by_prefix`。這個檔把它們預先建好，執行時唯讀映射、就地讀，不在 heap 建。程式在 `core/src/predidx.rs`；讀音鍵 `key_pool` 的映射視圖是同一片工作，寫在 §8。

## 1. 誰建、誰讀

- **建**：評測 CLI 的 `shanjie-eval predidx build`（§5），用和引擎載入時同一段 Rust（`engine::capped_core_streamed` 再 `IndexCore::new`）。二進位檔不進版控。
- **讀**：引擎的 `load_lm`。主詞庫是映射來的（`lexicon_source()` 是 `mmap`），而且詞庫資料夾裡有 `predidx-core.sjpi`，才走映射。
  - 沒有這個檔：照舊在執行時建表。「沒有」只指資料夾裡沒有這個名字（`symlink_metadata` 回 `NotFound`）；懸空的符號連結與其他開檔錯誤都是載入失敗（`Io`）。
  - 有這個檔、但主詞庫是文字建的：載入失敗（`LexiconNotMapped`），不靜默略過。
  - 有這個檔、任何一條檢查不成立：載入失敗（`load_lm` 回 `LoadFailed`），**不退回**執行時建表。App 的處理同 `docs/spec/lexicon-and-packs.md` §4.3。
- 它依賴通語模型，所以和 `lexicon-core.sjlx` 分成兩個檔。詞包那一層（`IndexLayer`）、各前綴的機率總和（`lpz`）與執行時的詞快取都不在檔裡：`lpz` 的值依賴承接與辨類兩個伴生表，載入時從映射的 `ents` 與這次載入的模型建。

## 2. 檔頭與綁定

全部小端。檔頭 296 位元組：

| 位移 | 長度 | 內容 |
|---|---|---|
| 0 | 8 | 魔術字 `SJPI0001` |
| 8 | 4 | 格式版本（1） |
| 12 | 4 | 建檔工具字串的長度（≤ 64） |
| 16 | 64 | 建檔工具字串（可印的 ASCII，其餘補零；`shanjie predidx <版本>`，不含日期與主機，同一個 commit 建兩次逐位元組相同） |
| 80 | 4 | 建法版本 `DERIVE_VERSION` |
| 84 | 4 | 建檔時有沒有 unseen ceiling（0 或 1；建檔工具只寫 0） |
| 88 | 32 | 綁定：`lexicon-core.sjlx` 檔頭記的內容雜湊 |
| 120 | 32 | 綁定：通語模型 `bigram.sjlm` 的 SHA-256（`Lm::sha256()`，載入模型時已算好） |
| 152 | 32 | 綁定：封頂位元的 SHA-256 |
| 184 | 80 | 五段各一組（位移 u64、長度 u64） |
| 264 | 32 | 內容雜湊：整份檔案的 SHA-256，算的時候這一欄填零，檔頭也算在內 |

- **建法版本**：`DERIVE_VERSION` 是核心裡的常數。決定表內容的任何東西改了就加一：檔案格式、`IndexCore::new`（收哪些讀音、讀音編號、項目欄位、排序 `ent_order`、分桶）、`parse_syl`、`Lexicon::find_wix` 的編號，以及 `main_list` 算分數時讀到的程式與常數（`cap_part`、`capped_score`、`UNSEEN_OVERLAY_PENALTY`、`CappedCore::with_word_masks`、`engine::capped_core_streamed`、異體排序與 `VARIANT_GAP`）。測試 `the_fixed_input_builds_the_pinned_image` 對一份固定的小輸入建檔並比對雜湊（建檔工具字串與小詞庫檔的工具字串在測試裡固定，雜湊不跟著套件版本變；分數是計數的 `log10`，雜湊只在 macOS 比），建法改了而版本沒加就失敗。
- **`.sjlx` 的內容雜湊**：等於綁住主詞庫的五份來源與建檔設定（名單層、neutral delta 都在 `.sjlx` 檔頭裡）。檔頭這一欄全零就拒絕（`ZeroLexHash`）；主詞庫是不是映射來的另外用明確的條件判斷（`LexiconNotMapped`），不靠雜湊對不上。
- **封頂位元**：這次 `CappedCore` 的 `overlay_bits`、`pack_bits`、`ceil_bits` 三個位元向量依序各寫「一位元組標籤（1、2、3）＋ u64 小端的字數 ＋ 每個 u64 小端」再算 SHA-256（`lm::cap_bits_bytes`；測試 `the_capping_bits_hash_of_fixed_vectors` 釘住一組固定向量的位元組與雜湊）。執行時讀到的 `overlay-add.tsv`、`names-add.tsv` 內容，以及評測用的 `--extra-overlay`、`--unseen-ceiling`，都經由它綁住。另外，檔頭與這次執行都必須沒有 unseen ceiling（`UnseenCeil`）。
- **不綁 demote**：`main_list` 與 `cap_part` 不讀 `demote.tsv` 的值，它只在解碼時用，而且是執行時的開關；關掉它或換一份空的表，檔照樣載入。
- 承接 `kn.sjkn` 與辨類 `classes.sjc` 只進 `lpz`，`lpz` 不在檔裡，所以不綁。

## 3. 段（固定版面）

五段照下表的順序。每一段的位移等於上一段的結尾往上對齊到 8（第一段接在檔頭後），補齊的位元組是零，長度是元素大小的整數倍，最後一段剛好結束在檔尾。

| 段 | 元素 | 內容 |
|---|---|---|
| `ents` | 24 B | 索引的項目：`lp`（f64 的位元）、`wid`、`wix`、`rd`、`wlen`（各 u32）。照 (−`lp`、`wlen`、`rd`、`wix`) 排序 |
| `rd_to_lex` | u32 | 索引的讀音編號 → 主詞庫的讀音編號 |
| `key_chars` | u32 | 所有前綴鍵的字元（碼位），依鍵的順序一個接一個 |
| `key_tab` | 16 B | 每個前綴鍵一列：字元在 `key_chars` 的位移與個數、桶在 `buckets` 的位移與長度（各 u32）。依鍵排序 |
| `buckets` | u32 | 所有桶（`ents` 的位置），依鍵的順序一個接一個 |

`by_prefix` 在建的路上也是這張依鍵排序的扁平表（`predict::Prefixes`），查詢是二分搜尋，不再用雜湊表；兩個池要被各鍵依序剛好鋪滿，所以同一份內容只有一種寫法。

## 4. 檢查與錯誤種類

每一次載入的順序：開檔與大小 → 檔頭邊界 → 內容雜湊 → 綁定 → `rd_to_lex` → `ents` → `by_prefix`，全部成立才交出索引。雜湊相符不讓結構檢查略過；後面的檢查用前面驗過的欄位。配置的大小只由「段長 ÷ 元素大小」算，不由檔裡讀到的計數決定；位移與長度用 u64 的 `checked_add`。錯誤只帶種類（`PredidxError`，訊息是 `bad predidx-core.sjpi (<種類>)`），不帶內容。

| 檢查 | 錯誤種類 |
|---|---|
| 開得了、是一般檔、映射成功 | `Io` |
| 長度不小於檔頭、不超過 `MAX_FILE`（64 MiB；出貨檔 20,491,768 位元組的 3.3 倍） | `Size` |
| 魔術字 | `Magic` |
| 格式版本 | `Version` |
| 工具字串長度 ≤ 64、是可印的 ASCII、其後補零；unseen ceiling 欄是 0 或 1 | `Header` |
| §3 的固定版面 | `Layout` |
| 內容雜湊 | `Hash` |
| `DERIVE_VERSION` 逐值相等 | `DeriveVersion` |
| 檔頭與這次執行都沒有 unseen ceiling | `UnseenCeil` |
| 檔頭的 `.sjlx` 雜湊不是全零 | `ZeroLexHash` |
| 這次的主詞庫是映射來的 | `LexiconNotMapped` |
| `.sjlx` 雜湊等於這次映射的那一份 | `LexHash` |
| 模型雜湊等於這次載入的 `bigram.sjlm` | `LmHash` |
| 封頂位元的雜湊等於這次的 | `CapBits` |
| `rd_to_lex` 每項小於主詞庫的讀音數 | `RdRange` |
| 每個讀音的每個音節 `parse_syl` 都不是 None（含注音字元） | `RdSyllable` |
| 照讀音文字嚴格遞增（用建的路的同一個比較：音節依名稱的排名，不是音節編號） | `RdOrder` |
| 長度等於「每個音節都有注音字元的主詞庫讀音數」 | `RdCount` |
| 項目的 `rd` 小於 `rd_to_lex` 的長度 | `EntReading` |
| `wix` 小於主詞庫的詞數 | `EntWord` |
| `lp` 是有限的數 | `EntScore` |
| `wlen` ≥ 1 且等於那個讀音的音節數 | `EntWordLen` |
| 照 (−`lp`、`wlen`、`rd`、`wix`) 不嚴格遞增（基底的重複列可以同分） | `EntOrder` |
| `wid` 等於模型給那個詞的編號（`Lm::word_id`），模型沒有就是 `u32::MAX`。每個詞的編號先照詞的編號順序走一趟模型的詞表算好（`Lm::word_ids`：兩邊都照位元組遞增，一趟走完；和逐詞 `word_id` 是同一個函式，測試 `word_ids_are_word_id_of_each_word`），每個項目再查表 | `EntModelId` |
| 以 `rd` 分組（計數排序），每組項目的詞（`word_by_wix(wix)`）和主詞庫那個讀音底下每一列的詞是同一個多重集合（基底可以在同一個讀音底下重複列同一個詞）。直接比詞本身，不逐列 `find_wix`：`find_wix` 是 `word_by_wix` 的反函式，所以等於「每組的 `wix` 是每一列 `find_wix` 的多重集合」；筆數不同、或某一列的詞沒有編號，都不相等 | `EntWords` |
| 前綴鍵數少於 0x7FFF | `PrefixCount` |
| 各鍵的字元、各鍵的桶依序剛好鋪滿兩個池 | `PrefixLayout` |
| 每個鍵 1～32 個字元 | `PrefixKeyLen` |
| 每個字元是合法的 Unicode 純量值 | `PrefixKeyChar` |
| 鍵嚴格遞增（比碼位的數值） | `PrefixOrder` |
| 每個桶非空 | `BucketEmpty` |
| 桶裡的位置小於項目數 | `BucketRange` |
| 桶裡的位置嚴格遞增 | `BucketOrder` |
| 桶裡每一筆的第一個音節以那個鍵開頭 | `BucketMember` |
| 所有桶的長度加總等於每個項目第一個音節字元數的加總（u64） | `BucketTotal` |

最後兩條合起來：桶已經嚴格遞增、成員都對，總數又相等，所以每個項目在它第一個音節的每個前綴底下剛好出現一次，中間的前綴一個不缺。載入時建 `lpz` 的程式依賴這一點才不會越界；`EntWords` 讓每個詞的出現次數和建的路相同，建 `lpz` 的成本因此有界。

**位元組序**：小端位元組逐位元組比的順序不等於數值順序。排序檢查、二分搜尋與查詢都比解碼後的 u32，驗證和查詢用同一組存取函式（測試 `little_endian_views_compare_by_number`）。

## 5. 執行時、來源記錄與建檔

- **在哪裡驗**：`load_lm` 剛建出這次的封頂主詞庫時（`engine::attach_predidx`），在第一次用到預測索引之前打開並驗證，通過才把索引放進去；延後初始化的地方不做會失敗的事。從共用部分建的引擎（`Engine::new_shared`，換詞包）沿用已經放好的索引，不重驗。
- **映射**：`Mapped::open_bounded(path, Some(MAX_FILE))`，新增的 `unsafe` 只有這個呼叫點（`docs/spec/privacy.md`）。三張表每次讀一個元素就地以 `from_le_bytes` 解碼（`predict::Ents`、`U32s`、`Prefixes`），不轉型成結構指標、不重解讀切片；查詢路徑上沒有 `unsafe`。視圖持有映射的 `Arc` 加位移，最後一個擁有者釋放時 `munmap`。映射期間檔案被原地改寫或截斷的後果同 `docs/spec/lexicon-binary.md` §6。
- **每次載入的成本**：出貨資料上開檔加全部檢查約 0.28 秒（MacBook Pro，release，單次量測）。
- **來源記錄**：`Engine::predidx_source()` 回 `mmap` 或 `text`；`Engine::predidx_error()` 回最後一次 `load_lm` 拒絕這個檔的錯誤種類（C ABI 不帶這兩項）。評測 CLI 的 `--pred-row-dump`、`shanjie-replay` 與 `pack_switch_bench` 在 stderr 印 `predidx: source=mmap` 或 `predidx: source=text`；`pack_switch_bench` 每一列輸出另有 `predidx=mmap|text|mixed|none` 一欄，載入失敗時印出原因、以 1 結束。
- **建檔**：`shanjie-eval predidx build --lexicon <資料夾> --lm <bigram.sjlm> --out <檔>`。資料夾裡要有 `lexicon-core.sjlx`（照引擎的方式映射它；沒有就報 `no lexicon-core.sjlx in <資料夾>`），封頂用 `capped_core_streamed`，所以封頂位元和引擎載入時算的相同、和開了哪些詞包無關。寫出前先跑 §4 的全部檢查；寫法同 `lexbin build`（同資料夾的暫存檔、`sync`、改名）。同樣的輸入建兩次逐位元組相同。

```sh
cargo build --release --locked -p cli --bin shanjie-eval
D="$(mktemp -d)"; ln -s "$PWD"/data/lexicon/* "$D"/
target/release/shanjie-eval lexbin build --lexicon "$D" --out "$D/lexicon-core.sjlx"
target/release/shanjie-eval predidx build --lexicon "$D" --lm data/lm/bigram.sjlm --out "$D/predidx-core.sjpi"
```

不要把這兩個檔放進 `data/lexicon`：引擎看到就會映射。

**打包**：App 與 Windows 安裝程式都帶 `predidx-core.sjpi`，放在和 `lexicon-core.sjlx` 相同的詞庫資料夾（App 的 `Contents/Resources`，Windows 的 `data\lexicon\`）。這個檔綁定 `.sjlx` 與出貨的 `bigram.sjlm`，所以建檔一律在同一份 `.sjlx` 之後、用核對過 `data/bigram.sjlm.sha256` 的 `data/lm/bigram.sjlm`：
- `scripts/build-app.sh`：`lexbin build` 之後從 `Resources` 的複本與 `data/lm/bigram.sjlm`（腳本前面已核對雜湊）建 `Resources/predidx-core.sjpi`，署名檔第一段列出它。`scripts/check-app.sh` 要求它存在，核對 `data/lm/bigram.sjlm` 的雜湊，從 repo 的 `data/lexicon` 重建 `.sjlx` 再建 `.sjpi`，和 bundle 裡的逐位元組比對，不同就失敗。
- `scripts/windows/build-msi.ps1 binaries`：核對 `data\lm\bigram.sjlm`（缺檔或不符就停），把 `data\lexicon` 與剛建的 `.sjlx` 複製成暫存資料夾來建 `<dir>\bin\predidx-core.sjpi`；`windows/installer/shanjie.wxs` 的 `CLexPredidx` 裝它；`scripts/windows/check-msi.ps1` 要求它存在、重建比對、署名檔列出它。
- `macos/Tests/ShanjieKitTests/Support.swift`：測試的資源資料夾每個測試行程建一次（`target/swift-tests/lexicon/`），建不出來時測試以 `lexiconBinProblem` 失敗，不略過。
- CI 與發版：每個建 App 或 MSI 的 job 都先跑 `scripts/fetch-models.sh`（`release.yml` 的 macOS `build` job 是自己的一份下載加 `shasum -c data/bigram.sjlm.sha256`），雜湊不符就在建檔前失敗。

## 6. 評測工具的入口

- `--predidx-bin <檔>`：把檔名交給引擎（`engine::set_predidx_bin`），由 `load_lm` 走 §5 的同一個驗證。一定要和 `--lexicon-bin` 一起用。收這個旗標的只有經過引擎載入模型的路：`shanjie-eval --pred-row-dump` 與 `shanjie-replay`。`shanjie-eval` 的解碼路與 `--predict` 不讀引擎的預測索引，給了就報錯。驗證失敗時印出錯誤種類（`load_lm failed: bad predidx-core.sjpi (<種類>)`）、以非零結束。
- `pack_switch_bench` 走資料夾的路：詞庫資料夾裡兩個檔都有才映射。
- **讓引擎測試走映射**：`scripts/test-predidx-mapped.sh`（`make test-rust-mapped`）建一個連到 checkout 的鏡像資料夾，裡面的 `data/lexicon` 多放 `lexicon-core.sjlx` 與 `predidx-core.sjpi`，再以環境變數 `SHANJIE_TEST_ROOT` 指過去跑 `core/tests/engine_predict.rs`、`pack_layer.rs`、`engine_digits.rs`、`engine_auto_english.rs`。這四個檔的 `root()` 讀這個變數；每個檔有一個測試在變數有設時斷言引擎的 `predidx_source()` 是 `mmap`。

## 7. 測試

- `core/src/predidx/tests.rs`：
  - 小詞庫（測試裡自己做的模型）：建、寫、讀回逐欄位相同（`IndexCore::same_as`），`serialize(load(f)) == f`，從檔映射時 `ents` 是映射視圖、長度等於段記的筆數。小詞庫刻意有：音節編號順序和名稱順序相反的兩個讀音、同一個讀音底下的基底重複列、多讀音詞、沒有注音字元的音節、模型見過與沒見過的封頂詞、一列異體排序。
  - §4 每一條各至少一個壞檔，除了「內容雜湊不符」那一例都重算雜湊，斷言回的是指定的錯誤種類（`container_hash_and_binding_cases`、`rd_to_lex_cases`、`entry_cases`、`prefix_and_bucket_cases`）；綁定另外對「別的詞庫檔、別的模型、多一列疊加層的封頂、有 unseen ceiling 的封頂、文字建的主詞庫」各一例。
  - 隨機改 1～3 個位元 2,000 次（固定種子、每次重算雜湊）：不是被拒絕，就是交出通過全部檢查的索引並跑完一組固定查詢（含疊一層詞包）；整個過程在另一條執行緒，主執行緒每一次最多等 5 秒。
  - 出貨資料（release）：建的與映射的逐欄位相同、建兩次相同；所有項目填成同一個詞的壞檔在 5 秒內回 `EntWords`；引擎層：兩個檔都在時 `predidx_source()` 是 `mmap`（demote 關掉、`demote.tsv` 是空的也一樣，共用部分建的引擎也一樣），壞檔、懸空連結、文字建的主詞庫各自讓 `load_lm` 失敗並留下錯誤種類。
- `cli/tests/predidx.rs`：`predidx build` 可重現；`--pred-row-dump` 帶 `--lexicon-bin --predidx-bin` 的輸出和不帶的逐位元組相同、stderr 是 `predidx: source=mmap`；每一種拒絕（別的詞庫的檔、壞檔、沒有 `--lexicon-bin`、解碼路、`--predict`、資料夾裡沒有 `.sjlx`）回非零、不是 panic、stderr 有原因。
- 映射模式的引擎測試：§6 最後一點。

## 8. 讀音鍵的映射視圖與量到的大小

- `lexbin::decode` 不再把 `key_pool` 複製到 heap。`Core::key_of`、`Lexicon::key_of`、`reading_syl_ids` 回 `KeyIds`：直接看影像（或層自己的小端位元組）的唯讀視圖，逐項解碼成 u32，比較一律比數值。`.sjlx` 的格式不變。
- 出貨資料、遮罩 29、release、打完 20 句（`engine.rs` 的測試 `core_size::the_index_core_fields_of_the_shipped_data`）：

| 欄位 | 大小 | 去處 |
|---|---|---|
| `ents` | 12.98 MiB（567,269 筆） | 映射 |
| `rd_to_lex` | 2.00 MiB（建的路的 `Vec` 容量；458,329 項，檔裡 1.75 MiB） | 映射 |
| `by_prefix` | 4.81 MiB（430 個鍵、桶內位置 1,258,212 個；改成扁平表之前含雜湊表估計是 4.83 MiB） | 映射 |
| `key_pool` | 5.08 MiB（1,331,053 項） | 看 `.sjlx` 的映射 |
| `syls` | 0.06 MiB | 載入時建 |
| `toneless` | 0.02 MiB | 載入時建 |
| `lpz` | 5.74 MiB | 載入時建（§1） |
| 詞快取 | 1.93 MiB | 執行時才有 |

主詞庫裡 (讀音, 詞) 重複的基底列多出 5 筆（在文字建的主詞庫上數）。這些是 heap 上各表的位元組加總，不是量到的 footprint。
