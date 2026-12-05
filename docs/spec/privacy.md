# 隱私

這份寫的是現在的行為。

輸入法看得到使用者按的每一個鍵與游標前的文字，所以這份把「什麼會被記、什麼會被送出去、什麼絕對不會」逐項寫成可以測的規則。學習檔的內容與演算法見 `docs/spec/learning.md`；前文如何影響選字見 `docs/spec/decoder.md`；沙盒、簽章與更新的機制見 `docs/spec/install-and-update.md`；C ABI 的回傳碼見 `docs/spec/c-abi.md`。

## 1. 範圍與總則

- 輸入法程序（`善解輸入法.app/Contents/MacOS/shanjie`）會碰到的使用者資料只有：組字與候選、游標前的文字、前景 App 的 bundle ID、學習檔、偏好設定。
- 目前的程式裡沒有任何雲端功能、帳號、遙測，也不讀剪貼簿、不發 Apple events、不建 XPC 連線、不啟動子程序、不用鑰匙圈。核心（Rust）沒有網路程式碼。
- 唯一的對外連線是更新探測（§8）。
- 殼不需要任何權限，會讀兩個系統層級的數值：距離上一次滑鼠按下的時間（判斷 Shift 是不是單按，`Shell.mouseAgo`），以及修飾鍵事件的累計數（診斷紀錄 §11，只在記憶體裡和輸入法收到的數量比成「全部、部分、沒有」三個值）。兩者都不含按了哪個鍵、打了什麼字。
- 診斷紀錄（§11）只在輸入法程序的記憶體裡；只有使用者按「複製診斷紀錄…」、看過全文、按「複製」時才寫進剪貼簿。
- 組字、候選、前文、送出的文字、路徑、bundle ID 不進任何日誌、錯誤訊息、當機報告（§3、§4）。診斷紀錄（§11）不是日誌：它在記憶體裡記 bundle ID，只經使用者的複製離開程序。
- 寫到磁碟的使用者內容只有學習檔（§6）與偏好設定（§7）；兩者都只在使用者本機，不上傳。
- 輸入法在 App 沙盒裡執行，entitlements 只有三個鍵（§2）。對外不說「輸入內容無法外流」，因為沙盒擋不住把輸入內容送出去；對外的說法是：輸入法在 App 沙盒裡執行；更新由另一個不在沙盒裡、只會更新已安裝那一份善解的小程式完成。

## 2. 程序的權限

- 正式版輸入法的 entitlements 恰好三個鍵，建置與簽章時都逐鍵比對（`scripts/check-entitlements.sh`，以及 `release.yml` 的 `verify()`）：
  - `com.apple.security.app-sandbox = true`；
  - `com.apple.security.network.client = true`（只為了更新探測）；
  - `com.apple.security.temporary-exception.mach-register.global-name = [<bundle ID>_Connection]`，必須逐字等於 Info.plist 的 `InputMethodConnectionName`，由 `BUNDLE_ID` 產生，不寫死。
- Sparkle 的程式碼位置與 `善解更新.app` 沒有 entitlements；安裝程式（`com.nyanako.shanjie.installer`）沒有 entitlements。
- 輸入法程序寫入的檔案只有學習資料夾 `~/Library/Application Support/shanjie`（沙盒版實際在 container 裡）與 `UserDefaults.standard` 的偏好設定。沒有其他快取、暫存檔或日誌檔。
- 讀取：模型、詞庫與詞包都來自 bundle 的 `Resources`；通語（`bigram.sjlm`）、常談（`colloquial.sjlm`）、辨類（`classes.sjc`）、承接（`kn.sjkn`）、三元表（`trigram*.sjt3`）與會意模型（`tinylm.sjtl`）皆用唯讀 mmap；系統標點表來自 `/System/Library/PrivateFrameworks/CoreChineseEngine.framework`。會意在 Apple 平台把 int8 矩陣還原到程序自己的 Mach 可清除記憶體（匿名、不落盤，`docs/spec/semantic-rerank.md` §2.4），不寫任何檔。
- 沙盒版第一次啟動時，系統把舊版（沒有沙盒）的學習資料夾與偏好設定搬進 container；移轉清單 `container-migration.plist`（`Move = [${ApplicationSupport}/shanjie]`）只放在正式 bundle ID 的組建，開發版與拋棄式組建不帶，所以不會搬走真正的學習資料。偏好設定不在清單裡，系統自己搬。
- 本機組建預設用開發版 bundle ID（`com.nyanako.inputmethod.shanjie.dev`），不碰正式 ID 的資料；`scripts/check-app.sh` 在 `CI` 未設定時拒絕執行正式 ID 的組建。

