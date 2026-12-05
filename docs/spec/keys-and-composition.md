# 按鍵、組字區與送出

這份寫的是現在的行為。

範圍：核心（`core/src/engine.rs`）怎麼把按鍵變成組字區、候選與送出的字串，加上殼（`macos/`）裡直接影響這些行為的三件事：Enter 等語意校正、標點表與名稱表的讀取、單按 Shift 切換中英。涵蓋鍵盤排列、拼音節、按鍵規則表、組字區上限與長段前段固定、候選與固定詞（含改選後其他字不動）、送出、標點、單按 Shift。

不在這份：英文段、英文 token、數字列與回退（`docs/spec/english-mixed.md`）、預測列與可省略韻母（`docs/spec/prediction.md`）、選字記憶（`docs/spec/learning.md`）、解碼與模糊輸入（`docs/spec/decoder.md`）、語意校正（`docs/spec/semantic-rerank.md`）、候選窗的畫法與 IMK 回呼（`docs/spec/macos-shell.md`）、C 介面（`docs/spec/c-abi.md`）。這些地方在規則表裡只留一句和指向。

## 1. 名詞與資料流

- **單位**：組字區裡佔一格的東西。音節、標點、英文 token、數字串 token、空白單位都是單位。核心用一個讀音陣列 `syls` 存（標點的讀音是 `_punct_` 加那個字元），游標在單位之間。
- **未完成音節**：還沒按聲調鍵的注音符號，放在游標處，不算單位。
- **固定詞**（`Fixed`）：把 `[start, end)` 的音節固定成一個字串，解碼不動它。有三種來源：標點、英文 token、空白單位（長度 1，永遠存在）；手動改選的詞；凍結詞（`frozen`，改選後留在原處的詞、長段的前段、刪除時拆出的單字）。
- **畫面字串**（`display`）：固定詞和自由段的解碼結果串起來；未完成音節的符號在輸出時才插在游標處。`preedit` 是兩者合起來，`cursor_utf16` 是游標在 `preedit` 裡的位置（UTF-16 code unit），在未完成音節的後面。
- 每鍵一次：殼把一個按鍵交給 `shanjie_engine_key`，核心回一個輸出（`handled`、`commit`、`preedit`、候選欄位）。非 0 的回傳碼表示按鍵直通、不記錄（`docs/spec/c-abi.md`）。

## 2. 鍵盤排列

### 2.1 注音鍵與聲調鍵

排列取自小麥注音（MIT）的標準與倚天兩種。符號分三欄：聲母（ㄅ–ㄙ，21 個）、介音（ㄧㄨㄩ，3 個）、韻母（ㄚ–ㄦ，13 個）；共 37 個符號。表中的鍵是不按 Shift 的 ASCII 字元。

| 符號 | 標準 | 倚天 | 符號 | 標準 | 倚天 | 符號 | 標準 | 倚天 |
|---|---|---|---|---|---|---|---|---|
| ㄅ | 1 | b | ㄗ | y | ; | ㄛ | i | o |
| ㄆ | q | p | ㄘ | h | ' | ㄜ | k | r |
| ㄇ | a | m | ㄙ | n | s | ㄝ | , | w |
| ㄈ | z | f | ㄧ | u | e | ㄞ | 9 | i |
| ㄉ | 2 | d | ㄨ | j | x | ㄟ | o | q |
| ㄊ | w | t | ㄩ | m | u | ㄠ | l | z |
| ㄋ | s | n | ㄚ | 8 | a | ㄡ | . | y |
| ㄌ | x | l | | | | ㄢ | 0 | 8 |
| ㄍ | e | v | | | | ㄣ | p | 9 |
| ㄎ | d | k | | | | ㄤ | ; | 0 |
| ㄏ | c | h | | | | ㄥ | / | - |
| ㄐ | r | g | | | | ㄦ | - | = |
| ㄑ | f | 7 | | | | | | |
| ㄒ | v | c | | | | | | |
| ㄓ | 5 | , | | | | | | |
| ㄔ | t | . | | | | | | |
| ㄕ | g | / | | | | | | |
| ㄖ | b | j | | | | | | |

| 聲調 | 標準 | 倚天 |
|---|---|---|
| 一聲 | 空白鍵 | 空白鍵 |
| ˊ | 6 | 2 |
| ˇ | 3 | 3 |
| ˋ | 4 | 4 |
| ˙ | 7 | 1 |

- 程式裡的表是 `KEYS_STANDARD`、`KEYS_ETEN`（37 個鍵，順序對應 `SYMBOLS`）與 `TONE_KEYS_STANDARD`（`6 3 4 7`）、`TONE_KEYS_ETEN`（`2 3 4 1`）。
- 「注音鍵」「聲調鍵」都指沒按 Shift 的鍵。兩種排列的空白鍵都是一聲。
- 倚天排列的 `'` 與 `=` 是注音鍵，標準排列不是（§8.1 的單按標點因此只在不是注音鍵時成立）。
- 驗證：`core/tests/engine.rs` 的 `layout_standard_covers_37_symbols_and_5_tones`、`layout_eten_covers_37_symbols_and_5_tones`。

### 2.2 殼送來的按鍵

- 殼（`KeyMap`）只讀實體鍵碼和修飾旗標，不讀 `event.characters`：鍵碼對到 ANSI 排列的不按 Shift 的字元，所以鍵盤配置和死鍵不會改變核心收到的東西。唯一的例外是單按 Shift 切成英數狀態時（§9.2）：組字區有字時，可印字元改送 `event.characters` 的字元；帶 Option 的鍵改用只套 Shift 的字元（`event.characters(byApplyingModifiers:)`；組字區空時由殼直接送出）。中文模式下帶 Option 的鍵照一般的表：`ch` 是鍵位不按 Shift 的字元，修飾旗標照實帶 Shift 與 Option（Option+Shift+; 是 `;` 加 bit0、bit2），由核心的規則 1o 查表。
- 特殊鍵：Return（36）與數字鍵盤 Enter（76）都是 Enter；空白、Backspace（51）、Forward Delete（117）、Esc、四個方向鍵、Home、End、Tab。
- Page Up（116）、Page Down（121）不在一般的表裡；殼只在最後一次輸出的 `candidate_vertical` 為 1（直排候選窗開著）而且沒有任何修飾鍵（含 Caps Lock）時，才送成 kind 14、15。
- 兩張表都沒有的鍵（數字鍵盤的數字、功能鍵等）不進核心：組字中時殼先送出組字區（`reset` 模式 0），再讓這個鍵直通。
- 修飾旗標：bit0 Shift、bit1 Control、bit2 Option、bit3 Command、bit4 Caps Lock。
- 驗證：`KeyMapTests`（見 `docs/spec/macos-shell.md`）。

## 3. 拼音節

### 3.1 未完成音節

- 未完成音節有聲母、介音、韻母三欄，各放一個符號；同一欄再按一個注音鍵就取代原本的符號。
- 顯示順序固定是聲母、介音、韻母，與打字順序無關。Backspace 依顯示順序從後面刪：韻母、介音、聲母。例：打 ㄉㄨㄟ，改打 ㄅ 取代 ㄉ，Backspace 兩次依序得到 ㄅㄨ、ㄅ（與蘋果注音、小麥注音實測相同）。
- 按聲調鍵（含空白鍵）完成音節。音節字串的格式和詞庫、評測檔相同：聲母加介音加韻母加調號，一聲不加調號，˙ 放最後（例 `ㄇㄚ˙`、`ㄕˋ`、`ㄧ`）。
- 新音節插在游標處，游標移到它右邊。

### 3.2 詞庫沒有的音節不收（例外見 §3.3）

- 完成時若詞庫對這個單音節的詞條是空的，這個聲調鍵回報「已處理」，未完成音節保持原狀，組字區不變（Backspace 可以修正）。詞庫裡每個音節都有單音節詞條，所以收下的音節一定解得出來；解碼仍回錯時是內部錯誤（C ABI 的碼 4）。
- 例外都在 `finish_syllable`，判斷順序固定：(1) 詞庫有這個音節 → 照舊收下；(2) 三聲變調的未收音節，或前一個音節打的是陽平的未收輕聲尾，或前面已有音節、沒有單字詞條而四個聲調裡有一個有單字詞條的輕聲音節 → 收下（§3.3）；(3) 鄰鍵收下 → 照舊；(4) 單一注音收下（§3.3）；(5) 其他 → 照舊（不動作，或回退成英文）。

### 3.3 例外：鄰鍵打錯、變調與口語讀音、回退

- **鄰鍵打錯**（`set_fuzzy` 的位元 4）：位元 4 開著、已載入 n-gram 語言模型、標準排列（倚天排列下沒有作用）、這個音節不在詞庫而且有鄰鍵替代讀音（同一個鍵盤列左右各一鍵）時，收下這個音節：存打的讀音，畫面照常顯示解出的字；解碼時用替代讀音，分數減 2（`DELTA_ADJACENT`）。之後把位元 4 關掉，已收下的音節照樣解碼。沒有替代讀音、沒有語言模型、位元 4 關著或倚天排列時照上面「不收」。
- **單一注音打錯**（`set_fuzzy` 的位元 5，`FUZZY_ONE_SYM` ＝ 32，預設關）：位元 5 開著、已載入 n-gram 語言模型、這個音節不在詞庫而且單一注音表有替代讀音（把詞庫音節的聲母、介音或韻母某一個符號換成同欄位的另一個符號，聲調不變，不增減欄位；`docs/spec/decoder.md` §6.2）時，收下這個音節：存打的讀音，畫面照常顯示解出的字；解碼時用替代讀音，分數減 2.5（`DELTA_ONE_SYM`）。例：想打 ㄒㄧㄤˇ 卻打成 ㄒㄧㄟˇ（`v u o 3`），詞庫沒有 ㄒㄧㄟˇ，位元 5 開著時解成「想、小、寫、顯、醒…」由前後文挑。標準與倚天排列都適用（不讀鍵盤列）。順序在鄰鍵之後：位元 4、5 同開時原本被鄰鍵收下的音節仍由鄰鍵收下。中英混打開著（標準排列、縮寫關）時有一條守門：**空白鍵**完成的音節，若打的過程中有任何一欄被覆寫過（打的鍵和影子不同，例如 `line`、`steam`、`wifi`、`sony`、`mac`、`bug`、`meeting`、`hello`），不收、讓給下面的回退成英文；聲調鍵完成的音節不受這條限制，一律收；沒有影子（中英混打關、縮寫開、倚天排列）時也不受限。所以只開位元 5 時，多鍵小寫英文維持英文，部分簡短且按欄位順序剛好落在詞庫外音節的小寫英文（`go`、`cp`、`cpu`）會被收成中文，要英文就按住 Shift 打或關掉位元 5。之後把位元 5 關掉（或在位元 4 關著時打開），組字區裡這類音節先被改存成目前顯示的詞庫讀音，畫面的字不變（`docs/spec/decoder.md` §6.4）。這個位元收下、不在詞庫的音節不寫進學習檔（`docs/spec/learning.md` §4.5）。沒有替代讀音、沒有語言模型、位元 5 關著時照上面「不收」。
- **三聲變調**（`set_tone3`，預設開；`docs/spec/decoder.md` §6.6）：開著、已載入 n-gram 語言模型時，**未收音節**（陽平 Xˊ 沒有單字詞條、Xˇ 有，例如 ㄨㄛˊ、ㄍㄟˊ、ㄓㄢˊ），以及前一個音節打的是陽平的**未收輕聲尾**（X˙ 沒有單字詞條、Xˇ 有，例如 ㄒㄧㄤˊ 之後的 ㄒㄧㄤ˙），不看鄰鍵位元、不看排列，收下：存打的讀音，畫面照常顯示經 Xˇ 解出的字（正在打、還沒接下一個音節時也是）。中英混打時它照「詞庫裡的音節」走英文或注音的判斷點，注音分數用 Xˇ 算（`docs/spec/english-mixed.md` §16.1），不會在 (c) 回退。數字層不收變調音節（`docs/spec/english-mixed.md` §7.1）：數字層開著時，全用數字字母表的鍵、由數字層切分的未收音節或未收輕聲尾照舊是數字（ㄓㄢˊ `5 0 6` 是 506，要打本調 `5 0 3` 才是字）；數字段已經結束之後（按 ↓ 收尾再 Esc 關掉候選窗，或打了數字字母表以外的鍵），再打的聲調鍵照這一條收下；數字層關著時照這一條收下。收下之後前一個音節改了（單選、插入、刪除），未收輕聲尾照樣以 Xˇ 解碼。開關關掉時，組字區裡不在固定詞底下的未收音節，以及前一個音節（照組字區存的讀音）仍是陽平的未收輕聲尾，改存成 Xˇ，所以照樣解得出來；前一個音節照存的讀音已經不是陽平的未收輕聲尾照下一條存成分數最高的替代讀音（只看存的讀音：刪掉一個陽平後前一個又是陽平，照樣存成 Xˇ）；之後打的照上面「不收」。
- **口語讀音的輕聲音節**（同一個開關 `set_tone3`；`docs/spec/decoder.md` §6.6）：開著、已載入 n-gram 語言模型時，打的是輕聲 X˙、X˙ 沒有單字詞條、組字區裡游標之前至少有一個已完成的音節（標點與英文 token 不算音節，所以它不會是整串的第一個音節）、而且 X、Xˊ、Xˇ、Xˋ 至少一個有單字詞條，就收下（ㄌㄧˋ 之後的 ㄏㄞ˙、ㄆㄧㄠˋ 之後的 ㄌㄧㄤ˙）：存打的讀音，畫面顯示解出的字（多字詞經輕聲來源讀到時是那個詞，例如「厲害」；否則是四個聲調裡某一個的單字）。上一條的未收輕聲尾（前一個音節是陽平、Xˇ 有單字詞條）是這個條件的子集，照上一條、行為不變。位置表看的是音節本身：X˙ 沒有單字詞條、四個聲調裡有一個有，就給替代讀音，不管它是由這一條、鄰鍵打錯（下面）或別的規則收下的；鄰鍵收下的這種音節因此改走這裡的讀法，關掉開關時也照這一條改存。收下之後不論它前面變成什麼（前一個音節被單選成別的字、中間插了音節、前面的音節全刪掉而它變成第一個），位置表都給它替代讀音，照樣解得出來。中英混打時它照「詞庫裡的音節」走英文或注音的判斷點，注音分數用 X、Xˊ、Xˇ、Xˋ 裡單字詞條分數最高的那個算（同分取前面的；`docs/spec/english-mixed.md` §16.1）。數字層不收（同上一條）：全用數字字母表的鍵打出的這種音節（ㄅㄢ˙ `1 0 7`、ㄓㄚ˙ `5 8 7`）在數字層開著時照舊是數字，每一鍵的輸出和關掉開關時相同。開關關掉時，組字區裡不在固定詞底下的這種音節改存成那個分數最高的替代讀音（前一個音節是陽平的未收輕聲尾照上一條存成 Xˇ），只有 `colloq` 列才有的固定詞解除固定，組字區不清空；之後打的照上面「不收」。C ABI：`shanjie_engine_set_tone3(engine, on, out)`，`on` 0 或 1（其他值回 2、狀態不變），重算組字區並回傳快照（回傳碼同 `set_fuzzy`），預設 1。設定：macOS 設定頁「模糊輸入」區的勾選框「變調與口語讀音」（UserDefaults 布林鍵 `tone3Sandhi`，沒有值＝開；三聲變調與口語變調共用），每次建引擎與設定改變時送一次；Windows 殼照核心預設。
- **回退成英文**（`set_english(1)`、標準排列、可省略韻母關）：鄰鍵、單一注音、三聲變調與口語讀音的規則都沒有收下時，空白鍵完成詞庫沒有的音節會把按鍵還原成一個英文 token；「依按鍵順序判斷英文」開著時聲調鍵也一樣，英文段留著開。條件、影子、按鍵紀錄與 Esc 變回注音見 `docs/spec/english-mixed.md`。回退不生效時照「不收」。
- 驗證：`syllable_not_in_lexicon_is_rejected_composition_unchanged`（`core/tests/engine.rs`）；鄰鍵、單一注音（含中途切換旗標、倚天排列、英文守門、學習防護與誤觸量測）與回退的測試在 `core/tests/engine_fuzzy.rs`、`core/tests/engine_english.rs`；三聲變調的收下、輕聲尾，以及數字層開著時逐鍵和關掉變調相同，在 `core/tests/engine_tone3.rs`；口語讀音的輕聲音節（收下、前面改了之後照樣有路徑、關掉開關、數字層、分支起點的逐鍵輸出不變）在 `core/tests/engine_colloq.rs`；設定的存取與送出在 `macos/Tests/ShanjieKitTests/Tone3ShellTests.swift`。

### 3.4 多個未完成單位

「可省略韻母」（`set_abbreviation`，預設關）開著、預測列開著、已載入語言模型、游標在組字區尾端時，注音鍵所在的欄排在最後一個單位已填的最後一欄之前（往回走）或那一欄已有符號時，會開新的未完成單位，不再放回空欄；往後走的符號照舊放進最後一個單位，組字區與單位一直照按鍵順序顯示。已有兩個以上單位，且單位數已達 `ABBR_MAX_UNITS` = 10 或完整音節數加單位數已達 `MAX_SYLLABLES` = 128 時，往後走且那一欄空著的符號照舊放進最後一個單位，要開新單位的符號（往回走或同一欄）被吃掉、不動作，組字區不變；只有一個單位時照一般規則（同一欄再按是取代）。有兩個以上單位時聲調鍵與空白鍵被吃掉，單位只靠預測列選取、Backspace、Esc 解決。切法混排（固定規則 R3）與候選字數上限（`set_candidate_length_cap`）見 `docs/spec/prediction.md`。

## 4. 按鍵規則

### 4.1 判斷順序與規則表

改核心的按鍵行為時，這張表與 `core/include/shanjie.h` 在同一個改動裡一起改。

判斷順序（`dispatch_key`）：

1. Page Up／Page Down：不是「直排候選窗開著、沒有修飾鍵」時，一律不處理、不改任何狀態（規則 5q）。
2. 預測列已進入時的 ⌘⌫（規則 0）；候選窗開著時的 ⌘⌫（遺忘選取的詞，見 `docs/spec/learning.md`；規則 0a）。這兩條在規則 1 之前，否則 ⌘ 會被直通。
3. 規則 1o（Option 加主鍵區的鍵：全形字元），再規則 1（修飾鍵直通）。
4. 單按 Shift 切換的英數狀態（§9.3）。
5. 已進入的預測列（規則 1a–1e）。
6. 數字串、英文段（`docs/spec/english-mixed.md`）。
7. 按鍵習慣 1（`key_scheme == 1`）走規則 2m（全部 21 個 `Shift+<symbol>` 與 6 個單按非注音／非聲調符號鍵出半形 ASCII，不經 `half_punct_of`、`punct_layout` 與 Mac 規則 2）；按鍵習慣 0（`key_scheme == 0`）先檢查半形符號覆寫 `half_punct_of`（§8.1：`half_punct_mask != 0`、非 `ascii`、沒有 Option／Control／Command／Caps Lock、且該鍵在目前排列不是注音鍵也不是聲調鍵時生效，與 `english`、`abbr` 無關；倚天排列的 `'`＝`ㄘ`、`=`＝`ㄦ` 維持注音；規則 1o 永遠排在第 3 步先執行，仍出全形），再走規則 2（`Ctrl+\`／`punct_of` 標點）。
8. Shift＋字母開英文段。
9. 候選窗開著（規則 3–8），數字列的起頭。
10. 有未完成音節（規則 9–13）、沒有未完成音節（規則 14–22）。

由上往下，第一條符合的生效。「注音鍵」「聲調鍵」只指沒按 Shift 的鍵。

按鍵習慣 1（`shanjie_engine_set_key_scheme`，見下一段）的 `m` 規則插在這個順序的下列位置：規則 1m 在第 3 步，是規則 1 的例外，排在規則 1o 之前（兩條的修飾鍵不重疊；規則 1o 不分按鍵習慣）；規則 2m 在第 7 步，取代習慣 0 的 `half_punct_of` 與規則 2（`punct_of`、`Ctrl+\`）；規則 2n 在第 8 步之前（第 7 步之後）；規則 3m–8m 在第 9 步，取代規則 3–8；規則 12m 在第 10 步，取代規則 12a、12b；規則 15m、15d、16m、16u、21m、19m 在第 10 步，各取代規則 15 的空白鍵、規則 15 的 ↓、規則 16 的聲調鍵、規則 16 的 ↑、規則 21 的 Tab、規則 19a。

| # | 狀態 | 按鍵 | 行為 |
|---|---|---|---|
| 0 | 預測列已進入 | ⌘⌫ | 遺忘選取的那一項（不動任何固定詞）：丟掉同一個（詞、讀音）的待學記錄，照候選窗 ⌘⌫ 的規則改寫學習檔（學習暫停時也可以），重算預測列；仍是已進入，選取移到那個詞的新位置（不在列中是 0）。未進入時照規則 1 直通 |
| 0a | 候選窗開啟 | ⌘⌫ | 遺忘反白的詞，窗保持開著（細節見 §6.6 與 `docs/spec/learning.md`）；反白在預測項目時照規則 0 的遺忘 |
| 1 | 任何 | 帶 Option、Command、Caps Lock，或帶 Control（習慣 0 下不含修飾鍵恰為 Control 的 `Ctrl+\`；習慣 1 下不含規則 1m 的 6 鍵 `Ctrl+,`、`Ctrl+.`、`Ctrl+;`、`Ctrl+'`、`Ctrl+[`、`Ctrl+]`，而 `Ctrl+\` 屬本條直通；`Ctrl+Shift+\` 兩習慣皆屬本條） | 不處理（直通，`handled` 0、`commit` 空），**不改任何狀態**：一段組字中間插入任意個本條的鍵，之後的輸出和沒按過時逐欄位相同。規則 1o 的鍵（Option、Option+Shift 加主鍵區的鍵，不在 ASCII 狀態）與按鍵習慣 1 的規則 1m（`Ctrl+,`、`Ctrl+.`、`Ctrl+;`、`Ctrl+'`、`Ctrl+[`、`Ctrl+]`）除外 |
| 1o | 不在 ASCII 狀態（§9.3） | Option 或 Option+Shift（沒有 Command、Control、Caps Lock）加 §8.1 Option 表的鍵：`` ` ``、`1`–`0`、`-`、`=`、`[`、`]`、`\`、`;`、`'`、`,`、`.`、`/`、a–z | 規則 1 的例外，照蘋果注音（§8.1）。**插入**（沒有未完成音節、候選窗關著、預測列沒有進入、沒有英文段與數字串；組字區空或有字都算）：把 §8.1 Option 表的字元照規則 2 當一個標點單位插入游標處（不送出），預測列照規則 2 處理，Enter 才送出。**吃掉**（有未完成音節，含只有聲母與可省略韻母的多個單位；候選窗開著；預測列已進入；英文段或數字串開著）：`handled` 1、`commit` 空，其他輸出欄位與上一個輸出相同，**不改任何狀態**，保證同規則 1：一段按鍵中間插入任意個被吃掉的鍵，之後的輸出和沒按過時逐欄位相同（顯示中的預測列、待歸鍵、短詞與自動回退的標記、前文、待學記錄都留著）。未完成音節的吃掉與兩種插入是實測；候選窗、預測列、英文段、數字串的吃掉沒有量過。ASCII 狀態下不套用，這些鍵照規則 1 直通 |
| 1a | 預測列已進入 | 1–9（無修飾鍵） | 選預測列的第 n 個（超過個數就吃掉、不動作） |
| 1b | 預測列已進入 | ←→、Tab（無 Shift） | 移動選取（Tab 往後），到兩端停住。設定是直排時 ↓ 同 →、↑ 同 ←，也在兩端停住；橫排時 ↑↓ 不是預測列的鍵，照規則 1e |
| 1c | 預測列已進入 | Shift+Tab、Esc | 退回未進入（預測列保留） |
| 1d | 預測列已進入 | Enter（含 Shift+Enter） | 選目前選取的，不送出也不換行 |
| 1e | 預測列已進入 | 其他鍵（含 Backspace；橫排時含 ↑↓） | 退回未進入，再從規則 2 起處理這個鍵。Backspace 有未完成音節時照規則 11 刪最後一個符號並重算預測列；沒有時照規則 18 |
| 2 | 任何 | 僅按鍵習慣 0：§8.1 的標點鍵（含開著的 `half_punct_of` 命中的 27 鍵半形符號）、`Ctrl+\`（習慣 1 改走規則 2m 與規則 1m） | 丟掉未完成音節（多個單位時是全部）、關閉候選，把標點插入組字區游標處（不送出；命中 `half_punct_of` 時插入半形符號並標記 `from_half_punct = true`）。組字區空的也一樣 |
| 3 | 候選開啟（橫排） | 1–9 | 收合：選目前這一頁的第 n 個，窗關閉；超出本頁則忽略（窗保持開著）。展開：選選取所在那一排的第 n 個（每排 9 個；最後一排不足 n 個則吃掉、不動作） |
| 4 | 候選開啟（橫排） | ↑↓、←→ | 收合：↑ ← 上一個、→ 下一個（跨頁，逐一移動，不翻頁），↓ 展開成網格（選取不動）。展開（一律 9 欄，一排是一頁，展開時選取所在的那一頁在最上面）：↓ 下一排同一個位置（最後一排較短時到該排最後一個，已在最後一排時不動）；↑ 上一排，只有在整份清單的第 0 排才收回成一列（選取不變），其他排往上捲；← → 上一個、下一個（跨列） |
| 5 | 候選開啟（橫排） | 空白鍵 | 收合：下一頁，最後一頁再按回第一頁的第一個。展開：和 ↓ 相同，但在最後一排時回第一排同一個位置 |
| 3v | 直排候選窗開啟 | 1–9 | 取代規則 3：選可見範圍的第 n 個，超出可見個數則忽略（窗保持開著） |
| 4v | 直排候選窗開啟 | ↓、→ | 取代規則 4：下一個；選取在可見範圍最後一個時，可見範圍往下捲一個（編號跟著可見的列重排成 1–9）；已是整份清單最後一個時不動。直排沒有網格，↓ 不展開 |
| 4w | 直排候選窗開啟 | ↑、← | 取代規則 4：上一個；選取在可見範圍第一個時，可見範圍往上捲一個；已是整份清單第一個時不動 |
| 5v | 直排候選窗開啟 | 空白鍵 | 取代規則 5：和 ↓ 相同（下一個，不是翻頁；蘋果注音直排實測），已是最後一個時不動（不回第一個） |
| 5p | 直排候選窗開啟，無修飾鍵 | Page Down（kind 15）、Page Up（kind 14） | Page Down：可見範圍往後移 9 個（不超過讓最後一個候選可見的位置），選取移到新的可見範圍第一個，但選取不往回：新的第一個比原本的選取還前面時選取不動（10 個候選，↓ 八次後 Page Down，選取仍在位置 8）；已在最後時不動。Page Up：往前移 9 個（最小 0），選取在第一個；已在最前時不動。兩者都是已處理 |
| 5q | 不是直排候選窗（橫排候選、網格、組字中、未完成音節、預測列、組字區空），或帶任何修飾鍵 | Page Down、Page Up | 不處理（`handled` 0、`commit` 空），不改任何狀態。殼平常不送這兩個鍵，只有殼出錯時才收到 |
| 6 | 候選開啟 | Enter | 選目前選取的，窗關閉 |
| 7 | 候選開啟 | Esc、Backspace | 關閉候選，組字區不變 |
| 8 | 候選開啟 | 其他鍵 | 關閉候選，再從規則 9 起處理這個鍵（Home 會真的把游標移到 0） |
| 8a | 預測列未進入且不是空的、候選窗關閉 | Tab（無修飾鍵） | 進入預測列，選取第 0 個。預測列是空的時照規則 13、21 |
| 9 | 有未完成音節 | 注音鍵 | 放進對應欄位（同一欄再按是取代）。例外：可省略韻母生效時（§3.4），往回走或那一欄已有符號就開新單位，已有兩個以上單位且單位數已達 `ABBR_MAX_UNITS` 或完整音節數加單位數已達 `MAX_SYLLABLES` 時，要開新單位的符號被吃掉、組字區不變（只有一個單位時照一般規則）；回退成英文的兩種觸發（同一個位置重打、欄位逆序）見 `docs/spec/english-mixed.md`，游標不在尾端也生效；鍵若在這個音節之前被數字列吐成數字 token（待歸鍵），本條先決定它們是否仍可併回（`docs/spec/english-mixed.md` §7.4）；英文段開著、是聲調鍵回退（聲調提前）時的注音鍵見 §4.2 |
| 9a | 有兩個以上未完成單位 | 聲調鍵、空白鍵 | 吃掉、不動作（達上限時要開新單位的注音鍵也吃掉，見規則 9） |
| 10 | 有未完成音節 | 聲調鍵、空白鍵 | 完成音節（§3.2；三聲變調的未收音節、未收輕聲尾與口語讀音的輕聲音節、鄰鍵與單一注音的音節照 §3.3 收下）。回退（詞庫沒有、也沒有被鄰鍵、單一注音、三聲變調或口語讀音的規則收下的音節）、短詞清單與覆寫過的音節的英文項見 `docs/spec/english-mixed.md`；完成之前，緊貼游標左邊的待歸鍵可能併回這個音節（`docs/spec/english-mixed.md` §7.4）。英文 token（或游標前文字結尾的英文）後面緊接的音節，開頭幾個是中英混合詞表某一列的讀音時，解碼器在那幾個音節上多一個可以選的詞（那一列的漢字部分），剛打完讀音時畫面就是它、token 顯示表的寫法（「CP值」「T恤」）；不固定、不學習，後面再打音節時照解碼一起比（`docs/spec/decoder.md` §4.7、`docs/spec/english-mixed.md` §5.7） |
| 11 | 有未完成音節 | Backspace | 刪掉顯示位置最後的符號（韻母、介音、聲母）。多個單位時刪最後一個單位的最後一個符號，空了的單位拿掉 |
| 12 | 有未完成音節 | Esc | 清掉未完成音節（多個單位時是全部單位；組字區的字、固定詞、游標不動） |
| 12a | 有未完成音節 | Enter（無修飾鍵） | 送出組字區顯示的整串：游標前的顯示文字、未完成音節的符號（照顯示順序）、游標後的顯示文字，然後清空組字區（§7.1） |
| 12b | 有未完成音節 | Shift+Enter | 照規則 12a 送出，然後直通這個鍵（`handled` 0，App 收到換行） |
| 13 | 有未完成音節 | 其他鍵（方向鍵、Home、End、Delete、Tab 等） | 已處理，不動作，預測列保留。例外：Shift＋英文字母開英文段（`docs/spec/english-mixed.md`）；恰好一個未完成單位、這個鍵之前顯示著未進入的預測列、按的是 ↓ 時，開候選窗，清單只有預測列的項目；預測列是空的時 ↓ 忽略 |
| 14 | 沒有未完成音節 | 注音鍵 | 開始新的未完成音節 |
| 15 | 組字區有字 | 空白鍵、↓ | 開啟候選（§6.1）。這個鍵之前顯示著未進入的預測列時，清單先放預測列的項目，再接詞庫清單（`docs/spec/prediction.md`）。游標左邊緊接標點時開標點候選（§8.3）；緊接英文 token 時開寫法清單（`docs/spec/english-mixed.md`）。游標在尾端、前面是英文 token 加幾個音節，而且中英混合詞表有這個詞時，清單第一項是那個混合詞，這個窗不帶預測列的項目（`docs/spec/english-mixed.md` §5.7）。可列的音節長度為 0 時「已處理、忽略」 |
| 16 | 組字區有字 | 聲調鍵（空白鍵以外）、↑ | 已處理，忽略 |
| 16a | 沒有未完成音節、沒有開著的窗，游標緊接在英文 token 或空白單位後面（中英混打開著） | 空白鍵 | 取代規則 15：在游標處插入一個半形空白單位（`docs/spec/english-mixed.md`） |
| 17 | 組字區有字 | ←→、Home、End | 游標在單位之間移動；已在邊界時不動 |
| 18 | 組字區有字 | Backspace、Delete | 刪掉游標左邊（Backspace）或右邊（Delete）的單位；游標在邊界時忽略。刪在多音節詞裡面時，那個詞的其他字逐字保留（§6.5）。中英混打開著、游標左邊緊接英文 token 時，Backspace 逐字母刪（`docs/spec/english-mixed.md`） |
| 19 | 組字區有字 | Enter（無修飾鍵） | 送出組字區顯示的整句 |
| 19a | 組字區有字 | Shift+Enter | 送出整句，然後直通這個鍵（`handled` 0，App 收到換行） |
| 20 | 組字區有字 | Esc | 清空組字區 |
| 21 | 組字區有字 | 其他鍵（含 Shift＋非標點、Tab） | 送出組字區，然後直通這個鍵（`handled` 0、`commit` 非空）。例外：中英混打開著時 Shift＋英文字母開始或延續英文段，不送出 |
| 22a | 組字區空 | 聲調鍵（空白鍵以外） | 把該聲調符號（ˊ ˇ ˋ ˙）放進組字區，和標點一樣（Backspace 可刪、Enter 才送出）。標準排列、數字列生效時這個鍵是數字，倚天仍是符號 |
| 22 | 組字區空 | 其他鍵 | 不處理（直通），並清掉 `set_left_context` 存的前文（`left`、`left_full` 與前文重現項的漢字對集合一起清，`docs/spec/semantic-rerank.md` §5.2）。例外：中英混打開著時 Shift＋英文字母在游標處開英文段 |

### 4.1.1 按鍵習慣 1 的 `m` 規則

`shanjie_engine_set_key_scheme(engine, scheme, out)`：`scheme` 0（預設）是上面的表，Mac 版只用這個；1 是微軟注音的按鍵習慣，Windows 版的文字服務在建引擎後呼叫（`docs/spec/windows-tip.md` §3.4）。其他值回 2、狀態不變；回傳快照的方式同 `set_candidate_vertical`。**一個按鍵用哪一種習慣，在按鍵到達時決定一次**：有窗開著，就是這個窗開窗時的習慣（之後設定怎麼改都不影響這個窗）；沒有窗，就是目前的設定。窗在這個鍵裡因規則 8 關掉、鍵繼續往下走時，仍用這個值，不重讀設定，所以開窗後才改的設定，要到窗關掉之後的下一個按鍵才影響下表的列（Ctrl+, 、Shift+, 、Shift＋字母、Tab、空白等都一樣）。新開的窗用開窗那一刻的設定。下表只在 `scheme` 1 生效，沒列到的鍵都照 §4.1 的表。以下「S0」是組字區空、沒有未完成音節；「S1」是有未完成音節；「S2」是組字區有字、沒有未完成音節、沒有窗；「S3」是候選窗開著。

| # | 狀態 | 按鍵 | 行為 |
|---|---|---|---|
| 1m | 任何（沒有英文段、沒有顯示數字的數字串〔僅顯示未完成注音尾段的 `drun_is_s1()` 視為 S1 併入本條並清掉 `drun`〕、不在 ASCII 狀態） | 6 個實測 `Ctrl+<symbol>`（修飾鍵恰為 Control：`Ctrl+,` `，`、`Ctrl+.` `。`、`Ctrl+;` `；`、`Ctrl+'` `、`、`Ctrl+[` `【`、`Ctrl+]` `】`） | 丟掉未完成音節、關閉候選，把該全形標點（`U+FF0C`、`U+3002`、`U+FF1B`、`U+3001`、`U+3010`、`U+3011`）插入組字區游標處（不送出），同規則 2 的標點單位。`Ctrl+\` 與其餘 14 個實測無輸出的 `Ctrl+<key>` 照規則 1 直通 |
| 2m | S3 | 21 個 `Shift+<symbol>`（`` ` 1..0 - = [ ] \ ; ' , . / ``）與 6 個單按非注音／非聲調符號鍵（`[` `]` `\` `'` `=` `` ` ``；倚天 `'` `=` 維持注音） | 吃掉、不動作，窗開著、組字不變（`half_punct_of`、`punct_layout` 與 Mac 規則 2 在 `scheme` 1 不執行） |
| 2m | S0 | 同上（21 個 `Shift+<symbol>` 與 6 個單按非注音／非聲調符號鍵） | 不處理（直通，同規則 22 清掉前文與漢字對集合），App 直接收到半形 ASCII 字元 |
| 2m | S1 且組字區沒有字 | 同上（21 個 `Shift+<symbol>` 與 6 個單按非注音／非聲調符號鍵） | 丟掉未完成音節，`commit` 是該半形 ASCII 字元、`handled` 1、組字區空。不直通：IMM32 宿主會吞掉「先宣告吃、再放行」的鍵（`docs/spec/windows-tip.md` §5.4） |
| 2m | S1 且組字區有字，或 S2 | 同上（21 個 `Shift+<symbol>` 與 6 個單按非注音／非聲調符號鍵） | 丟掉未完成音節（若有），在游標處插入半形 ASCII 單位（讀音 `_punct_`＋字元，同 `set_ascii` 的半形標點單位） |
| 2n | S1 且組字區沒有字 | Shift＋字母 | 丟掉未完成音節（含中英混打與數字層開著時僅顯示未完成注音尾段、未曾顯示任何數字的 `drun`），`commit` 是大寫字母、`handled` 1、組字區空（理由同上），即使 `set_english` 開著也不開英文段 |
| 2n | S1 且組字區有字，或 S2 | Shift＋字母 | 丟掉未完成音節（含僅顯示未完成注音尾段、未曾顯示任何數字的 `drun`），在游標處插入半形大寫字母單位；Backspace 整個刪掉。S0（含 `set_english` 開著時照常開英文段）與 S3 不屬本條（S0 照規則 22，S3 照 8m 的「其他所有鍵」） |
| 3m | S3，直排窗 | 1–9 | 同規則 3v |
| 4m | S3，直排窗 | ↓ | 下一個，跨頁時可見範圍換到下一頁；整份清單最後一個時回到第一個（第一頁） |
| 4m | S3，直排窗 | ↑ | 上一個，跨頁時換到上一頁；整份清單第一個時跳到最後一頁的最後一項 |
| 5m | S3，直排窗 | 空白鍵、Page Down | 下一頁，選取到新頁的第一個（不保留頁內位置）；最後一頁時回到第一頁第一個 |
| 5m | S3，直排窗 | Page Up | 上一頁，選取到那一頁的第一個；第一頁時跳到最後一頁、選第一個 |
| 5m | S3，直排窗 | End | 跳到最後一頁、選最後一項 |
| 6m | S3，直排窗 | Enter | 選目前選取的，窗關閉（同規則 6）；Shift+Enter：關窗，組字區留著、不選 |
| 7m | S3，直排窗 | Esc | 關閉候選，組字區不變（同規則 7） |
| 8m | S3，直排窗 | 其他到得了第 9 步的鍵（Backspace、Tab、Shift+Tab、←、→、Home、Delete、注音鍵、Shift＋字母） | 吃掉、不動作，窗開著、選取與組字不變；第 9 步沒有任何鍵關窗後再往下走（取代規則 8）。**例外（直排三欄展開）**：開窗時鎖存之 `set_vertical_expand` 為 `1` 且 `total > 9` 時，未展開下按 `Tab`、`Shift+Tab` 或 `→` 展開為三欄 3×9（`candidate_columns = 3`、`candidate_first = (sel / 27) * 27`、`sel` 不變，`total <= 9` 仍維持未展開吃掉）；已展開下 `↓`/`↑` 循環整份清單並對齊 27 項頁界、`→`/`←` 在三欄間移動並跨頁繞回（保留列位夾至目標頁長度）、`Space`/`PageDown`/`PageUp` 以 27 項為一頁循環翻頁、`End` 跳到最後一頁最後一項、`1`–`9` 依目前所在欄選取該欄第 `1`–`9` 項（超出本頁項數則吃掉）、`Enter` 選取並關窗、`Esc`/`Shift+Enter` 關窗留組字、`Tab`/`Shift+Tab` 吃掉不動。另在 `scheme` 0 下第 7 步的 `half_punct_of`（§8.1）與規則 2 標點鍵（含 `punct_layout == 1` 與 `Ctrl+\`）照規則 2 關窗並插入標點；`scheme` 1 下全數符號鍵走規則 2m（S3 吃掉留窗），`Ctrl+\` 直通（規則 1），僅 6 個 `Ctrl+<symbol>`（規則 1m）關窗並插入全形標點 |
| 10m | S1（`pend_prev` 空）且詞庫無此音節 | 聲調鍵 `3 4 6 7`（`tone > 0`） | 模糊／變調／回退未收下時，將未轉出的聲調符號（`ˇ ˋ ˊ ˙`）留在未完成音節上顯示（如 `ㄋˇ`），`active_span_utf16_start = 0`、`active_span_utf16_len = preedit` UTF-16 長度（整段反白標示）；Backspace 先清掉聲調符號再清注音符號，注音鍵清掉聲調後繼續組字，Esc 清掉未完成音節與聲調，Enter／Shift+Enter 不動作，空白鍵仍照規則 10 檢查 `pend`＋一聲。空白鍵本身（`tone == 0`）在詞庫沒有的音節仍照規則 10 不動作 |
| 12m | S1 | Enter、Shift+Enter | 吃掉、不動作 |
| 15m | S2 | 空白鍵 | 在游標處插入一個半形空白單位（同規則 16a），之後 ↓、選字、送出都留著；只有 ↓ 開候選窗 |
| 16m | S2 | 聲調鍵（空白鍵以外） | 在游標處插入聲調符號單位（同規則 22a） |
| 21m | S2 | Tab、Shift+Tab | 吃掉、不動作 |
| 19m | S2 | Shift+Enter | 送出整句，`handled` 1（App 不收到換行） |
| 16u | S2 | ↑ | 換游標前那一個字。基準清單＝目前顯示的那個字（`span_text`）排第一，再接這個音節在 §6.1 L＝1 的詞庫單字（原順序，不含新詞、模糊音、預測列），在一輪的第一次 ↑ 時固定。第一次換成基準清單第 3 項、第二次第 2 項，都等於在 `[a−1, a)` 選了那個長度 1 的字（§6.2、§6.3：其他已顯示的字凍結；同一段再選時保留第一次的 `pre`，所以送出時只學最後停的那個字）；第三次以 `anchor_start = a − 1`、長度上限 `L = 1` 開啟 `[a−1, a)` 單字候選窗（不夾帶被動預測列，並將目前顯示的字移至詞庫項目最前且選取、`active_span_utf16_*` 對應 `[a−1, a)`，選字後游標移至 `a`），之後的 ↑ 是規則 4m。清單只有 2 項時第一次換第 2 項、第二次開窗；只有 1 項時第一次就開窗。游標在 0、游標前是標點、空白、英文或數字單位、顯示的字不在單字清單裡時，照規則 16 忽略（清單是空的音節打不進組字，§3.2）。**一輪**：規則 1、5q 之後的任何一個不是 ↑ 的鍵結束這一輪（規則 1、5q 直通的鍵不改任何狀態，所以不結束）；第三次 ↑ 開窗也結束這一輪；不是按鍵的呼叫（`set_*`、`pick`、`reset` 等）之後，音節串、游標或游標前那個字有任何一項不是上一次 ↑ 留下的樣子，下一次 ↑ 就是新一輪的第一次 |
| 15d | S2 | ↓ | 設組字長度為 `N`、游標為 `a ∈ [0, N]`：錨點起點 `start = a`（`a < N`，句首與句中）或 `start = N − 1`（`a == N`，句尾）。從 `start` 往右取連續非標點音節段 `[start, start + avail)`，依 §6.1（讀音等於 `音節[start..start + L]`，長度 `L` 由長至短）列出候選詞與單字（句尾 `avail <= 1` 僅列最後一字；若 `start` 處為標點或英文／數字／空白單位則依 §8.3／`english-mixed.md` 僅列該單位或對應清單，句尾 `a == N` 保留 `mixed`／`whole` 中英混合詞與 `digit_syllable_alt` 行為，句首／句中不跨游標往左覆蓋），且 S2 `↓` 開窗**不夾帶**往左算出的被動預測列項目；再把清單裡第一個「字面與 `[start, start + L)` 相同」的詞庫項目移到詞庫項目最前面（`shown_first`；不覆蓋句尾 `mixed`／`whole`，英文短詞與數字替代項等綁在清單末的項目不移），其他照原順序，選取在它（`candidate_selected` 0、`candidate_first` 0），沒有相同項目時照原順序。開窗時 `active_span_utf16_*` 對應選取項之 `[start, start + L)`（使視窗左緣對齊 `start`）；點選或以數字鍵／Enter 選取長度 `L` 的一般候選後，替換 `[start, start + L)` 並將游標移至 `start + L` |

- 候選窗的規則 3m–8m 只套用在「`scheme` 1 之下開的直排窗」；橫排窗（含網格）在 `scheme` 1 之下照規則 3–8（沒測，Windows 版的候選窗一律直排）。
- 沒有微軟式新規則的列：S1 的空白鍵（ㄋ 之類詞庫沒有的音節照規則 10 本來就不動作）。組字區上限在 `scheme` 1 下改為 `MS_MAX_SYLLABLES = 31`（最多留 31 個單位，第 32 個起自最前段依序送出前段直到組字區不超過 31 個單位，見 §5.2）；S1 的聲調鍵見規則 10m。
- 規則 16u、15d 的量測見 `docs/windows/ms-zhuyin-ref.md`「補量」的「組字中按 ↑」與「`↓` 候選範圍與選後游標（2026-12-05 補量）」：其中規則 15d（句首／句中依 `start = a` 往右列多字詞與單字、句尾依 `start = N − 1` 僅列末字、目前顯示項置首、選字後游標移至 `start + L`）已依 Win11 25H2 微軟注音實測完全對齊，且為避免往左方向算出的被動預測列混入 `↓` 或第 3 次 `↑` 候選窗，S2 `↓` 與規則 16u 第 3 次 `↑` 開窗在 `scheme` 1 下皆不夾帶被動預測列項目（打字未開窗時之被動預測列與 S1 未完成音節 `↓` 規則不變，見 `docs/spec/prediction.md` §5）。規則 16u 清單不到 3 項、游標前不是字、游標在中間、中間夾別的鍵、換的字要不要學，則屬當時未量過而保留之設計選擇。
- 1m、2m、2n、15m、16m 新插入的單位都算進組字區上限（`scheme` 0 為 §5.2 的 128 個單位、第 128 個單位整段送出；`scheme` 1 為 31 個單位、超過時送出前段）。
- 與 `half_punct_of`、`punct_layout`（§8.1）的互動：兩者皆套用在 `key_scheme == 0`（Mac）。`key_scheme == 1`（微軟注音）下不執行 `half_punct_of`、`punct_layout` 與 Mac 規則 2，所有標點鍵一律依規則 1m／2m 與 Win11 微軟注音一致；標點候選（§8.3）亦只列原本鍵入的字元（不展開 `DEFAULT_PUNCT`／系統標點表或半轉全）。開著的 `scheme` 1 候選窗若途中改設為 `scheme` 0，仍以開窗時鎖存的 `ms == true` 走規則 1m／2m。
- Windows 版預設預測列開、中英混打開，倚天排列與可省略韻母預設關（`docs/spec/windows-tip.md` §3.4）；`scheme` 1 與可省略韻母、倚天排列同開的組合沒測（規則 2n 涵蓋 S1 `Shift＋字母` 在中英混打開著時的標準與數字層未完成音節）。
- 驗證：`core/tests/engine_scheme.rs`（每一列在兩種 `scheme` 下各一個測試，`scheme` 0 的對照是逐欄位相同；整頁模型斷言 `candidate_first % 9 == 0`；`scheme` 0 連打到第 128 個單位整段送出、`scheme` 1 滿 31 個單位留組字並自第 32 個起送出前段；S1 聲調鍵與 `Shift＋字母` 混打測試；16u、15d 是 `k18_*` 那幾個測試），`core/tests/engine_learn.rs` 的 `up_swaps_teach_the_last_character_only`。

表外的幾條規則：

- 規則 3–8 的「其他鍵」是它們沒列到的所有鍵（含 Delete、Home、End、Tab、字元鍵；Enter 屬規則 6）。
- 規則 13 把方向鍵也忽略：有未完成音節時游標不能移動。
- 規則 16 的聲調鍵以外，空白鍵在有字時是規則 15。
- Shift＋←→ 等帶 Shift 的方向鍵與不帶時相同（規則 1 不擋 Shift）。
- 驗證：`core/tests/engine.rs` 的 `row1_passthrough_keys_leave_no_trace`、`row2_*`、`rows3_to_8_candidate_keys`、`grid_*`、`rows9_to_14_pending_syllable`、`rows16_to_20_composition_editing`、`row21_other_key_commits_then_passes_through`、`row22_empty_composition_passes_through`、`row22a_*`；直排在 `core/tests/engine_vertical.rs`（`page_down_never_moves_the_selection_backwards`、`page_keys_do_nothing_without_a_vertical_window` 等）。

### 4.2 規則表之外的狀態

- **英文段與數字串**（Shift＋字母、回退、單按 Shift 的英數狀態、數字列的鍵）：開著時先看按鍵，規則 2 以下的順序不適用；規則見 `docs/spec/english-mixed.md`。其中兩條和中英混合詞表有關：Shift 開的英文段是「大寫字母＋注音鍵」時，空白或聲調鍵在表裡有那個字母接那個音節的列時切成英文 token 加音節（Shift+K `g j ␣` 是「K書」，`docs/spec/english-mixed.md` §4.3）；Shift 開的英文段全是字母時有預測列：只有大寫字母時先列表裡那些字母的詞，再列以目前字母開頭的英文字，Tab 進入後 Enter 或數字鍵選（`docs/spec/prediction.md` §3.5）。被切開的英文字留在 ↓ 清單（`docs/spec/english-mixed.md` §4.3）。
- **預測列**：有語言模型、游標在組字區尾端、候選窗關閉時，規則 9、10、11、14 處理完會重算；其他狀態變化都清掉；什麼都沒改的鍵保留它。規則見 `docs/spec/prediction.md`。
- **語意校正套用**（`apply_rerank`，不是按鍵）：一段的 n-gram 第一名含有手動加的詞（疊加層標 `manual`）時，重排只換成在同樣音節上仍保有這些詞的候選。見 `docs/spec/semantic-rerank.md`。

### 4.3 候選窗的三種形態

- **橫排收合**：一列，每頁 9 個（`PAGE_SIZE`）；輸出的 `candidates` 是目前這一頁。
- **展開的網格**：一律 9 欄，一排就是收合時的一頁；可見最多 5 排（`GRID_ROWS`），選取離開可見範圍時捲動；`candidate_columns` 為 9。
- **直排**：可見範圍固定 9 列（不足 9 個就是全部）；狀態是「整份清單、可見範圍的第一個、選取」，開窗時從 0 開始、選取 0；`candidates` 是可見範圍、`candidate_selected` 是在可見範圍裡的位置、`candidate_columns` 一律 0。
- **整頁的直排**（`scheme` 1 之下開的直排窗，§4.1.1）：可見範圍以整頁（9 個）為單位，`candidate_first` 一律是 9 的倍數，窗裡的編號 1–9 對整頁；選取永遠在可見的那一頁裡。翻頁、↑、↓ 都在這個模型上（規則 4m、5m），沒有任何規則讓 `candidate_first` 不是 9 的倍數（`candidate_first` 沿用 `scheme` 0 的欄位意義：`candidates[0]` 在整份清單的位置）。當 `shanjie_engine_set_vertical_expand(engine, 1, out)` 開啟（預設 0 關閉，開窗時鎖存為 `win_expand`）且 `total > 9` 時，按 `Tab`、`Shift+Tab` 或 `→` 展開為三欄 3×9（`candidate_columns = 3`，每頁最多 27 項，`candidate_first` 為 27 的倍數），若 ⌘⌫ 刪除後 `total <= 9` 則自動收回未展開（`candidate_columns = 0`、`candidate_first = 0`）。
- **跨方向翻頁介面**（`shanjie_engine_page(engine, delta, out)`，`delta` 只接受 `-1` 或 `1`，其他回 2）：候選窗未開時（含預測列）不改狀態並回 `handled = 0`；候選窗開著時依開窗形態與鎖存之 `ms` 翻頁並回 `handled = 1`：橫排單列以 9 項夾邊不循環（`cur_first = sel / 9 * 9`）、橫排 5×9 網格以 5 列（45 項）夾邊不循環、直排單欄在 `ms == true` 下以 9 項循環而在 `ms == false` 下依規則 5p 夾邊不倒退、直排三欄以 27 項循環。按鍵規則 `5q`（橫排 `PAGE_UP`／`PAGE_DOWN` 不處理）維持不變。
- 方向由 `shanjie_engine_set_candidate_vertical` 設定（預設橫排），**在開窗時固定**：設定只影響下一次開窗，開著的窗（含網格與三欄展開）照開啟時的方向與展開開關。預測列沒有開窗的時間點，每個輸出都照引擎當下的設定。
- 輸出欄位 `candidate_vertical`：0 橫排或沒有候選；1 直排候選窗；2 直排預測列（進入或未進入）。
- 選字、滑鼠點選都走同一個 `choose`；滑鼠點選的 `index` 是這次輸出 `candidates` 裡的位置，核心選 `candidate_first + index`（候選窗關閉但有預測列時，選預測列的第 index 項）。
- 目前作用詞段（`active_span_utf16_start`、`active_span_utf16_len`）：由 `Engine::view()` 統一計算，依序對應空組字、開著的候選窗（預測帶入項、數字替代項、一般候選項）、英文段、未完成音節、數字串 `drun`、以及已解碼詞段（LM 用 `path`、無 LM 用 `unigram_spans`），以 UTF-16 code unit 計量（SMP 字元計 2 單位）。
- 驗證：`core/tests/engine_vertical.rs`（`opens_vertical_with_the_first_rows_and_zero_selected`、`down_right_space_select_next_and_scroll_one_row_at_the_bottom`、`switching_while_a_horizontal_window_is_open_changes_nothing_until_it_reopens` 等）；`core/tests/engine.rs` 的 `grid_expanded_keys`、`grid_scrolls_to_keep_the_selected_row_visible`、`pick_follows_candidate_first`；`core/tests/engine_w8_core.rs`（`active_span_*`、`vertical_expand_*`、`page_*`）。

### 4.4 其他細則

- 候選邊界：↑↓ 在第一個、最後一個停住不繞回；只有收合時的空白鍵會從最後一頁繞回第一頁。候選為空時不開窗，空白與 ↓ 是「已處理、忽略」。
- 游標位置：`cursor_utf16` 等於游標前的顯示字元的 UTF-16 長度加未完成音節的 UTF-16 長度；一個音節在顯示字串裡佔一個字元，標點則佔它的固定詞的字數（`⋯⋯` 佔兩個）。
- 直通的輸出（規則 1、22）是目前狀態的快照：`handled` 0、`commit` 空。
- **前文與組字開始**：殼只在沒有修飾鍵（或只有 Shift）的字元鍵開始組字前呼叫 `set_left_context`。其他在空組字區開始組字的鍵（例如 Ctrl+\）沒有先設前文，Backspace 刪到空與只有未完成符號時按 Esc 也不清前文，所以核心在 `key()` 進來時，若組字區是空的（沒有音節、沒有進行中的英文、沒有未完成符號、沒有開著的數字緩衝），而且上一個鍵之後沒有呼叫過 `set_left_context`，就先清掉前文與漢字對集合；組字中不清。
- 取代後的 Backspace：同一欄被取代時新符號直接換掉舊符號，不會還原舊符號。
- 中英切換：系統的「使用大寫鎖定鍵切換輸入方式」切換時系統停用本輸入法，殼在停用時送出或丟棄組字區；Caps Lock 帶著的按鍵走規則 1。另有選用的單按 Shift 切換（§9）。

## 5. 組字區

### 5.1 單位與顯示

- 單位的種類見 §1。標點與英文 token、空白單位都是「長度 1 的固定詞」，切開解碼的段落，Backspace 與方向鍵整個處理一次。
- 游標在單位之間移動；在游標處插入的單位把右邊的固定詞整段右移（右移的固定詞清掉學習用的前文鍵 `key`）。
- 畫面字串由自由段的第一名和固定詞依序串接。沒有語言模型時（unigram）每段用 `decode_beam` 取第一名。

### 5.2 上限 128 個單位（習慣 1 為 31 個單位並送出前段）

- `key_scheme == 0`（預設／Mac 版）：`MAX_SYLLABLES` = 128。音節、標點、英文 token、數字串 token、空白單位各算一個單位；插入第 128 個單位後立刻送出整段（`handled` 1），組字區清空，學習照一般送出處理。
- `key_scheme == 1`（微軟注音習慣）：`MS_MAX_SYLLABLES` = 31。最多保留 31 個單位在組字區；當插入單位（或選取預測詞展開）使組字區超過 31 個單位時，自最前端取解碼後的第一段詞（`path` 或 `unigram_spans`，夾於 `1..syls.len()`），只對該前段執行學習、把已送出文字併入 `left` 並平移剩餘 `syls`／`cursor`／`fixed`／游標索引欄位後重新解碼，迴圈直到組字區不超過 31 個單位，剩餘組字留著不清空。
- 預測的單位上限 `ABBR_MAX_UNITS` 不變，完整音節數加單位數在習慣 0 不超過 128（習慣 1 下容許達 `MS_MAX_SYLLABLES + 1 = 32`）。
- 設計取捨：上限 128 讓長句不被中途送出（蘋果注音 51 字全在組字區），同時限制每鍵延遲與文字留在記憶體的時間；128 超過會意的視窗（ctx 64），所以長段需要 §5.3 的前段固定。習慣 1 則對齊微軟注音 31 單位的行為。

### 5.3 長段前段固定（`cap_snapshot`、`cap_freeze`、`cap_refreeze`）

- **自由段**：組字區裡兩個固定詞（手動改選的詞、凍結詞、標點、英文 token、數字串 token、空白單位）之間、或頭尾到固定詞之間的連續音節，也就是語意校正工作會拿去當一段的範圍。
- **視窗 W**：載入的會意檔頭的 `ctx − 3`（出貨的 ctx 是 64，W 是 61）；沒有載入會意時 W 是 61（`CAP_WINDOW_NO_MODEL`）。減 3 是因為 `ll_many` 會先丟掉前文鍵的字讓鍵加候選塞進視窗，留 2 個字的位置給最多 2 個漢字的前文鍵。W、自由段長度都以字數計（候選的字元數，`TooLong` 用的同一個單位），不是音節數。
- **規則**：自由段的字數超過 W 時，從這段的開頭往後一個詞一個詞固定成凍結詞，一直固定到剩下的字數 ≤ W − H（`CAP_BUFFER` H = 16；W 不大於 H 時 H 當 0）。跨過「段尾往前 W − H 字」那一點的詞也固定。因此自由段落在 45 到 61 字之間，往尾端打字時大約每 16 個字才有一鍵解碼兩次。
- **每一個鍵（`key()` 與 `pick()`）的順序**：
  1. 進來時、`dispatch` 之前，存下當下的 `path` 與 `syls`（已套用的重排結果都在 `path` 裡）。只在這一鍵可能讓自由段超過 W 時才存（顯示字數加一鍵最多加的字數再加 2 超過 W），而且要有 n-gram 語言模型；沒有語言模型（unigram，沒有 `path`）時不固定。
  2. 照一般規則處理這個鍵。
  3. 只有這一鍵真的重新解碼了（世代號變了）而且組字區不空時才做：第 1 步的 `path` 各詞音節數加起來要等於第 1 步的 `syls` 長度，且這一鍵之後的 `path` 也對得上之後的 `syls`，否則什麼都不固定。對每個超過 W 的自由段，依第 1 步存下的詞，一個詞一個詞固定，凍結詞的內容取第 1 步 `path` 裡的那個詞。
  4. 第 3 步至少固定一個詞時，用新狀態重新解碼並重建這一鍵的輸出（`handled`、`commit` 照 `dispatch` 的），所以畫面上的組字、游標與之後 Enter 送出的字串是同一份。
- **第 3 步停下的條件**（碰到就不再往後固定）：
  - 詞超出第 1 步的 `syls` 與這一鍵之後的 `syls` 的最長共同前綴（這一鍵插入、刪除或預測選取改到的位置及其後面）。
  - 詞在這一鍵之前是自由的，而且它的結尾離最長共同前綴不到 M = 4（`CAP_EDGE`）個音節。游標在長段中間打字時，剛打的音節不能在下一鍵就被固定成單字，多音節詞才組得起來。第 1 步組字區裡已經是凍結詞的舊詞不受這條限制（釋放後再固定回去）。
  - 詞落在這一鍵被 ⌘⌫ 遺忘而放開的範圍（遺忘要在畫面上生效，不能被立刻固定回去）。
  - 詞和它的音節在詞庫的分數查不到（`best_lp_delta` 為空）。
- **凍結詞的釋放**：這樣固定的詞和改選後的凍結詞（§6.3）是同一種，釋放規則照舊（§6.4、§6.5）；釋放後同一鍵的第 3 步若這段又超過 W，就再固定一次，等於取消那個交界的合併。手動改選的詞本來就固定，第 3 步不碰它。凍結詞不學習。
- **不變的部分**：組字區從來沒有自由段超過 W 字時，解碼與輸出和沒有這條規則時逐位元組相同。不論語意校正開或關、有沒有載入會意都固定，因為固定後前段不再解碼，每鍵的解碼時間就不隨組字區變長。
- **非同步重排**：重排在背景跑，套用可能晚於下一鍵。「固定成會意改過的字」只對那一鍵之前已經套用的結果成立；在每鍵套用後才送下一鍵的重播（`shanjie-replay --rerank each`）下是確定的，不等套用的重播下前段固定成 n-gram 的字。
- **取捨（量測）**：H = 0 時超過 W 之後幾乎每鍵都要再固定一個詞、解碼兩次（單鍵最大值約 26 ms，預期 13 到 17 ms），所以固定時一次固定到 W − 16。M = 4 是因為 `b <= lcp` 的版本會把剛打的「ㄉㄧㄢˋ ㄋㄠˇ」固定成「店腦」。

### 5.4 驗證

- `core/tests/engine_cap.rs`（只在 release 編譯，70 到 128 個音節且帶語意校正，debug 跑太慢）：
  - `the_model_window_is_64`：出貨會意的 ctx 是 64。
  - `the_head_of_a_long_composition_is_frozen_word_by_word`：連打 70 個音節（沒有標點、每個工作跑完再打下一鍵）：每個工作的每個候選都 ≤ W 字、沒有 `TooLong`，凍結的詞是上一鍵畫面上的樣子，輸出的 `preedit` 等於 Enter 會送出的字串，會意改過的字移出視窗後仍是改過的樣子。
  - `a_syllable_typed_in_front_of_the_stretch_freezes_nothing_after_it`：61 字的自由段，游標移到第一個音節後打一個音節，新音節與它之後的詞不固定、不出錯。
  - `the_word_being_typed_in_the_middle_is_not_frozen_as_a_single_character`：Home 之後連打「ㄉㄧㄢˋ ㄋㄠˇ ㄓㄨㄛ」，前兩個音節沒有被固定成單字（拿掉 M 時失敗）。
  - `a_frozen_word_that_merges_with_the_new_syllable_is_frozen_again`、`a_piece_left_by_backspace_is_frozen_again_when_a_syllable_follows`：釋放後同一鍵再固定。
  - `rerank_off_freezes_the_head_and_shows_the_ngram_first`：重排關也固定，顯示是凍結詞加自由段的 n-gram 第一名。
  - `deleting_a_mark_between_two_long_sentences_freezes_the_front_one`：兩段各 40 字、中間一個標點，刪掉標點的那一鍵前段固定。
  - `the_128th_unit_sends_and_the_127th_does_not`。
  - `keys_that_decode_nothing_leave_the_state_alone_and_a_fitting_key_decodes_once`：←、↓ 開窗等不解碼的鍵不動 `path`、`display`、世代號與等著的重排工作；沒有固定任何詞的鍵只解碼一次。
  - `the_freeze_has_a_buffer_and_needs_neither_the_rerank_nor_the_model`：四種設定各連打 128 個音節，每個自由段都 ≤ W，解碼兩次的鍵數 ≤ ⌈(字數 − W) ÷ H⌉ + 1（拿掉緩衝或把條件寫成「語意校正開」時失敗）。
  - `a_word_the_user_picked_is_never_frozen_over`：手動改選的詞不被固定動到。
  - `a_forgotten_head_word_is_not_frozen_back_in_the_same_key`、`a_composition_typed_before_a_model_has_no_path_to_freeze_from`、`rows_rebuilt_by_a_forget_come_from_the_decode_after_the_freeze`。
- 延遲：`core/tests/engine_predict.rs` 的 `timing_composition_cap_128_syllables`（`cargo test --release -p core --test engine_predict timing_composition_cap -- --ignored --nocapture`，低負載下跑）。重播 128 個音節的長句（語意校正開、會意與常談載入），5 輪取中位數，斷言語意校正開的按鍵路徑 p95 < 16 ms、`RerankJob::run` 的 p95 < 300 ms、語意校正關的按鍵路徑 p95 < 16 ms（兩個 16 ms 由 `core/tests/common/key_budget.rs` 提供；這個測試標了 `#[ignore]`，只在本機與延遲關卡跑，兩處都是 16 ms）。驗收時量到按鍵路徑 p95 約 13 ms、`RerankJob::run` 約 40 ms，單鍵最大值低於 50 ms。GitHub Actions 的 macOS runner 太慢，這個測試在那裡不過（語意校正關的每鍵 p95 量到 25～31 ms），所以只在閒置的 Mac 上判；`latency-gate.yml` 照報它的數字（`docs/spec/release-and-ci.md` §8.4）。
- 重播評測：`shanjie-replay --rerank each`（與 `core/tests/engine_replay.rs`）在 dev302、打字測驗、錯字回報，聊天與書面兩種設定，`top1_sha256` 和固定規則加入前相同（評測集沒有超過 32 個音節的列，不會碰到這條規則）。