## 3. 日誌

- **白名單**：輸入法的 Swift 程式只能用 `os.Logger`，訊息只能是靜態字串與 C ABI 回傳碼。不得內插任何其他值（keyCode、字元、游標位置、數量、路徑、bundle ID、組字、候選、送出內容都不行）；不得用 `.public`，也不得用 hash 遮罩；不得用 `print`、`NSLog`、`debugPrint`、`dump`。
- 日誌的 `Logger` 只有幾個：外殼 `Log.shell`（category `shell`）、更新（`Updater.swift`，category `update`）、安裝程式、`善解更新`。
- 例外兩處：
  - `善解更新` 的 `exitQuietly` 以 `.public` 記一個 `StaticString`（編譯期字面值，不可能帶使用者內容）；
  - Sparkle 自己的日誌（`SULog`）用 `%{public}` 並寫到磁碟，內容是路徑、網址與錯誤，沒有輸入內容；這不是善解的程式碼，無法改。
- 學習檔讀寫模組（`core/src/learn_store.rs`）不記日誌：路徑與紀錄只以資料的形式離開那個模組。
- 當機報告：`fatalError`、`precondition` 不得內插任何值；禁用 `try!`；裝著輸入文字的型別不得是 `Error`，也不得實作 `CustomStringConvertible`／`CustomDebugStringConvertible`。

## 4. 核心的錯誤與 panic

- C ABI 的每個匯出函式都包 `catch_unwind`，並安裝靜音的 panic hook（`core/src/ffi.rs` 的 `guard`、`quiet_panics`）；panic 變成回傳碼 4（`SHANJIE_ERR_INTERNAL`），不印 payload。
- `panic = "abort"` 時建置失敗（`compile_error!`）：靜音機制依賴 unwind。
- 核心的所有 `Err` 與 panic 訊息只帶錯誤種類與長度，不含輸入的讀音、文字或路徑。
- `unsafe` 只在這幾處：C ABI（`ffi.rs`）；n-gram 模型、伴生表與會意模型檔的唯讀映射（`mmap.rs` 的 `Mapped`，`trigram.rs` 轉匯出：Unix 的 `mmap`／`munmap`，Windows 的 `CreateFileMappingW`／`MapViewOfFile`，供通語／常談 `.sjlm`、辨類 `classes.sjc`、承接 `kn.sjkn`、三元表 `trigram*.sjt3`、會意 `tinylm.sjtl`、主詞庫預編譯檔 `lexicon-core.sjlx` 與預測索引主詞庫部分的預編譯檔 `predidx-core.sjpi` 共用；它的 `unsafe impl Send + Sync` 只讀不寫）以及 `lm.rs` 呼叫 `Mapped::open` 映射模型與各伴生表、`tinylm.rs` 呼叫 `Mapped::open_bounded` 開模型、`lexbin.rs` 的 `open` 呼叫 `Mapped::open_bounded` 映射 `lexicon-core.sjlx`（`docs/spec/lexicon-binary.md` §5；之後的解析與查詢都用顯式的小端序解碼，沒有 `unsafe`）、`predidx.rs` 的 `open` 呼叫 `Mapped::open_bounded` 映射 `predidx-core.sjpi`（`docs/spec/prediction-index-binary.md` §5；同樣之後沒有 `unsafe`）的呼叫點；會意在 Apple 平台的可清除記憶體（`tinylm.rs` 的 `purgeable`：`vm_allocate`／`vm_deallocate`／`vm_purgable_control`，以及在鎖內、沒有釘住者時才寫入的還原切片；狀態全在 `Mutex` 裡，`Send + Sync` 來自欄位型別，沒有 `unsafe impl`）；學習檔的 `fcntl`（`F_BARRIERFSYNC`／`F_FULLFSYNC`）與 `geteuid`（`learn_store.rs`）；取本地日期的 `time`／`localtime_r`、Windows 的 `GetLocalTime`（`learn.rs`）；會意在 Apple 平台（macOS；iOS 在 CI 只檢查編譯，測試只在本機模擬器跑）走 Accelerate 的 `cblas_sgemm`、`vvtanhf`／`vvexpf`（`tinylm.rs`），以及 `tinylm.rs` 的 Apple `pthread_sigmask` FFI（`with_signals_blocked`，以 `SIG_BLOCK`／`SIG_SETMASK` 包住最底層的 SME／Accelerate `cblas_sgemm`／vForce 呼叫）與 `BLASGetThreading`／`BLASSetThreading` FFI（`tinylm.rs`，`<vecLib/thread_api.h>`，逐執行緒將 `cblas_sgemm` 設為單執行緒並於離開時還原；因 Rust `extern` 為強符號連結，**Apple 目標上 core 的載入下限為 macOS 15／iOS 18**，目前出貨目標為 macOS 26）；會意在具 ARM SME／SME2 的 macOS aarch64（`tinylm_sme.rs`）：`global_asm!` logits 核心進入點（`_shanjie_sme_rdsvl`、`_shanjie_sme_q8_m1`、`_shanjie_sme_q8_small_m`、`_shanjie_sme_panel_fmopa`）、`sysctlbyname` CPU 功能探針，以及綁定 `PinGuard` 生命期的具名唯讀位元組視圖 `slab_as_bytes`；會意在 x86-64 的向量化矩陣乘法（`tinylm.rs`）：`#[target_feature(enable = "avx2")]`／`"avx512f"` 的核心函式只在 `is_x86_feature_detected!` 成立後呼叫，`unsafe` 只用在那個呼叫點和切片區塊上的未對齊載入與儲存（`_mm256_loadu_ps`／`_mm256_storeu_ps`、`_mm512_loadu_ps`／`_mm512_storeu_ps`），長度前提和 Accelerate 一樣在進入前用 `assert!`（release 也檢查）。
- 學習紀錄在送出之後的處理（`engine.rs` 中送出後學習的區塊）自己有 `catch_unwind`：學習失敗不影響已經送出的文字。