## 6. 候選與固定詞

### 6.1 候選範圍與排序

- 設 a 為游標位置。在 `key_scheme == 0` 下，可用來列候選的音節是游標左邊連續、不含標點的那一段（`avail`）；a 為 0 時改用游標右邊、從位置 0 開始連續不含標點的那一段。長度為 0（游標左邊緊鄰標點，或 a 為 0 而第一個單位是標點）時，空白鍵與 ↓ 是「已處理、忽略」，標點另有候選（§8.3）。（在 `key_scheme == 1` 下，S2 `↓` 改依 §4.1.1 規則 `15d` 取 `start = a`〔`a < N` 句首／句中往右連續非標點段〕或 `start = N − 1`〔`a == N` 句尾末字〕，規則 `16u` 第 3 次 `↑` 則取 `[a − 1, a)` 單字清單；`key_scheme == 0` 不變。）
- `key_scheme == 0` 列出讀音等於 `音節[a−L..a]`（a 為 0 時是 `音節[0..L]`）的所有詞（`key_scheme == 1` 依規則 `15d` 列出 `音節[start..start + L]`，或規則 `16u` 第 3 次 `↑` 之 `[a−1, a)`），L 從 `min(max(詞庫最長讀音, 4), 可用長度)` 遞減到 1；同一個 L 內：選字記憶裡這個讀音的新詞先列（權重由高到低），再照詞庫順序（分數由高到低）；同一個字串只出現第一次。
- 開窗的鍵之前顯示著未進入的預測列時（`key_scheme == 0` 及 `key_scheme == 1` 的 S1 未完成音節），清單最前面是預測列的項目，詞庫清單接在後面並去掉預測列已有的詞（`docs/spec/prediction.md` §5；`key_scheme == 1` 的 S2 `↓` 與規則 `16u` 第 3 次 `↑` 不夾帶被動預測列項目）。
- 異體寫法：詞庫載入時已把少用寫法的分數壓到常用寫法之下，所以清單裡常用寫法在前；預測列帶進窗之後少用寫法在前時，再把少用寫法移到常用寫法的緊後面（少用寫法帶學習權重時不移）。不受任何設定影響（`docs/spec/decoder.md`）。
- 模糊輸入開著時，清單在所有完全吻合的詞之後列出容錯得到的詞（長讀音在前、同讀音照分數；含詞庫沒有的音節時，鄰鍵的詞在前、單一注音裡鄰鍵沒有的詞在後）；變調與口語讀音開著時（預設），完全吻合的詞裡含那個讀音的 `colloq` 列（`docs/spec/decoder.md` §8.7），同一段再接變調、輕聲音節的單字替代讀音與輕聲來源得到的詞（`docs/spec/decoder.md` §6.6）；選了經替代讀音得到的詞以後那一段換成詞的詞庫讀音。
- 分頁：收合每頁 9 個；開啟時在第一頁、選取第 0 個。
- 驗證：`core/tests/engine.rs` 的 `row15_candidate_range_order_and_dedup`、`candidates_never_span_punctuation`。

### 6.2 選字與固定詞

- 選了長度 L 的詞 w，在 `key_scheme == 0` 下就把區間 `[a−L, a)`（或 `[0, L)`）固定成 w；與既有固定詞重疊的移除；游標不動。（在 `key_scheme == 1` 依 §4.1.1 規則 `15d` 或規則 `16u` 第 3 次 `↑` 開窗後選取長度 L 的詞 w 時，則將區間 `[start, start + L)` 固定成 w 並將游標移至 `start + L`；`key_scheme == 0` 不變。）固定詞的分數用它紀錄的分數；紀錄不在了（⌘⌫ 遺忘、清除）的新詞，那一段解除固定、照未固定重新解碼，不回錯誤。
- 固定詞隨編輯調整：在游標插入或刪除單位時，完全在左邊的固定詞不動，完全在右邊的跟著平移，跨過該位置的移除（凍結詞例外，§6.4、§6.5）。
- 重算：組字區有變動就重算畫面字串。固定詞把音節切成幾段，每段自由區間各自解碼取第一名，再和固定詞依序串接；有語言模型時左邊緊鄰的固定詞當前文，是標點則用句首。
- 驗證：`core/tests/engine.rs` 的 `fixed_one_syllable_word_survives_edits_and_is_removed_with_its_syllable`、`fixed_two_syllable_word_shifts_and_is_removed_when_cut`。