## 5. 隱私閘門（privacyGate）與前文

### 5.1 閘門

- 下列任一情形，學習停止、不讀前文：
  - 安全輸入開著（`IsSecureEventInputEnabled()`；密碼欄、終端機的 Secure Keyboard Entry）；
  - 前景 App 在學習拒絕清單內（密碼管理器：`com.1password.1password`、`com.agilebits.onepassword7`、`com.bitwarden.desktop`、`org.keepassxc.keepassxc`、`com.apple.Passwords`、`com.apple.keychainaccess`）；
  - 讀不到 bundle ID（空值也算）。判斷不了就擋。
- 拒絕清單只在殼裡查表，不傳給核心、不記日誌、不存檔；使用者的「這個 App 用聊天設定」選擇不影響它。清單裡的 bundle ID 是依公開資料整理，沒有逐一在本機核對。
- 閘門在每次可能學習的核心呼叫之前取樣，並且每次都傳給核心（重建後的引擎預設是停用）。選單在閘門生效時顯示一列不可點的「學習已暫停（安全輸入）」或「學習已暫停（此 App）」，固定字串，不含 App 名稱。
- 英數直通（Command、Control、Caps Lock 組合鍵與英文輸入）不暫存也不學，所以密碼與 `sudo` 不進任何狀態。帶 Option 的組合鍵也直通，例外是中文模式下 Option 或 Option+Shift 加主鍵區的鍵（`docs/spec/keys-and-composition.md` 規則 1o）：那個鍵的全形字元像標點一樣進組字區，Enter 才送出；它是標點單位，不學。英數模式下這些鍵出的是不帶 Option 的字元，組字區空時由殼直接送給 App，不經核心、不暫存。
- 終端機類 App 的學習照常開（使用者常在終端機打中文）；學習只收「注音模式下在候選窗改選、或從預測列選取的中文詞」與逐字改選處附近的連續漢字。

### 5.2 前文（游標前的文字）

- 殼在組字開始時讀一次，只在記憶體：不寫檔、不寫偏好、不記日誌、不經 C ABI 回傳。
- 不讀的情形：閘門生效；沒有插入點；組字區有 marked text（marked range 長度為 0 或 `NSNotFound` 才算沒有）。
- 一般 App：向 App 要最多 256 個 UTF-16 單位，回傳的字串更長時只取最後 256 個並視為被截過；被截過時先去掉開頭可能被切斷的第一個 grapheme；從最後一個換行（Swift `Character.isNewline`）或 NUL 之後開始（NUL 當換行，不刪除）；留最後 64 個 grapheme，標點、空白、英文、emoji 都保留（同一行、跨標點）。
- 終端機類 App（`com.apple.Terminal`、`com.googlecode.iterm2`、`dev.warp.Warp-Stable`、`net.kovidgoyal.kitty`、`com.github.wez.wezterm`、`org.alacritty`、`co.zeit.hyper`、`com.mitchellh.ghostty`、`com.stablyai.orca`）只傳結尾 ≤ 2 個漢字，因為終端機的一行裡有指令與輸出。內建終端機面板的編輯器與編輯區是同一個 bundle ID，不在清單內（已知限制）。核對過 Info.plist 的 `CFBundleIdentifier` 的有 `com.apple.Terminal`、`com.googlecode.iterm2` 與 `com.stablyai.orca`，其餘依公開資料整理。
- 核心只留用得到的長度：`self.left` 是結尾 ≤ 2 個漢字；`left_full` 是載入的會意模型宣告的前文長度 L 個字元，或（模型沒宣告 L 時）結尾 2–32 個 ASCII 字母的英文詞加一個空白，否則空。`left_full` 不經 C ABI 回傳、不寫學習檔、不跨程序、不給任何網路功能；會意工作只帶最後 L 個字元。
- 前文重現項（`docs/spec/decoder.md` §4.6）另外多保存一個集合：前文最後 64 個字元裡兩個都是漢字的相鄰字元對（至多 63 個）。它不是原文，但從它可以拼回前文裡大部分的漢字片段，所以照原文的等級對待；英數與標點的字元對不收，密碼、網址、指令這類內容不進集合。它是引擎自己的欄位，只在記憶體；每次設前文都從新的前文重建；不經 C ABI 回傳（沒有讀出內容的函式，只有個數給測試用）、不進 `ShanjieOutput`、不寫學習檔、不寫 log、不跨程序、不給任何網路功能，也不在引擎之間共用的結構裡。字對集合本身不進重排工作；工作帶每條候選的加分與重排索引（`docs/spec/semantic-rerank.md` §3.1.1），是建工作時從它算出來的數字。和集合一起多記一個數：前文截到 64 之後的純量值個數（0–64，決定候選池的加重要不要生效），和集合同時重建、同時清除，同樣沒有讀出它的函式。學習照舊：使用者接受的字可能被學習記下，鍵仍只有 ≤ 2 個漢字。
- 送出、Esc、重置、回傳碼 4、自動送出、規則 22 的直通都清掉前文（`left`、`left_full` 與漢字對集合一起清）；換會意模型只清 `left_full`。不重讀前文的組字開始（Ctrl+\ 等在空組字區開始組字的鍵）：`key()` 進來時組字區是空的、而且上一個鍵之後沒有設過前文，核心先清掉前文，所以 Backspace 刪到空、只有未完成符號時按 Esc 之後，舊前文不會用在下一次組字上。接受的殘留：已排進佇列的重排工作複本活到那次執行結束；Rust `String`、`HashSet` 與 Swift 字串釋放時不清零；工作複本裡的加分與重排索引釋放時也不清零。

## 6. 學習檔

- 位置 `~/Library/Application Support/shanjie/learning.tsv`（路徑由 `FileManager` 算出）；核心建立資料夾，權限 0700 並檢查擁有者，不符時改正為 0700。
- 檔案：權限 0600；開啟用 `O_NOFOLLOW`；寫入用固定名稱的暫存檔 `learning.tsv.tmp`（先 unlink，`create_new`、`O_NOFOLLOW`、0600），寫完 `F_BARRIERFSYNC`（失敗改 `F_FULLFSYNC`）再 rename；附加寫入只對既有的、屬於自己的一般檔，沒有 group/other 權限位元、只有一個連結、至少有檔頭、上限 16 MB 之下。
- 載入：`O_NOFOLLOW|O_NONBLOCK`，fstat 必須是一般檔，上限 16 MB；檔頭錯或超過上限，改名為 `learning.tsv.corrupt`（0600，只留一份）。
- 內容只有：前文鍵（≤ 2 個漢字，或句首的 `^>` 加下一個音節的讀音，或新詞的 `#`，或空字串表示全域）、讀音、詞、權重、日期。寫不回原樣的紀錄（欄位含 tab、換行、控制字元，讀音含空音節，鍵、權重、日期不合法）不寫，載入時逐行略過。
- 什麼會被學：
  - 只有在候選窗改選、或從預測列選取，才學；沒有改選的送出不新增任何字，只更新既有新詞的權重與日期。
  - 逐字改選學到的新詞，是送出文字裡含改選字的一段 2–4 個連續漢字（遇標點、非漢字、功能字切開，其中最多 3 字沒被改選），所以每次逐字改選，檔案裡最多出現改選處附近連續 6 個漢字（改選的那一段 ≤ 4 字，加前面 ≤ 2 字的前文鍵）。
  - 學習檔不含沒被改選、也沒從預測列選過的內容；不含前文的原文（`left_full` 與漢字對集合不落地）。