### 6.3 改選後其他字不動（`choose`、`freeze_outside`）

有語言模型時，候選窗改選一段（或預測選取、滑鼠點選）之後，那一段以外、改選前已經顯示的詞全部固定成凍結詞（`frozen`，`pre`、`key` 都是空，送出時不學、不遺忘）：

1. 完全在範圍外的詞（含標點）：整個固定。已經是固定詞的不重複加；詞庫在該讀音沒有這個詞（例如經鄰鍵或模糊音讀出來的，`refresh_lm` 以它站的讀音計分）時留給解碼；標點與學習過的新詞照樣固定。
2. 和範圍部分重疊的詞：字數等於音節數時，範圍外的每個音節各自看顯示的字，詞庫在該音節有這個單字就固定成單字，沒有就留給解碼；字數不等於音節數的詞，範圍外的音節不固定。
3. 改選的那一段照一般規則加入（學習的 `pre`、`key` 語意不變）。
4. 路徑上每個詞帶它佔的音節數（解碼器逐詞給出），不用字數推算：疊加層可以有字數與音節數不同的條目。
5. 候選窗裡讀音正好是游標前已打音節的預測項目，就是詞庫在這個範圍的候選，照改選處理；其他預測項目（補完未完成音節、縮寫、往後補字）和直接從預測列選，也凍結 `[起點, 游標)` 以外的詞（例：「以備」後從預測列選「時」→「以備時」，而不是重新解碼成「已被時」）。選標點替代字、英文 token 的寫法時同樣凍結範圍外的詞。
6. 沒有語言模型（沒有 `path`）時不凍結。
7. 語意校正：固定的詞不屬於任何自由段，重排只動沒被固定的段落，所以改選之後範圍外的字（含重排選過的）不會再被重排改動。
8. ⌘⌫ 遺忘的範圍見 §6.6。

設計取捨：照蘋果注音實測，改選只動選的那一段，其他已經顯示的字不動；小麥注音是重新解碼其餘的字。

驗證：`core/tests/engine_repick.rs` 的 `freeze_reported_case_banhkong`、`freeze_row_133_six_steps`（拿掉 `freeze_outside` 時書面設定失敗）、`freeze_teaches_only_the_picked_span`、`freeze_partial_overlap_keeps_the_second_character`、`freeze_words_outside_stay`、`freeze_keeps_a_word_with_fewer_characters_than_syllables`、`freeze_leaves_a_syllable_without_a_single_entry_to_the_decoder`、`freeze_partial_overlap_of_a_mismatched_word_is_left_to_the_decoder`、`prediction_row_starts_inside_a_frozen_word`。

### 6.4 插入音節（`insert_token`、`release_frozen`）

- 先把「刪除拆出」的單字全部放開（§6.5；只在新打的是音節時，插入標點、英文 token、空白單位不放開）。
- 插入點落在多音節凍結詞內部時，不整個移除，改逐音節拆成單字凍結詞（字數等於音節數，而且該音節有這個單字條目的才保留，其餘交給解碼）；這次拆出的單字不當這次插入的放開候選。手動改選的固定詞照一般規則整個移除。
- 緊貼插入點的左鄰凍結詞（`end == 游標`）與右鄰凍結詞（平移後 `start == 游標 + 1`）是放開候選；標點、手動改選的詞不是，插入的單位本身是標點時也沒有候選。先拿掉候選做一次暫定解碼；某個候選只有在暫定路徑裡有一個詞涵蓋它的全部音節加上新音節時才放開，其餘放回再解碼；放回之後再檢查一次放開的是否仍被涵蓋（最多再兩次解碼，候選最多兩個）。
- 放開的詞與新音節都是自由的，不再被固定，之後打的音節可以再改寫它們（例：「她是」＋ ㄐㄧˋ ㄓㄜˇ →「她是記者」，與蘋果注音相同）。例外是 §5.3：放開後的自由段超過 W 時同一鍵再固定。
- 驗證：`insert_after_repick_merges_with_the_frozen_neighbour`、`insert_that_does_not_merge_keeps_the_frozen_word`、`insert_with_a_frozen_word_on_each_side`、`insert_inside_a_frozen_word_keeps_both_halves`、`apple_case_1_typing_on_after_a_repick_rewrites_the_neighbour`、`apple_case_4_typing_on_after_a_repick_gives_the_new_word`。

### 6.5 刪除音節（`remove_syllable`）

- 刪除前，畫面路徑上含該音節的詞（解碼出來的、凍結的、手動改選的都算）若有兩個以上音節，其餘音節就地變成單字凍結詞（有單字條目才保留，其餘交給解碼），標成「刪除拆出」；手動改選的那個詞本身照一般規則移除（待學紀錄跟著消失，拆出的單字是凍結詞、不學）。再刪那個音節，右邊的固定詞平移。標點、英文 token、空白單位只佔一個音節，不受影響。
- 沒有「放開紀錄」：刪字不會把舊字放回（「她世界」Backspace →「她世」）。
- 「刪除拆出」的單字在新打一個音節（`insert_token` 的音節）時、在解碼之前全部放開，照未固定的段落重新解碼（「他世界」Backspace →「他世」，再打 ㄏㄣˇ →「他是很」，與蘋果注音相同）。在那之前畫面照舊保留；Backspace、Delete、方向鍵、改選、送出都不放開。改選與預測選取凍結的詞、手動改選的詞不受影響。
- 驗證：`backspace_after_a_merge_fixes_the_word_again`、`deleting_inside_a_frozen_word_keeps_the_rest`、`backspace_in_a_merged_or_frozen_word_like_apple`、`apple_case_2_backspace_keeps_the_rest_of_a_decoded_word`、`section_15_a_new_syllable_frees_the_pieces_a_backspace_split_off`、`section_15_arrow_keys_do_not_free_the_pieces_but_the_next_syllable_does`、`section_15_a_repick_freeze_is_not_released_by_a_new_syllable`（`core/tests/engine_repick.rs`）。

### 6.6 ⌘⌫ 遺忘與凍結詞

- 候選窗的 ⌘⌫ 遺忘反白的詞時，先查被遺忘的（讀音, 詞）在這個範圍的前文下是否生效（`learned_weight` > 0，精確或最後一字層；全域層不算）。生效才解除和候選範圍重疊的凍結詞再解碼；不生效只刪紀錄，畫面不動。
- 預測列的 ⌘⌫ 從不解除固定詞。
- 這一鍵遺忘的範圍不會被 §5.3 的前段固定在同一鍵固定回去。
- 驗證：`forget_without_records_keeps_the_frozen_words`、`prediction_row_forget_keeps_the_frozen_words`、`candidate_forget_of_an_entry_not_in_effect_keeps_the_frozen_words`、`candidate_forget_of_an_entry_in_effect_frees_the_frozen_word`（`core/tests/engine_repick.rs`）；切詞後遺忘在 `core/tests/engine_learn.rs`。