- **清除**：選單「清除選字記憶…」先跳 `NSAlert`（不在選單裡二次確認，也不阻塞輸入法）。確認後刪除記憶、尚未寫入的學習，以及 `learning.tsv`、`learning.tsv.tmp`、`learning.tsv.corrupt` 三個檔；資料夾與不備份旗標保留。刪除失敗時顯示「清除選字記憶失敗」，不假裝成功。提示窗文字說明：清除只刪本機檔案，已進 Time Machine 備份或本機快照的副本不受影響。沒有成功開過學習檔（沒有 store）時清除回報失敗。
- **備份**：預設會被 Time Machine 備份；選單「不要備份選字記憶」在資料夾上設 `isExcludedFromBackup`（設在資料夾，不設在檔案，因為清除會刪檔）；失敗時旗標與勾選不變。
- 學習檔無法開啟或核心回報寫入失敗時，選單多一列不可點的「選字記憶無法存檔」。
- 加密：靠 FileVault，不另加密。

## 7. 偏好設定中的 App 識別

- 其他 App 的 bundle ID 預設不存、不傳給核心、不記日誌。例外：診斷紀錄（§11）預設開，把清理過的 bundle ID 留在記憶體裡（不寫檔），可關。
- 唯一的例外：使用者在選單或設定頁對某個 App 切換「聊天／書面」之後，該 bundle ID 與 `chat`／`formal` 存在輸入法自己的 `UserDefaults`（鍵 `appProfiles`）。新的值與內建判斷相同時，該項移除；空字典時整個鍵刪掉。
- 聊天／書面的自動判斷用內建清單查前景 App 的 bundle ID（`NSWorkspace.frontmostApplication`），結果以列舉傳給核心，bundle ID 本身不傳。
- 設定頁「App 設定」用 `NSWorkspace` 取 App 的名稱與圖示，只在視窗裡顯示。

## 8. 連網與更新

- 輸入法程序的連線只有 Sparkle 的更新探測：只查資訊、不開視窗；背景檢查在「自動檢查更新」開著（預設開，設定頁可關）時每天最多一次（上次檢查距今未滿一天則不查；時鐘被往回調時不被卡住）；第一次檢查在啟動一分鐘後，之後每小時看一次是否到期；使用者在設定按「立即檢查」不受開關與一天一次限制。
- 只有 release workflow 建的正式版與更新測試版（Info.plist `ShanjieUpdateBuild`）才啟動更新服務；本機建置不讀正式 feed。
- feed 網址釘在 Info.plist 的 `SUFeedURL`，不讀偏好設定裡的值；Sparkle 排程相關的偏好鍵與跳過版本鍵在每次檢查前清掉；委派只允許資訊探測。
- 探測不送使用者內容；`SUEnableSystemProfiling` 為 false；feed 要求簽章（`SURequireSignedFeed`）；更新只在使用者按下之後才安裝。
- 更新連線用 Sparkle 預設的 session，不是 ephemeral。
- 失敗只記靜態字串（「update check failed」、「the updater did not start」），不記版本、網址或錯誤內容。
- 沒有逐鍵或逐句的連線，沒有雲端。若將來加入任何會送出使用者內容的功能，必須：預設關、使用者主動開啟並看到送出內容的範例與服務商現行的資料保留條款；只在使用者明確送出時送，不逐鍵送；只接受回傳本機候選的索引，不接受自由文字；金鑰存鑰匙圈、不進網址與日誌；硬逾時 2 秒、失敗退回本機結果；終端機與密碼管理器預設不送；並重新過安全審查。目前沒有這類程式碼。