## 7. 送出

### 7.1 Enter 與 Shift+Enter

- 組字區有字、無修飾鍵的 Enter（規則 19、12a）：送出組字區顯示的整串，未完成的注音符號照它在畫面上的位置一起送出（游標在中間打「你好嗎」← 兩次再打 ㄅ，Enter 送出「你ㄅ好嗎」），然後清空組字區；只有未完成音節時送出那幾個符號（ㄅ、ㄋㄧ）。`handled` 1。與蘋果注音實測相同。
- Shift+Enter（規則 19a、12b）：先送出同樣的整串，再直通這個鍵（`handled` 0、`commit` 非空），App 收到換行。蘋果注音相同。
- 候選窗開著、預測列已進入時，Enter 與 Shift+Enter 都是選取（規則 6、1d），不送出也不換行。
- Option、Command、Control＋Enter 走規則 1，直通且不改狀態（Enter 不是規則 1o 的鍵）；數字鍵盤的 Enter 與 Return 同一種按鍵。
- 學習只看組字區已解出的部分（`learn_commit` 的輸入是解碼後的顯示文字，不含未完成符號）；未完成的符號不學、不進前文鍵。預測列清掉。
- 驗證：`core/tests/engine.rs` 的 `enter_commits_what_is_shown_unfinished_symbols_included`（只有未完成音節、尾端有未完成音節、游標在中間、Shift+Enter 有無未完成音節、⌘Enter 直通且規則 13 仍吃掉 ↑）；`macos/Tests/ShanjieKitTests/ShellTests.swift` 的 `testShiftEnterCommitsThenPassesTheKeyOn`。

### 7.2 其他送出路徑

- **規則 21**：組字區有字時按了核心不處理的鍵（Shift＋非標點、Tab 等），送出組字區再直通這個鍵。標點排列 1 下的 Shift+2～8，以及啟用 `half_punct_mask`（§8.1）時勾選的 Shift 鍵（如 Shift+2～8、Shift+-）皆屬標點，照規則 2，不屬本條。
- **自動送出**：第 128 個單位（§5.2）。
- **`reset`**：模式 0 送出目前顯示的整串（含未完成音節，與 Enter 相同，所以失焦時打的注音不會無聲消失；開著的英文段以它的寫法送出，`docs/spec/english-mixed.md` §4.4，也與 Enter 相同）後清空，不學習；模式 1 丟棄；模式 2 先丟掉未完成音節（可省略韻母的多個單位是全部，也就是規則 12 Esc 清掉的範圍），再照模式 0 送出剩下顯示的整串並清空，只有未完成音節時送出空字串；其他值回 2。三者都清掉組字區、固定詞、前文（含漢字對集合），不清語言模型、設定與 ASCII 狀態。殼在 `commitComposition`、停用（輸入框變成密碼欄時改丟棄）、組字擁有者改變、表外按鍵時呼叫模式 0 或 1；模式 2 只用在單按 Shift 切到英數、而核心的 ASCII 狀態不可用時（倚天排列、可省略韻母，§9.2）。驗證：`core/tests/engine_english.rs` 的 `reset_commit_finished_drops_the_unfinished_syllable`、`core/tests/engine.rs` 的 `reset_modes_equal_fresh_engine`。
- 送出、Esc 清空、`reset` 時，連同固定詞清掉所有組字狀態。
- 驗證：`reset_modes_equal_fresh_engine`、`auto_commit_at_128th_syllable`（`core/tests/engine.rs`）。

### 7.3 Enter 等目前的語意校正（殼）

- 問題：殼每處理一鍵就把整個組字區重新解碼，前一次套用的語意校正結果在這個鍵的重排工作跑完前不在畫面上；Enter 在那之前到，會送出 n-gram 的字，連畫面上已經改對的段也變回去。
- 做法：Enter（`KeyMap` 對到 Enter 的鍵，含數字鍵盤的 Enter 與 Shift+Enter）、組字區有字、語意校正開著、候選沒有選取（候選窗開著或預測列已進入時核心一律不套用，所以不等），而且這個 session 與目前引擎有重排工作在跑或排隊時，殼在主執行緒等那些工作完成並照現有規則套用，再把 Enter 交給核心。
- 等候放在 `claim()`、`applyProfile`、`syncAscii` 之後、Enter 的 `send` 之前（放在前面，設定變更會讓工作過期）。
- 上限 `ENTER_RERANK_WAIT_MS` = 100 ms，**整次 Enter 一個期限**：Enter 到時用單調時鐘算期限，有一個在跑、一個在排隊時每次等候只給剩下的時間；過了期限就送出畫面上的字（沒有等候時的行為），還在跑的工作完成後被丟掉。等候期間主執行緒不處理別的事件，所以按鍵順序不變。
- 實作約束：阻塞式等候，用每個工作各自的信號量（初始 0，`run()` 回傳之後才發訊號，不共用一個）；不用巢狀 run loop，不用無上限的 `wait()`；碼在發訊號之前寫進盒子（`Synchronization.Mutex`）。等到之後由殼直接呼叫完成處理（`rerankFinished`，與非同步完成同一條路徑），原本排進主佇列的那次回呼只在「handle 還是殼目前的執行中 handle 而且還沒完成」時才處理，比對用強參照 `===`，所以同一個工作只完成一次、`rerankRunning` 不會卡住。
- 已知限制：推論佇列的 QoS 是 `.userInitiated`，等候本身不再另外提升它的優先權；負載高時仍可能逾時，退回舊行為。同步套用回 4（引擎重設）時照舊由 `fail()` 處理。
- 設計取捨：上限取高於量到的最大值（虛擬機上最後一個重排工作 33 到 84 ms，Mac 上 dev302 每列 p95 約 12.6 ms）。這是「按鍵不等語意校正」的唯一例外，只有 Enter 等，而且只在有工作時；其他送出路徑（換 App、點滑鼠、`commitComposition`、自動送出）不等。
- 驗證：`macos/Tests/ShanjieKitTests/RerankTests.swift` 的 `testEnterWaitsForTheRunningJobAndSendsTheRerankedText`、`testEnterWaitsForTheRunningAndTheWaitingJob`、`testEnterAfterTheLimitSendsTheShownTextAndTheQueueGoesOn`、`testEnterDoesNotWaitWithoutAJobOrWithTheSwitchOffOrAnEmptyOrSelectedComposition`、`testOneDeadlineForTheWholeEnter`、`testEnterWaitsForTheRealQueue`（真實佇列；出貨常數 100 ms 另斷言）。指令：`make test-swift`；資料競爭另用 `swift test --sanitize=thread --filter RerankTests` 檢查。

## 8. 標點

### 8.1 按鍵

| 按鍵 | 輸出 | 按鍵 | 輸出 |
|---|---|---|---|
| Shift+, | ， | Shift+[ | 『 |
| Shift+. | 。 | Shift+] | 』 |
| Shift+/ | ？ | Shift+9 | （ |
| Shift+1 | ！ | Shift+0 | ） |
| Shift+; | ： | Shift+` | ～ |
| Shift+\ | ｜ | Shift+' | “ |
| Shift+= | ＋ | Ctrl+\ | 、 |

單按也是標點的鍵（該鍵在目前排列不是注音鍵或聲調鍵時才算）：

| 按鍵 | 輸出 | 按鍵 | 輸出 |
|---|---|---|---|
| [ | 「 | ] | 」 |
| \ | 、 | ' | ‘ |
| = | ＝ | ` | · |

Option 表（規則 1o；修飾鍵恰為 Option，或 Option 加 Shift）：

| 鍵 | Option | Option+Shift |
|---|---|---|
| `` ` `` | ｀（U+FF40） | ～（U+FF5E） |
| `1` `2` `3` `4` `5` `6` `7` `8` `9` `0` | １２３４５６７８９０（U+FF11–FF19、U+FF10） | ！＠＃＄％＾＆＊（）（U+FF01、FF20、FF03、FF04、FF05、FF3E、FF06、FF0A、FF08、FF09） |
| `-` | —（U+2014） | ＿（U+FF3F） |
| `=` | ＝（U+FF1D） | ＋（U+FF0B） |
| `[` | 「（U+300C） | 『（U+300E） |
| `]` | 」（U+300D） | 』（U+300F） |
| `\` | 、（U+3001） | ｜（U+FF5C） |
| `;` | ；（U+FF1B） | ：（U+FF1A） |
| `'` | ‘（U+2018） | “（U+201C） |
| `,` | ，（U+FF0C） | 《（U+300A） |
| `.` | ．（U+FF0E） | 》（U+300B） |
| `/` | ／（U+FF0F） | ？（U+FF1F） |
| a–z | 全形小寫 ａ–ｚ（U+FF41–FF5A） | 全形大寫 Ａ–Ｚ（U+FF21–FF3A） |