## 9. 模型與資料的來源與驗證

- 輸入法不在執行時下載任何模型：模型、詞庫與詞包都隨 App 打包，路徑寫死、不可設定。
- 模型檔是自訂格式、嚴格讀檔器載入（載入失敗時關閉對應功能，不讓程序當掉）；會意小模型只能在 n-gram 的前 8 名之間重排，不能產生任意文字。
- 每個模型檔的 SHA-256 進版控（`data/*.sha256`）：CI 的 `scripts/fetch-models.sh` 與 `release.yml` 的下載在建置前核對；`scripts/build-app.sh` 與 `scripts/check-app.sh` 核對打包進 App 的檔；關於頁的模型列表來自 `data/models.tsv`，`scripts/check-models.sh` 核對。細節見 `docs/spec/release-and-ci.md` 與 `docs/spec/models.md`。

## 10. 驗證

- 日誌：`macos/Tests/ShanjieKitTests/LogTests.swift` 的 `testShellLogsNothingButStaticTextAndCodes`。另起 `/usr/bin/log stream --level debug --style ndjson`，只依行程過濾，同時擷取該行程的 stdout／stderr；先確認起始標記看得到，再重播帶標記的字串、bundle ID、路徑與左文，走過打字、滑鼠選字、非 0 回傳碼、重排、清除、備份、App 設定切換、設定視窗與缺檔的錯誤路徑，最後確認擷取內容與 stdout／stderr 都找不到任何標記，也沒有 `<private>`；並確認外殼自己的錯誤日誌（固定字串加回傳碼）確實進了擷取（正向對照）。verifier 在套用路徑加一行 `.public` 或 `NSLog` 時這個測試必須失敗。zsh 的 `log` 是內建指令，要寫 `/usr/bin/log`。
- 前文的清除與不外流：`core/tests/engine_recur.rs`（集合只含兩個都是漢字的字元對且至多 63 個、每次設前文覆寫而非累加、NULL／空字串／不是 UTF-8 歸零、每一個清除點同時清空 `left_full` 與集合、換會意模型只清 `left_full`、Backspace 刪到空與 Esc 之後不留舊前文、組字中不清、兩個共用模型的引擎各有自己的集合），`core/src/ffi.rs` 的 C ABI 測試；候選池的加重在每個清除點、NULL／空字串／不是 UTF-8 與回傳碼 4 之後不生效（`core/tests/engine_pool_recur.rs`、`core/src/ffi.rs` 的 `null_empty_and_non_utf8_left_texts_turn_the_pool_weight_off`、`pool_weight_after_code_4`）；`LogTests` 另帶 64 字前文（含 ASCII 標記與漢字對標記）跑一輪，標記不出現在 log。
- 核心的靜音 hook：`core/src/ffi.rs` 內的測試，含用預設 hook 時看得到訊息的正向對照。
- 引擎間共用部分的 handle（`ShanjieShared`，`docs/spec/c-abi.md` §5.4）不含使用者輸入：只有模型、表（含指定詞加分表：`word-boost.tsv` 的列與那個檔的雜湊）、常開的詞庫（從文字建的，或唯讀映射的 `lexicon-core.sjlx`，`docs/spec/lexicon-binary.md`）與它封頂後的結果（都是從資料目錄的檔建出來的）與資料目錄的路徑，沒有前文、組字、候選或選字記憶；`core/src/engine.rs` 的 `shared_holds_only_models_tables_and_the_data_folder` 逐一列出欄位與型別，新增欄位就編譯不過、要重看這一條。路徑不寫進任何紀錄（`ffi.rs` 的子行程測試斷言輸出不含暫存資料夾的路徑）。
- 學習檔：`core/tests/engine_newword.rs` 的 `r2_marker_characters_on_disk`、`r2_marker_characters_on_disk_with_subspans`、`r2_marker_characters_on_disk_with_a_recurring_left_text`（逐字改選一個標記字串後，標記字元只出現在含改選字的 ≤ 4 字段與前面 ≤ 2 字；沒有改選的送出不新增含標記的列；游標前的英文標記詞不出現在檔案裡；最後一個測試用會翻轉選字的 64 字前文，前文裡沒送出的漢字不在檔案裡）；`core/tests/learn_store.rs`（讀寫、損壞檔、權限；斷言失敗時不印紀錄內容）；`core/tests/engine_learn.rs` 的 `learning_panic_keeps_the_commit`。
- 閘門與清除：`macos/Tests/ShanjieKitTests/LearningTests.swift` 的 `testGatePausesOnSecureInputDenylistAndUnknownApps`、`testResetPathsWithSecureInputStoreNothing`、`testClearAsksInAWindowFirst`、`testClearRemovesFilesKeepsDirectoryAndFlag`、`testCoreClearFailureIsShown`、`testBackupIsOnByDefaultAndTheExclusionSurvivesAClear`。
- 更新：`macos/Tests/ShanjieKitTests/UpdatesTests.swift` 的 `testShouldCheckDecision`；`macos/Tests/UpdateHostTests/UpdateHostTests.swift` 的 `testFeedURLFromInfoPlist`、`testWhichChecksMayRun`。
- entitlements：CI `shell` job 的 entitlements 與 Sparkle 變造測試（`scripts/test-sandbox-mutations.sh`）與 `scripts/check-app.sh`。
- 需要真人的部分：安全輸入的三處情境（Safari 密碼欄、Terminal 開 Secure Keyboard Entry、Terminal `sudo`）；活動監視器的「沙盒」欄位是「是」。
- 已知限制：裝在使用者帳號的 `~/Library/Input Methods` 時，安全輸入期間系統會把第三方輸入法反灰，選單打不開，所以那時看不到「學習已暫停（安全輸入）」那一列。

## 11. 診斷紀錄

規格在 `docs/spec/macos-shell.md` §13。隱私上的規則：
- 欄位只有列舉、布林與清理過的 bundle ID（1–255 個 `[A-Za-z0-9._-]`，其他記 `?`）；不記打的字、組字、候選、前文、按鍵字元或鍵碼、修飾鍵事件的次數。
- 只在記憶體：Shift 最多 200 筆、其他最多 800 筆；不寫檔、不用 `Logger`／`print`／檔案 I/O；程序結束就沒了。
- 安全輸入期間不記 Shift（逐次的 Shift 會透露密碼裡有幾個要按 Shift 的字、用哪一側）；切換中英、換 App 這類狀態照記，所以安全輸入時的單按 Shift 仍留下一筆 `toggle`。不在安全輸入時，有 Shift 按著時打過鍵（大寫），到兩個 Shift 都放開、或下一次乾淨的按放為止只記真的切換；乾淨的按放之後的紀錄和更早打的鍵無關（`ShiftTapTests` 窮舉長度 7 以內的按鍵序列；理由是乾淨的按放之後狀態整個歸零）。
- `flags` 事件（每個 App 的每段啟用期間，修飾鍵事件有沒有都送到輸入法）只記 `all`、`some`、`none` 三個值：不記次數、不記是哪個修飾鍵。每一段的兩個起點（系統的累計數與輸入法收到的數量當下的值）只以整數存在記憶體裡，區間結束、開關關掉或改變時捨棄；輸入法收到的累計數本身留在記憶體裡到程序結束。這些數字都不進日誌與匯出，也不參與三值以外的計算。「單按 Shift 切換中英」關著時不記。輸入法在那段期間的任何一個觀察點（任何 session 的每一次按鍵與修飾鍵事件、啟用、停用）看到安全輸入，那一段就不記。殘留的風險：安全輸入期間輸入法如果完全收不到事件，也沒有任何啟用或停用，就察覺不到那段安全輸入，那一段的修飾鍵活動仍會被比成三值之一（一段期間一個值，不含次數）。
- 時間是匯出前幾秒，加上第一行的匯出時刻就能換算成時刻；紀錄留到輸入法結束，可能涵蓋好幾天，說明文字照寫。
- 記錄不新增任何 IMK 讀取。
- 不自動送出：複製前先顯示全文（不能選取，免得 ⌘C 走一般的複製）；剪貼簿用 `.currentHostOnly`，一次寫入同時帶 `org.nspasteboard.TransientType` 的項目。預設開，設定→診斷可關，關掉、打開都清空；在設定以外改這個開關時，收到 UserDefaults 的變更通知就清空，預覽開著時被清空就不複製（收不到通知的情形見 `docs/spec/macos-shell.md` §13.3）。

驗證：`DiagLogTests` 與 `LogTests`（`docs/spec/macos-shell.md` §13.4）。