- Option 表照蘋果注音在虛擬機（macOS 26.6.2）用 HID 層的按鍵事件實測（2026-11-20）：上表字母以外的 42 格全量過，字母量了 a、u 兩個鍵，其他字母照同一個規律，沒有量。蘋果注音的 Option+Shift+B／L／H／E 另有功能（符號視窗、尋找輸入碼、半形標點、說明），善解不做，這幾個鍵照字母出全形大寫。組字區空時字元進組字區、不直接送出（接著的 Return 被吃掉、送出那個字元）；組字區有完整的字時插在游標處（ㄘㄜˋ 之後按 Option+; 再按 Return 得到「測；」）；最後是未完成音節時沒有作用（只有 ㄘ 時按了再按 Return，送出的是 ㄘ；「測」後接 ㄘ 時得到「測ㄘ」）。蘋果注音的半形英文模式下 Option 沒有效果，見 §9.2。程式裡是 `OPTION_KEYS`、`OPTION_PLAIN`、`OPTION_SHIFT`（各 21 個）與 `option_char`。非美式鍵盤配置照實體鍵位（§2.2），沒有量。
- 驗證：`core/tests/engine_option.rs`（每一格在空的組字區插入、Enter 送出，規則 2 有同一個字元的鍵時兩者輸出逐欄位相同；有字時插入；每一種吃掉的狀態在之後的按鍵序列上與沒按時逐欄位相同，含待歸鍵；ASCII 狀態與帶 Command、Control、Caps Lock 的組合、Option 加方向鍵、Backspace、空白、Enter、Tab 照規則 1 直通）。
- Shift 表只認修飾鍵恰為 Shift；單按表只認沒有修飾鍵。倚天排列的 `'`、`=` 是注音鍵，照舊。程式裡是 `SHIFT_PUNCT`（13 個）與 `PLAIN_PUNCT`（6 個）；標點排列 1 和它們不同的格另放在 `SHIFT_PUNCT_1`（8 個）與 `PLAIN_PUNCT_1`（2 個），查不到的鍵用排列 0 的表。
- **標點排列**（`shanjie_engine_set_punct_layout`，殼的偏好鍵 `punctLayout`）：0 是上面的表（蘋果注音，預設；殼的值 `apple`，沒有值或不認得的值也是），1 是小麥注音的排列（殼的值 `mcbopomofo`）；其他值回 2、狀態不變。回傳碼與快照同 `set_candidate_vertical`（畫面上的東西不變，快照等於呼叫前的輸出），下一個鍵就照新值。排列 1 只有下面 10 格和排列 0 不同，其餘的鍵照排列 0：

  | 按鍵 | 排列 0（蘋果注音） | 排列 1（小麥注音） | 詞庫列 |
  |---|---|---|---|
  | `'` | ‘ | 、 | `_punctuation_Standard_'` |
  | Shift+`'` | “ | ； | `_punctuation_Standard_"` |
  | `\` | 、 | ＼ | `_punctuation_\` |
  | Shift+2 | 不是標點 | ＠ | `_punctuation_@` |
  | Shift+3 | 不是標點 | ＃ | `_punctuation_#` |
  | Shift+4 | 不是標點 | ＄ | `_punctuation_$` |
  | Shift+5 | 不是標點 | ％ | `_punctuation_%` |
  | Shift+6 | 不是標點 | ︿ | `_punctuation_^` |
  | Shift+7 | 不是標點 | ＆ | `_punctuation_&` |
  | Shift+8 | 不是標點 | ＊ | `_punctuation_*` |

  - 來源：repo 裡的小麥注音詞庫 `data/lexicon/mcbpmf-data.txt`（MIT）。一個鍵在美式鍵盤上打出的字元 c，先取 `_punctuation_Standard_<c>` 的第一筆，沒有再取 `_punctuation_<c>` 的第一筆。詞庫裡其他和排列 0 不同的鍵（`` ` ``、Shift+-）不改，照排列 0（`` ` `` 是 ·，Shift+- 不是標點）。小麥注音 App 本身的行為沒有實打量過〔推論：照它的詞庫〕。
  - 排列 1 新增的標點鍵和其他標點鍵一樣走規則 2（丟掉未完成音節、關候選、插入組字區、不送出），僅於按鍵習慣 0（Mac）生效（按鍵習慣 1 一律走 §4.1.1 規則 1m／2m）；單按的鍵只在它不是目前鍵盤排列的注音鍵或聲調鍵時才算（倚天排列的 `'` 照舊是注音鍵，`\` 不是注音鍵，是「＼」）。規則 1、1o（Option 表）、ASCII 狀態（§9.3）、中英混打的 Shift＋字母、英文段與數字串開著時的規則都不變；標點候選（§8.3）照輸出的那個標點查表，不另加表。
  - 殼每次建引擎都重送（`docs/spec/macos-shell.md` §2.1）；Windows 版僅於 `KeyScheme = 0`（Mac）生效。
  - 驗證：`core/tests/engine.rs` 的 `punct_layout_1_cells_are_the_lexicon_rows`（10 格的期望值由測試讀詞庫檔產生；空組字區插入、Enter 送出；按鍵習慣 0 下有未完成音節時照規則 2、習慣 1 下照規則 2m 出半形 ASCII）、`punct_layout_0_is_unchanged`、`punct_layout_1_leaves_the_other_keys`；殼是 `ShellTests.testPunctLayoutStoresRebuildsAndSurvivesRestart` 與 `SettingsTests.testPunctLayoutPickerDefaultsAndStores`；C 標頭是 `core/tests/c/abi_smoke.c` 的 860–867。
- **部分符號使用半形**（`shanjie_engine_set_half_punct(engine, mask, &out)`；`HALF_PUNCT_ALL_MASK = 0x07FFFFFF`、`HALF_PUNCT_DEFAULT_MASK = 0x006099FF`，預設 `0`）：
  - `mask` 為 `uint32_t` 27 位元遮罩（bits `0..26`），未定義位元（`mask & !HALF_PUNCT_ALL_MASK != 0`）回 `2` 且狀態不變；合法遮罩更新 `half_punct_mask` 並回 `0`（快照 `handled = 1`、`commit = ""`），下一個鍵生效。
  - 生效條件（`half_punct_of`）：`key_scheme == 0`（Mac）、`half_punct_mask != 0`、非 `ascii`、沒有 Option／Control／Command／Caps Lock、且該鍵在目前排列不是注音鍵也不是聲調鍵；與 `english`、`abbr`、LM 是否載入無關。命中時走規則 2 插入 `_punct_<ascii>` 固定單位並標記 `from_half_punct = true`，開著的 `drun`／`run` 先照既有邊界吐出再重送；規則 1o（Option／Option+Shift）排在更前且不查此遮罩，仍出全形。`key_scheme == 1`（微軟注音）下改由規則 2m 統一輸出半形 ASCII，不經 `half_punct_of`。
  - 27 位元對應（共 21 個 `Shift+` 鍵與 6 個不按 Shift 非注音鍵；標 `*` 者為 `HALF_PUNCT_DEFAULT_MASK` 預設勾選的 14 鍵）：
    - **bits `0..20`（`Shift+` 鍵，修飾鍵恰為 `MOD_SHIFT`）**：`0` `` Shift+` ``→`~`\*、`1` `Shift+1`→`!`\*、`2` `Shift+2`→`@`\*、`3` `Shift+3`→`#`\*、`4` `Shift+4`→`$`\*、`5` `Shift+5`→`%`\*、`6` `Shift+6`→`^`\*、`7` `Shift+7`→`&`\*、`8` `Shift+8`→`*`\*、`9` `Shift+9`→`(`、`10` `Shift+0`→`)`、`11` `Shift+-`→`_`\*、`12` `Shift+=`→`+`\*、`13` `Shift+[`→`{`、`14` `Shift+]`→`}`、`15` `Shift+\`→`|`\*、`16` `Shift+;`→`:`、`17` `Shift+'`→`"`、`18` `Shift+,`→`<`、`19` `Shift+.`→`>`、`20` `Shift+/`→`?`。
    - **bits `21..26`（單按非注音鍵，無修飾鍵）**：`21` `` ` ``→`` ` ``\*、`22` `=`→`=`\*（倚天排列為注音 `ㄦ`，維持注音不覆寫）、`23` `[`→`[`、`24` `]`→`]`、`25` `\`→`\`、`26` `'`→`'`（倚天排列為注音 `ㄘ`，維持注音不覆寫）。
  - macOS 殼偏好鍵：`halfPunct`（Bool，預設 `false`）與 `halfPunctMask`（`Int`/`UInt32`，預設 `0x006099FF`，讀取時與 `0x07FFFFFF` 做位元 AND）；總開關關著時送 `0` 給核心並保留 `halfPunctMask`。殼每次 `build()` 與背景詞包重建皆重送（`docs/spec/macos-shell.md` §2.1）。
  - 驗證：`core/tests/engine_half_punct.rs`、`core/src/ffi.rs`、`core/tests/c/abi_smoke.c`（`run_half_punct`）、`macos/Tests/ShanjieKitTests/HalfPunctShellTests.swift`。
- 表照蘋果內建繁體注音（`com.apple.inputmethod.TCIM.Zhuyin`）用只對自己視窗送鍵的探測程式實測，沒有複製蘋果的任何資料檔。
- 驗證：`core/tests/engine.rs` 的 `row2_unshifted_bracket_row_is_punctuation`、`row2_punctuation_goes_into_the_composition`。

### 8.2 標點是組字區的單位

- 按標點鍵：丟掉未完成音節、關閉候選，把標點插入游標處，游標移到它右邊；不送出任何東西（`handled` 1、`commit` 空）。組字區原本是空的也一樣，標點自己成為組字區，按 Enter 才送出。這樣打完「你好，」後順手按 Enter，不會在聊天 App 裡把訊息送出去。
- 內部：讀音 `_punct_<標點字>`，同時是一個長度 1 的固定詞，固定詞依 `start` 排序；判斷是否為標點只看讀音是否以 `_punct_` 開頭。選字不會移除標點固定詞（候選範圍不跨過標點）。
- 編輯：←→、Home、End 當一格跳過；Backspace、Delete 刪整個標點；算進 128 個單位。
- 解碼：標點是句子邊界。左邊緊鄰標點的自由段，前文用句首；右邊緊鄰標點的自由段，用句尾結束。所以 `A，B` 的畫面字串等於 A 單獨解碼加「，」加 B 單獨解碼。標點固定詞不查詞庫分數（分數記 0）。
- 規則 21 不變：Shift＋非標點仍屬規則 21。哪些 Shift 鍵是標點看標點排列與 `half_punct_of`（§8.1）：未啟用 `half_punct_mask` 時，排列 0 下 Shift+2～8 與 Shift+- 不是標點、排列 1 下 Shift+2～8 是；啟用 `half_punct_mask` 後，勾選到的 Shift 鍵（含 Shift+2～8 與 Shift+-）一律由 `half_punct_of` 走規則 2 成為半形標點單位，不落入規則 21。
- 驗證：`punctuation_is_one_cell_for_editing`、`punctuation_counts_toward_the_limit`、`candidates_never_span_punctuation`（`core/tests/engine.rs`）；標點是句子邊界的測試是 `core/tests/engine_lm.rs` 的 `punctuation_is_a_sentence_boundary`。

### 8.3 標點候選

- 游標左邊緊鄰的單位是標點（或游標為 0 而第一個單位是標點；`key_scheme == 1` 下 `a < N` 時改看游標處單位 `a`、句尾看 `N − 1`，見 §4.1.1 規則 `15d`）時，空白鍵與 ↓ 開候選：在 `key_scheme == 0` 下，第一個是原本按鍵打出的標點，接著是表裡這個標點的替代，去重；沒有替代時清單只有它自己。在 `key_scheme == 1`（微軟注音）下，不查 `DEFAULT_PUNCT`／`set_punctuation` 標點表、也不做 `half_full` 半轉全展開，清單僅列原本鍵入的字元本身（例：`Ctrl+.` 鍵入「。」後按 `↓` 僅列 `["。"]`，不會出現 `……`、`⋯⋯`）。分頁、選取、數字鍵照規則 3–8／3m–8m。
- 在 `key_scheme == 0` 下，由 `half_punct_of` 插入並標記 `from_half_punct` 的 `_punct_<ascii>` 單位，開候選清單時（空白鍵或 ↓）依序組成（去重，不寫入學習檔）：``[半形符號, 目前標點排列下的全形基準, 次列全形（若有，如 { → 『／｛、} → 』／｝、< → ，／＜、> → 。／＞、` → ·／｀、[ → 「／［、] → 」／］）, 系統／內建標點表對該全形基準的替代]``。`from_half_punct == false` 的半形標點單位（例如 `set_ascii(1)`）維持只有自身一項。
- 選擇：選中的字串取代那個標點的顯示（固定詞的 `word` 換成它），讀音維持 `_punct_<原本的標點>`，所以再開候選時清單不變、第一個仍是原本的標點；它仍是標點單位（句子邊界、一格）。多字元的替代（`⋯⋯`）：顯示與游標位置依單位計算，標點單位的寬度是它的固定詞的字數。
- 候選表的來源：殼在建引擎時讀本機 macOS 的 `CIMPunctuationCandidates.plist`（私有框架的資源，`/System/Library/PrivateFrameworks/CoreChineseEngine.framework/Versions/A/Resources/` 下），轉成核心的格式，用 `shanjie_engine_set_punctuation` 交給核心；repo 與發佈檔不放蘋果的任何資料。檔案不存在或系統更新改了格式時（哪些系統版本有這個檔沒有逐版驗證），讀不到、解析失敗、結果是空的或核心拒收，核心用內建的預設表，殼記一筆固定文字的 log（`punctuation candidates: system table unavailable, using the built-in list`、`punctuation candidates: core rejected the system table, code N`）。
- 表的格式（殼轉換出來、核心接收）：UTF-8，以 `\n` 分行，每行以 `\t` 分欄，第一欄是鍵（恰一個 Unicode scalar），其後至少一欄替代且每欄非空；同一個鍵出現多次時後面的取代前面的。殼的轉換規則與核心相同（鍵不是單一 scalar、鍵或替代是空字串或含 `\t`、`\n`、NUL 的項目整筆略過，逐個 Unicode scalar 檢查），所以核心不會拒收殼產出的表。上限 64 KB、1,000 行。核心的 `set_punctuation`：整份表取代（不是合併），失敗回 2 並保留原表，不重算組字區，`reset` 不清這張表。
- 內建預設表（寫在核心程式碼裡的常數 `DEFAULT_PUNCT`）：

  | 標點 | 預設替代 | 來源 |
  |---|---|---|
  | ， | 〈 《 ︿ ︽ | McBopomofo 詞庫（MIT）`_punctuation_Standard_<` |
  | 。 | ． 〉 》 ﹀ ︾ | 同上 `_punctuation_Standard_>` |
  | ： | ； | 同上 `_punctuation_:` |
  | 「 | 『 《 〔 ｛ 〈 【 〖 | 同上 `_punctuation_{` |
  | 」 | 』 》 〕 ｝ 〉 】 〗 | 同上 `_punctuation_}` |
  | 、 | ＼ ／ | 同上 `_punctuation_\` |
  | 『 | 「 《 〔 ｛ 〈 【 〖 | 本專案（借用「的清單） |
  | 』 | 」 》 〕 ｝ 〉 】 〗 | 本專案（借用」的清單） |
  | ‘ | ’ | 本專案（沒有系統表時仍打得出右引號） |
  | “ | ” | 本專案 |
  | ？ ！ （ ） ～ ｜ ＋ ＝ · | （無） | 各自只有本身 |

- 驗證：`core/tests/engine.rs` 的 `default_punctuation_candidates`、`chosen_punctuation_alternative_replaces_the_mark`、`multi_char_punctuation_keeps_the_caret`、`set_punctuation_validates_and_keeps_the_old_table`；殼 `macos/Tests/ShanjieKitTests/PunctuationTableTests.swift` 的 `testConversionSkipsWhatTheCoreWouldReject`、`testSystemTableReachesTheCore`（讀本機實際的系統檔、交給真的核心，斷言回傳 0 且「，」的候選含「、」；檔案不存在時測試失敗，不靜靜跳過）、`testMissingTableFallsBackToTheBuiltInList`（log 與預設表）。

### 8.4 標點名稱

- 殼在建構時讀本機 macOS 的 `CIMPunctuationDescription_zh_Hant.strings`（和候選表同一個資源目錄），得到「標點 → 名稱」（例 `，` → 全形逗號、`、` → 頓號、`　` → 全形空格），不複製進 repo 或發佈檔。讀不到時候選照常顯示、沒有名稱，記一句 log（`punctuation names: system table unavailable, candidates show without names`）。
- 過濾：鍵或名稱是空字串、含 tab、換行、NUL，或名稱超過 16 個字（`maxName`）的項目略過；超過 1,000 筆（`maxEntries`）的檔不當名稱表。
- 只有完全等於某個鍵的候選才有名稱，所以詞的候選永遠沒有名稱。名稱以小字顯示在標點旁；核心與送出的內容始終是標點本身，點選時殼用顯示的位置對回核心的 `index`，絕不把名稱送出。畫法見 `docs/spec/macos-shell.md`。
- 驗證：`PunctuationTableTests` 的 `testNamesSkipWhatCannotBeShown`、`testSystemNamesReachThePanel`（讀本機系統名稱表，點第二格選到「、」，組字不含名稱；檔案不存在時失敗）、`testWordCandidatesAndMissingNamesShowNoNames`。

## 9. 單按 Shift 切換中英

設定「單按 Shift 切換中英」（殼的偏好鍵 `shiftToggle`）預設關（沒有值當關）。開啟後，單按一下 Shift 在中文和英文（英數狀態）之間切換，游標旁短暫顯示「英」或「中」。設定「用哪一側的 Shift」（殼的偏好鍵 `shiftSide`：`both`／`right`／`left`，沒有值或不認得的值當 `both`）決定哪一側的單按會切換：左右都可（預設）、只有右邊、只有左邊。

### 9.1 單按的判定（`ShiftTap`，不碰 AppKit 的小狀態機）

- 殼的 `recognizedEvents` 含 `flagsChanged`；`Session.handle` 對它永遠回 false，App 看到的 Shift 和沒有輸入法時一樣。
- 每個事件都從旗標重建「哪個 Shift 按著」（左 `0x2`、右 `0x4` 的裝置位元；事件沒有裝置位元時用通用的 Shift 位元），漏掉一個放開事件不會留下過期的狀態。
- **按下**：左或右 Shift 從放開變按下，而且當下沒有其他修飾鍵（Control、Option、Command、Fn）、Caps Lock 燈沒亮。記下按下的時間和另一側 Shift 此刻的狀態。別的修飾鍵動了就取消這次候選。
- **放開**：同一個 Shift 放開時，下面全部成立才切換：
  1. 按下到放開之間沒有任何 `keyDown`（Shift＋字母、Shift＋方向鍵都不算）；
  2. 沒有按過別的修飾鍵、Caps Lock 沒亮；
  3. 期間沒有滑鼠按下（用 `CGEventSource.secondsSinceLastEventType` 查左、右、其他鍵的滑鼠按下距今秒數，比「處理放開事件的時間減按下時間」短就是期間按過；Shift＋點擊不切換；不需要額外權限）；
  4. 另一側 Shift 的狀態和按下時相同：早就殘留在旗標裡、沒有變的位元不擋（藍牙漏了放開、遊戲吃掉事件時，另一側的位元會殘留），按下到放開之間變了才不算；
  5. 按住的時間 ≤ `SHIFT_TAP_MAX` = 0.5 秒；
  6. 放開的是「用哪一側的 Shift」選定的那一側（`ShiftTap.side`；`both` 時兩側都算）。沒選的那一側照樣更新「哪個 Shift 按著」的狀態，只是它的放開不切換（`Outcome` 是 `wrongSide`，排在其他原因全部之後）。
- 取捨：`SHIFT_TAP_MAX` 沒有參考實測值（微軟注音與唯音都沒有文件寫），是避免「按住 Shift 想打大寫又放棄」也切換的推論值。另一個取捨是真的按住一側 Shift、再單按另一側會切換（這個動作沒有別的用途）；只認一側時只看被單按的那一側：只有右邊時，按住左邊再單按右邊會切，按住右邊再單按左邊不切。
- 殼把選定的一側放在執行中的 `ShiftTap` 裡：啟動時從偏好讀；總開關關掉再打開時重建的 `ShiftTap` 帶同一個值；設定頁改了就寫入偏好並改執行中的那一個，下一次放開 Shift 就照新值，不必重開。
- 設定關掉時：`flagsChanged` 一律不處理，每個 App 的英數狀態全部清掉，核心 `set_ascii(0)`。
- 驗證：`ShiftTapTests`（`testLoneTapSwitchesLeftAndRight`、`testAKeyBetweenIsNotATap`、`testAnotherModifierIsNotATap`、`testMouseDownBetweenIsNotATap`、`testAClickBeforeALateHandledReleaseIsNotATap`、`testHeldLongerThanTheLimitIsNotATap`、`testCapsLockOnIsNotATap`、`testHoldingOneShiftAndTappingTheOtherSwitches`、`testAStaleOtherShiftBitDoesNotSpoilATap`、`testTwoShiftKeysPressedTogetherAreNotATap`、`testAMissedLeftReleaseDoesNotSpoilARightTap`、`testOnlyTheChosenSideSwitches`、`testWrongSideIsTheLastReason`、`testTheStoredSideIsBothWhenAbsentOrUnknown`）；真的 `Shell` 是 `ShiftToggleSessionTests.testShiftSideSurvivesRestartAndToggle`，設定是 `SettingsTests.testShiftSidePickerDefaultsStoresAndFollowsTheToggle`。

### 9.2 每個 App 的狀態與殼的按鍵

- 英數狀態每個 App（`client.bundleIdentifier`）各自一個布林，存在殼的記憶體裡（輸入法程序重開就回到中文；新 App 預設中文）。殼在 `activate`、組字擁有者改變、切換、設定關閉時把這個 App 的狀態交給核心（`set_ascii`）。
- **一個控制器只動它自己這個 App**：`Session` 另存 `knownBundle`，最近一次讀到的非空 bundle ID（`activate`、換 owner、切換這三處讀到非空就更新，讀到 nil 或空字串不覆蓋；設定關著時也照樣記）。英數狀態用的 App 鍵在讀到 nil 或空字串時改用 `knownBundle`；`knownBundle` 也是 nil（從來沒讀到過）才用共用的 `""`。這個後備只用在英數狀態的鍵：`applyProfile` 的 bundle、`bundle` 欄位與瀏覽器首音節規則、學習閘門與前文、選單的暫停學習與「這個 App 用聊天設定」，nil 一律照舊。
- **組字區是空的、英數模式**：按鍵直通給 App（`handle` 回 false，不經核心），包括標點與空白。例外是帶 Option 的鍵（下一條），以及「中英文之間自動加空格」開著時，漢字後面的第一個英數字由殼補一個空白送出（`docs/spec/english-mixed.md` §9「英數狀態」；終端機與有 Vim 模式的編輯器除外）。
- **英數模式下帶 Option 的鍵**（Option 或 Option+Shift，沒有 Command、Control、Caps Lock，鍵是 `KeyMap` 的字元鍵，也就是規則 1o 的那些鍵）：Option 沒有效果，出的是那個鍵不帶 Option 的字元，照蘋果注音的半形英文模式（實測 Option 加 `; , . / a` 出 `; , . / a`，再加 Shift 出 `: < > ? A`，直接送出、之後的 Return 照常換行；其他鍵照同一個規律，沒有量）。字元用 `event.characters(byApplyingModifiers:)` 取，修飾鍵只給事件的 Shift（照目前鍵盤配置、保留 Shift、去掉 Option；美式配置下 Option+Shift+; 是 `:`）；不用 `event.charactersIgnoringModifiers`：實測（虛擬機、HID 層的按鍵事件）Option 與 Shift 同時按著時它連 Shift 也沒有套用（Option+Shift+; 是 `;`）。取到的不是一個 ASCII `0x21`–`0x7E` 的字元時照原本的規則。組字區空：殼自己用 `insertText` 送出那個字元並吃掉這一鍵（`handle` 回 true），不經核心。組字區有字、核心的 ASCII 狀態可用（§9.3：標準排列、可省略韻母關；殼的 `asciiOn`）：和下一條一樣送 `ShanjieKey(kind: char, ch: 那個字元, modifiers: 0)`。組字區有字、ASCII 狀態不可用（`asciiOn` 為 false；只有設定或 App 在組字中途改變時才到得了）：殼吃掉這一鍵，不出字、組字區不變（沒有量過，蘋果注音沒有對應的狀態）。帶 Option 的其他鍵（方向鍵、Backspace、空白、Enter 等）與再加 Command、Control、Caps Lock 的組合照舊。
- **組字區有字、英數模式**：殼照常把鍵送進核心，但可印字元的鍵（`event.characters` 是一個 ASCII `0x21`–`0x7E` 的字元，沒有 Control、Option、Command、Caps Lock；帶 Option 的見上一條）送 `ShanjieKey(kind: char, ch: 那個字元, modifiers: 0)`；字元照目前鍵盤配置從 `event.characters` 取（Shift＋`1` 是 `!`），不是鍵帽。空白鍵、Enter、Backspace、Esc、方向鍵照組字區的規則。核心的 ASCII 狀態不可用時（`asciiOn` 為 false：倚天排列、可省略韻母）不送 ASCII 字元。中英混打關不關不影響這一條。
- **切到英數時組字區有字**：核心的 ASCII 狀態可用時（標準排列、可省略韻母關，不看中英混打）組字區留著，不送出；之後打的英文留在同一個組字區，再單按 Shift 回中文繼續打，按 Enter 才整串送出。未完成音節在中英混打開著時變成英文段的開頭，關著時丟掉（§9.3）。ASCII 狀態不可用時（倚天排列、可省略韻母開著），殼先送出組字區再進英數模式，用 `reset` 模式 2（§7.2）：未完成音節丟掉、不送進文件，只有未完成音節時什麼都不送。
- 回中文：再單按 Shift。Caps Lock 燈亮時單按 Shift 不切換；英數模式不改變 Caps Lock 鍵的行為（規則 1 直通）。安全輸入（密碼欄）時殼不送鍵給核心，英數模式不改變這一點。
- 驗證：`ShiftToggleSessionTests`（`testTapSwitchesAndShowsTheHintAtTheInsertionPoint`、`testEnglishWithNothingComposedPassesEveryKeyThrough`、`testComposedTextIsKeptAndTheNextCharactersAreEnglish`、`testShiftOneIsTheCharacterTheKeyboardMadeNotTheKeycap`、`testEachAppRemembersItsOwnState`、`testANilBundleReadToggleUsesTheKnownApp`、`testAnEmptyBundleReadToggleUsesTheKnownApp`、`testSessionsActivatedWithTheToggleOffStillKnowTheirApp`、`testAClientThatNeverReadABundleIDSharesTheEmptyEntry`、`testWithoutAShadowTheCompositionIsSentFirst`、`testWithMixingOffTheCompositionIsKept`、`testWithMixingOffTheUnfinishedSyllableIsDropped`、`testTheCompositionSentFirstLeavesOutTheUnfinishedSyllable`、`testOptionInEnglishWithMixingOffSendsTheCharacterToTheCore`、`testSettingOffStopsTheTapAndClearsEveryApp`、`testAsciiKeysAreNotSentWithoutAShadow`、`testARightShiftTapSwitchesToo`、`testOptionInEnglishWithNothingComposedTypesTheKeyWithoutOption`、`testOptionInEnglishWithACompositionSendsTheCharacterToTheCore`、`testOptionInEnglishWithoutAShadowIsEatenAndChangesNothing`、`testOptionInChineseComposesTheFullWidthCharacter`）。

### 9.3 核心的 ASCII 狀態（`set_ascii`）

- `shanjie_engine_set_ascii(on)`（預設 0）是殼依 App 交給核心的狀態；`reset`、送出都不清它。回傳快照（`commit` 可能非空，例如結束英文段時組字區到第 128 個單位整個送出）。組字區是空的時只記下狀態。
- **何時可用**：標準排列、可省略韻母關（核心的 `ascii_on()`），不看中英混打（`set_english`）。倚天排列或可省略韻母開著時 `set_ascii(1)` 只記下狀態，組字區不動，ASCII 字元分支也不適用。中英混打關著時，ASCII 狀態之外和中英混打綁在一起的行為照舊不生效（核心的 `shadow_on()`：回退、數字層、Shift＋字母開英文段、混合詞的邊、英文 token 的 Backspace 重開、token 後的空白鍵打空白，`docs/spec/english-mixed.md`）：英文 token 照中英混打關著的規則編輯，Backspace 一次刪掉整個 token。
- **`set_ascii(1)`**，照順序：(1) 候選窗或預測列開著 → 關掉，不選；(2) 數字串開著 → 照數字層的邊界規則結束（緩衝吐成 token）；(3) 有未完成音節 → 中英混打開著時，它的按鍵紀錄（照打的每個鍵，含被覆寫掉的）成為英文段的開頭（和 Shift＋字母開段相同，打 ㄏ 再切英數，段是 `c`）；中英混打關著時沒有按鍵紀錄，未完成音節丟掉（和 Esc 清掉的相同），這次呼叫回傳的快照上就已經沒有注音符號；(4) 沒有英文段 → 下一個字元進來時在游標處開一段（空段不存在）。
- **ASCII 狀態下的鍵**：規則 1o 不套用（帶 Option 的鍵照規則 1 直通；殼在英數模式下先把它們轉成不帶 Option 的字元，§9.2）。緊接在規則 1 之後、在已進入的預測列、Tab 進預測列、數字串、英文段、候選窗之前，而且 ASCII 狀態可用：`kind` 是 char、`ch` 是 `0x21`–`0x7E`、沒有修飾位元 → 先關掉候選窗或預測列（不選，所以 `1` 永遠是字元，不是選字）。
  - 字元是英文段收的（`[A-Za-z0-9,.;/-]`）→ 原樣接進英文段（沒有段就開一段；不轉小寫、不走聲調鍵、不回退、不切分；段長上限 32，第 33 個先結束前一段）。
  - 其他可印字元（`! ? @ ' ( :` 等）→ 先把開著的英文段結束成 token（不插空白），再以這個字元本身當一個半形標點單位（讀音 `_punct_` 加字元；Backspace 整個刪掉；它不是英文 token，所以每個英文 token 都守英文段的字元集不變量）。
  - 一個字元的英文段是數字（`3`）或 `.`、`/`、`-` 時，結束成的是數字 token。
  - **空白鍵**：沒有英文段開著、游標緊接在任何 token 單位之後（英文 token、半形標點單位、數字 token、空白單位），而且窗與預測列都沒開 → 打一個半形空白單位（規則 16a）；有英文段開著 → 結束它（下一個空白鍵才打空白）。所以 `Hi! there`、`3 apples` 都打得出來。其他鍵照一般規則（↓ 開寫法清單、Enter 送出、Backspace 刪段的最後一個字元）。
- **`set_ascii(0)`**：開著的英文段結束成 token（不插空白），回到一般規則；組字區其他部分不動。
- 規則細節（英文段、影子、按鍵紀錄、token）見 `docs/spec/english-mixed.md`。
- 驗證（中英混打關著）：`core/tests/engine_english.rs` 的 `ascii_without_mixing_keeps_the_composition`、`ascii_without_mixing_drops_the_unfinished_syllable`、`ascii_without_mixing_drops_a_lone_unfinished_syllable`、`ascii_without_mixing_marks_and_space`、`space_after_a_token_without_mixing_types_no_space_unit`、`backspace_without_mixing_takes_the_whole_token`、`backspace_without_mixing_takes_the_whole_token_in_the_ascii_state`、`mixing_off_rules_are_untouched_by_the_ascii_state`、`ascii_without_mixing_is_only_recorded_in_eten_and_with_the_composer`。
- 驗證：`core/tests/engine_english.rs`（「我要」＋`set_ascii(1)`＋`ok`＋Enter 送出「我要ok」；`set_ascii(0)` 之後的注音照常；候選窗與預測列在 `set_ascii(1)` 時關閉；數字串先吐成 token；`!`、`3`、`/`、大寫 `O` 原樣接進段）；`core/src/ffi.rs` 的 `english_codes_through_the_c_abi` 涵蓋 `on` 不是 0／1 回 2。

### 9.4 英／中提示

- 每次切換顯示「英」或「中」，`SHIFT_HINT_SECONDS` = 1.0 秒後淡出（系統預設的動畫曲線）。輸入法被啟用（換 App 或組字擁有者改變）之後的第一個打字的鍵、同一個 App 裡停打 30 秒以上（`modeHintIdleSeconds`，含睡眠時間）之後的第一個打字的鍵也顯示一次，位置與時間相同；組字中不顯示，切換剛顯示過也不再顯示第二次；設定關著時都不顯示。
- 自己一個視窗（不用候選窗的 `PanelWindow`，候選窗開著時兩個都看得到），外觀用候選窗的玻璃面板，只放一個字；高度、字級（16 pt）與左右留白（10 pt）取候選窗的值。
- 位置：錨在客戶端游標的矩形，放在這一行的上方、左緣對齊游標（候選窗在下方，不重疊）。組字區有字時用標記文字的矩形，空時用客戶端的插入點矩形。客戶端給不出矩形時不顯示，不退到畫面角落或上一次的位置；狀態照樣切換（`testNoRectangleNoHintButTheStateSwitches`）。
- 候選窗開著時單按 Shift：提示出現，候選窗照 §9.3 的第 1 步關掉。

### 9.5 偶爾卡在英文的兩個情況

- (A) Shift 的 `flagsChanged` 落到另一個控制器，它讀到的 bundle ID 是 nil，切換的是共用的 `""` 那一格，提示畫在讀不到游標的客戶端上所以不顯示；下一個按鍵回到原控制器，`claim()` 後的 `syncAscii` 又照原 App 的紀錄拉回英文。處理：§9.2 的 `knownBundle`。
- (B) 另一側 Shift 的裝置位元殘留在旗標裡：`ShiftTap` 看到兩個 Shift 都按著，每一次單按都不算，直到那一側再按放一次。處理：§9.1 第 4 項（另一側狀態和按下時相同就照常判斷）。
- 這兩條路徑是從回報和程式閱讀推論出來的，沒有實機紀錄證實；若再有回報卡在英文，需要記下當時的 App、動作與是否出現提示。
- 驗證：`testANilBundleReadToggleUsesTheKnownApp` 與 `testAClientThatNeverReadABundleIDSharesTheEmptyEntry`（(A)）；`testAStaleOtherShiftBitDoesNotSpoilATap`、`testTwoShiftKeysPressedTogetherAreNotATap`（(B)）。

## 10. 驗證指令

- 核心與評測：`make test-rust`（`cargo test --release --locked`，含 `core/tests/*.rs`、`cli/tests/*.rs`）；只跑一個檔：`cargo test --release -p core --test engine_repick`。`core/tests/engine_cap.rs` 只在 release 編譯。
- 按鍵重播：`core/tests/engine_replay.rs` 的 `replay_standard_302_of_302`、`replay_eten_302_of_302`：把 `--set dev --limit 302` 的 302 列讀音依排列轉成按鍵（每個音節依聲母、介音、韻母按符號鍵，再按聲調鍵，一聲用空白鍵，最後按 Enter），送出的字串必須等於 `decode_beam(lex, 讀音, NoLearning, BEAM_S1)` 的第一名，302／302。這個測試只證明「按鍵 → 音節 → 解碼」這條路正確；選字、游標、刪除由引擎行為測試負責。
- 每鍵時間：`core/tests/engine_predict.rs` 的 `timing_typing76_keys`（`cargo test --release -p core --test engine_predict timing_typing76_keys -- --ignored --nocapture --exact`），斷言每鍵 p95 < 16 ms。
- 殼：`make test-swift`（`ShiftTapTests`、`ShiftToggleSessionTests`、`RerankTests`、`PunctuationTableTests`、`ShellTests`）。
- 回歸：`make test-golden` 與 dev302、打字測驗、錯字回報的重播在按鍵規則不變的改動上必須逐列相同。

## 11. 已知限制

- 長段前段固定需要 n-gram 語言模型；沒有模型（unigram）時組字區不固定也不限長度（仍受 128 單位限制）。
- 前段固定以字數計，字數與音節數不同的條目（疊加層可以有）照字數；出貨詞庫目前沒有這種條目。
- 改選不會重新解碼範圍外的字，所以改選之前兩個詞合起來才對的錯誤（解碼的錯在範圍外）要靠再改選去修。
- 合併出來的詞之後不會自己拆開重算，只能用改選。
- 標點表與名稱表讀的是私有框架的資源，系統更新可能改位置或格式，屆時退回內建表（沒有名稱）。
- 單按 Shift 的 `SHIFT_TAP_MAX` 是推論值；按住一側 Shift、單按另一側會切換。
- 等候重排不提升佇列優先權，負載高時 Enter 可能逾時而送出 n-gram 的字。
- 單鍵延遲依機器和負載而變；§5.4 的數字是低負載下的量測。
