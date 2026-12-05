# Windows 版：核心移植與 TSF 文字服務

這份寫的是現在的行為。

範圍：核心（`core`）在 `x86_64-pc-windows-msvc` 與 `aarch64-pc-windows-msvc` 上編譯與測試的做法、Windows 的 CI、TSF 文字服務 DLL（`windows/tip`，套件名 `shanjie-tip`）、常駐程序（`windows/host`）、獨立設定程式（`windows/settings` 靜態函式庫 `shanjie-settings` 與 `windows/settings-ui` C++/WinRT WinUI 3 前端）與兩者之間的線上格式（`windows/proto`）、安裝與解除安裝用的 MSI（`windows/installer`、`windows/installer-ca`，§6）、自製原生 Win32 安裝與維護程式（`windows/setup-ui`、`windows/maintain`、`windows/setup`，§8）、以及微軟注音的量測參考（Windows 版按鍵與介面的對照依據）。按鍵規則本身見 `docs/spec/keys-and-composition.md`，核心的 C 介面見 `docs/spec/c-abi.md`，隱私規則見 `docs/spec/privacy.md`。

## 1. 組成與現況

### 1.1 組成

- `core`：同一份核心程式碼，Windows 上加少量 `cfg`，行為與 macOS、Linux 相同（§2）。
- `windows/host`：常駐程序 `shanjie-host.exe`，每個使用者的每個登入工作階段一支，只有它載入模型、監視 HKCU 設定熱重載並保存記憶體內診斷緩衝（§5）。
- `windows/proto`：DLL、設定程式與常駐程序之間的線上格式（`PROTO = 6`）、HKCU 設定綱要與驗證（`settings.rs`），以及兩種身分（開發版、正式版）的名稱表 `ids.rs`，純 Rust、不分平台（§5.3、§6.1）。
- `windows/tip`：TSF 文字服務 DLL，常駐程序的薄客戶端，不相依核心，自己用 Direct2D 與 DirectWrite 畫候選窗（§3.15）與工作列模式圖示（`langbar.rs`，§3.14），並透過 `ITfFnConfigure::Show` 啟動同資料夾的設定程式（§3.5）。`crate-type = ["cdylib", "rlib"]`（rlib 給單元測試），除了純函式模組與輔助函式（`appinfo`、`candlayout`、`cjk_spacing`、`keys`、`langbar` 純規則與選單規格、`leftctx`、`poll`、`privacy_gate`、`timing` 行格式與事件碼、`tip` 設定啟動旗標、`cand` 數字標籤／可見列夾限與密碼範圍判斷、`client` 版本不符降級與選單權杖判定輔助，各平台都編、都測）之外都在 `cfg(windows)` 裡，在 macOS 與 Linux 上其餘是空的，不影響既有的建置與測試。
- `windows/settings`、`windows/settings-ui`：獨立 C++/WinRT + Windows App SDK（WinUI 3 模組化自包含）設定程式 `shanjie-settings.exe`，靜態連結 Rust 後端函式庫 `shanjie_settings.lib`（`staticlib` + `rlib`），分六頁（一般、選字、外觀、選字記憶、診斷、關於），以防 symlink 方式讀寫 HKCU，並經 named pipe 向常駐程序取診斷文字與清除記憶（§7），另支援封閉 CLI 參數 `--check-update`、`--clear-learning`、`--open-update`（§3.14）。
- `windows/installer`、`windows/installer-ca`、`windows/setup-ui`、`windows/maintain`、`windows/setup`、`scripts/windows`：Windows 安裝程式（MSI、自訂動作 DLL、自製原生 Win32 安裝程式 `bopomola-<版本>-x64-setup.exe`、`bopomola-<版本>-arm64-setup.exe` 與維護程式 `shanjie-maintain.exe`）與建置、核對腳本（§6、§8）。
- CI 的 `windows` 與 `windows-tests` job，以及 `windows` 與 Linux `debug` job 的 rowstats 比對（`rowstats` job，§2.9）；`windows-msi` job 建並核對 MSI 與兩個架構的 `bopomola-<版本>-<架構>-setup.exe`（§6.9、§8）。
- 微軟注音量測（§4）：只是參考資料，程式不讀它。

### 1.2 現況

- 核心與它全部的測試在 Windows 上編得過、測得過，評測 CLI 的逐列結果和 Linux 逐位元組相同。
- TSF 文字服務可在測試 VM 的記事本與「執行」對話框打出一句注音並送出，送出的字和 Mac 上 `shanjie-replay`（完整五詞包見 §3.4；早先驗收時僅帶 `acg,it`）用同一串鍵解出的字逐字相同。
- 模型只在常駐程序裡載一份；DLL 每按一鍵經 named pipe 同步問常駐程序（§5）。
- 語意校正預設開（標準強度，依 §5.5 第 5 點於組字起點取用最多 64 純量值前文並套用 `ProfileMode`／`AppProfiles` 聊天或書面情境）：按鍵先顯示 n-gram 的字，重排在常駐程序的背景執行緒算，DLL 用計時器來問、算完就換上（§5.2、§5.4）。選字在對應前文與情境下和 Mac 開語意校正相同；開關與強度可在設定程式調整並熱套用。
- 即時預測預設開（§3.4、§3.15、§5.2）：按鍵與背景重排後在常駐程序的背景預測執行緒計算預測列，經 `Out` 與 `Poll` 送到 DLL 顯示（被動列首格帶 `⇥`，`Tab`／`→` 進入可 1–9 選，亦支援滑鼠點選，並支援橫排／直排預測列、100 ms 慣性保留、`BrowserFirstSyllable` 瀏覽器首音節隱藏與密碼／PIN 欄抑制）；開關可在設定程式熱套用。
- 組字中按空白鍵或 ↓ 開出候選窗，支援直排 1×9、直排 3×9 展開（習慣 1 預設啟用 `set_vertical_expand(1)`，Tab／→ 展開）、橫排 1×9 與橫排 5×9 展開（依 HKCU `CandidateVertical` 熱切換），含底部列（▲▼／◀▶ 翻頁鈕送 `T_PAGE`、展開鈕、與 `ITfFnConfigure::Show` 共用同一權杖白名單與 2 秒節流之設定齒輪鈕）、右側捲動點、滑鼠點選（`T_PICK`）與滾輪翻頁（`T_PAGE`），並實作 `ITfCandidateListUIElement`（UILess 模式）與組字目前詞段／英文 run 反白底色標示（§3.10、§3.15）。
- 有設定程式（`shanjie-settings.exe`，6 頁 C++/WinRT WinUI 3 介面＋Rust 靜態連結後端，§7），由 MSI 於每機開始功能表建立唯一一份捷徑（`%ProgramData%\Microsoft\Windows\Start Menu\Programs\善解輸入法設定.lnk`，§6.2），並實作 `ITfFnConfigure::Show` 供標準 TSF COM 呼叫端或候選窗設定齒輪鈕啟動（Windows 11 現代「設定」`SettingsHandlers_Language.dll` 實測寫死微軟內建輸入法 CLSID、不查詢第三方 `IID_ITfFnConfigure`，見 §3.5 與 §7）；常駐程序監視 HKCU 熱重載，其中 `KeyScheme`（預設 1 微軟注音，0 改回 Mac 版規則）、`Layout`（0 標準／1 倚天，預設 0）、`PunctLayout`（0 蘋果／1 小麥，預設 0）、`HalfPunct`＋`HalfPunctMask`（27 位元半形標點自訂）、`FuzzyFlags`（6 位元模糊輸入）、`Tone3Sandhi`（變調與口語讀音）、`Abbreviation`（可省略韻母）、`English`＋`EnglishReversalGuard`＋`EnglishKeyOrder`＋`EnglishOverwrite`（中英混打與子選項，預設開）、`CjkSpacing`（中英自動空白，預設關）、`Prediction`、`CandidateVertical`、`DemoteSensitive`、`Rerank`、`RerankLevel`、`ProfileMode`（0 自動／1 聊天／2 書面，預設 0）、`AppProfiles`（各 App 覆寫表，上限 256 筆）、`Packs`（遮罩 `0x1F`，預設 `29`＝ACG｜IT｜迷因｜美妝，經典台詞預設關）與 `BrowserFirstSyllable` 等客戶端設定均於冷啟動與熱重載即時生效。
- 有安裝程式：一份每台機器安裝的 MSI，裝正式版身分（含 `shanjie-settings.exe`、`shanjie-maintain.exe` 與唯一一份每機開始功能表捷徑），搭配內嵌已簽章 MSI 的自製原生 Win32 安裝程式（x64 與 ARM64 各一個：`bopomola-<版本>-x64-setup.exe`、`bopomola-<版本>-arm64-setup.exe`）與維護程式 `shanjie-maintain.exe`，和開發版身分可以並存（§6、§8）。真的 MSI 在測試 VM 驗收過大部分的路（§6 寫「真的 MSI」「測試 VM」的那些）；標「推論」與「待驗收」的還沒在真的 MSI 上量過。
- 有選字記憶（學習檔，§2.5、§3.5、§5、§6.7–§6.8、§7）：常駐程序以跨工作階段獨占鎖 `host.lock` 保護 `%LOCALAPPDATA%\<IDS.timing_dir>\learning` 並在熱切換後自動續接、依權杖權威分級讀寫並白名單過濾修飾鍵（`T_PICK`／`T_PAGE` 亦依組字當下的 `ctx_allow_learning` 嚴格防呆）；TSF DLL 每鍵以 `ITfContext::GetAppProperty(&GUID_PROP_INPUTSCOPE)` 取樣 10 個敏感 `InputScope` 碼（5 個密碼／PIN、5 個帳號／私密），加上唯讀 Win32 Edit/RichEdit `ES_PASSWORD` 樣式檢查與 10 個密碼管理器名單；設定程式「選字記憶」頁提供線上與加鎖離線清除；MSI 解除安裝提供「保留設定」與「保留選字記憶」雙勾及零提權 `DeleteMemory` 自訂動作。
- 有工作列輸入指示器模式圖示與原生右鍵選單（`windows/tip/src/langbar.rs`、`PROTO = 6`、`T_MENU_ACTION = 0x0C`，§3.14）：以 `GUID_LBI_INPUTMODE` 在工作列顯示「解」／「英」圓角方框圖示（隨 `SystemUsesLightTheme` 與 `WM_SETTINGCHANGE` 切換淺／深對比），左鍵 `OnClick(TF_LBI_CLK_LEFT)` 依目前文件切換中英（涵蓋 Win32／MSIX／提升權限／AppContainer），右鍵由 `OnClick(TF_LBI_CLK_RIGHT)`（工作列 `InputIndicator`）與 `InitMenu`／`OnMenuSelect`（傳統浮動語言列）共用 `build_menu_spec`／`dispatch_menu_cmd` 展開 14 項原生選單；所有 HKCU 寫入、視窗啟動與更新頁開啟一律委由常駐程序與 `shanjie-settings.exe` 執行，DLL 零 HKCU 寫入與零 `ShellExecuteW`（Win11 25H2 工作列圖示、深淺主題、左鍵與右鍵原生選單，以及 Win10 22H2 深色工作列圖示與右鍵原生選單皆已於實機 VM 驗收）。
- 沒有簽章（§3.14；自動更新與簽章發版流程另見 §7 與 `.github/workflows/release.yml`）。

## 2. 核心在 Windows

### 2.1 原則

- 平台差異只放在 `#[cfg(unix)]`／`#[cfg(windows)]` 的小段落，不複製整個模組。
- Unix 的程式碼與測試行為不變；不在建置時改寫原始碼，也沒有會改變選字或按鍵行為的 Windows 專用邏輯。
- Windows 才需要的系統呼叫用 `windows-sys`（`core/Cargo.toml` 的 `[target."cfg(windows)".dependencies]`，版本 0.59，開 `Win32_Foundation`、`Win32_Storage_FileSystem`、`Win32_System_Memory`、`Win32_System_SystemInformation`、`Win32_System_IO`、`Win32_System_Ioctl`、`Win32_System_SystemServices`、`Win32_System_Threading`、`Win32_System_WindowsProgramming`、`Win32_Security`、`Win32_Security_Authorization`）。`windows-sys` 之外沒有別的 Windows 專用相依。
- 核心的測試在 macOS、x86_64 Linux 與 x86_64 Windows 上跑；i686 與 aarch64 的 Windows 目標只編譯、不測試（§2.9）。

### 2.2 唯讀 mmap（n-gram 模型、伴生表與會意模型）

`core/src/mmap.rs` 的 `Mapped::open_bounded` 是核心唯一的唯讀映射，有 Unix 與 Windows 兩個版本，語意相同。n-gram 各檔（通語／常談 `.sjlm`、辨類 `classes.sjc`、承接 `kn.sjkn`、兩張 trigram 表 `trigram*.sjt3`）經不設上限的 `Mapped::open`（由 `trigram.rs` 轉匯出，與共用列舉 `MappedBytes` 一起給 `lm.rs` 用），會意模型 `tinylm.sjtl`、主詞庫預編譯檔 `lexicon-core.sjlx`（`docs/spec/lexicon-binary.md`）與預測索引主詞庫部分的預編譯檔 `predidx-core.sjpi`（`docs/spec/prediction-index-binary.md`）各以自己的 `MAX_FILE` 為上限直接用 `open_bounded`：

- 開檔一次，在同一個 handle 上驗證「是一般檔（Windows 再驗 `FILE_TYPE_DISK`）」，長度以 64 位元判斷：0 位元組回 `Empty`、超過上限或超過 `isize::MAX` 回 `TooLarge`（32 位元的 i686 不會把長度截斷，`slice::from_raw_parts` 的前提成立），其餘失敗（缺檔、目錄、裝置、管線、對映失敗）回 `Io`；內容唯讀，錯誤不帶內容（R2）。`Mapped::open` 沒有上限，`TooLarge` 只可能是超過 `isize::MAX`。呼叫端依檔案各自保持原本的錯誤語意：`.sjlm` 與 `classes.sjc` 經 `map_or_empty` 把 `Empty` 轉為空緩衝交給解析器報 `LmError::Format`、`Io` 與 `TooLarge` 報 `LmError::Io`，`kn.sjkn` 依存在檢查後報 `LmError::KnSide`，trigram 表報 `LmError::TriTable`；會意把 `Io` 報成 `Io`、另兩種報成 `Format`。
- Windows：用 std 的 `OpenOptions` 加 `share_mode(FILE_SHARE_READ)` 開檔（等於 `CreateFileW(GENERIC_READ, FILE_SHARE_READ)`），先以 `meta.is_file()` 與 `GetFileType == FILE_TYPE_DISK` 拒絕目錄、裝置、管線（避免 0 位元組特殊檔誤判為 `Empty`），長度檢查過後 `CreateFileMappingW(PAGE_READONLY)` 傳那個長度的高低 32 位元、`MapViewOfFile(FILE_MAP_READ)` 傳同一個長度；對映物件的 handle 立刻關掉，由 view 撐住 section，`Drop` 時 `UnmapViewOfFile`。
- 平台差異：Windows 在 view 存在時不讓人刪除、截斷或以 rename 覆蓋該檔，卻擋不住別的程序之後以寫入開檔就地改位元組。所以「對映期間不就地改寫」仍是呼叫端的契約（`open`、`open_bounded` 都是 `unsafe fn`）；更新上述任一檔案要等引擎放掉對映之後（安裝程式升級前先停常駐程序）。會意模型也映射之後，常駐程序活著的期間 `data\lm\tinylm.sjtl` 一樣不能被刪除或覆蓋；測試在刪除暫存模型檔之前先放掉載入它的模型。

### 2.3 小模型與其他檔案讀取

- `core/src/mmap.rs`：`O_NONBLOCK` 與它的使用只在 `cfg(unix)`（Linux 0o4000，其他 Unix 0x0004）。會意模型在 Windows 與其他平台一樣映射（§2.2），不再整檔讀進記憶體；int8 矩陣不展開，可攜路徑每次只還原幾列到至多 128 KiB 的堆積暫存（`docs/spec/semantic-rerank.md` §2.4），結果和展開時逐位元相同，所以 Linux 對 Windows 的 rowstats 逐位元組比對不變。
- Accelerate 只在 Apple 平台（macOS；iOS 在 CI 只檢查編譯，測試只在本機模擬器跑）；Windows 與 Linux 一樣走 Plain 路徑（x86-64 上依執行期偵測用 AVX2 或 AVX-512F 的核心函式，結果和純量逐位元相同；`docs/spec/semantic-rerank.md` §2.4）。

### 2.4 當地日期

`core/src/learn.rs` 的 `local_day()`（自 1970-01-01 起算的當地日數）：Unix 版用 `time`／`localtime_r`；Windows 版用 `GetLocalTime`，把年月日以 `days_from_civil` 換成日數。語意相同：使用者當地的日曆日，含夏令時間。

### 2.5 學習檔（Windows `LearnStore`）

- `core/src/learn_store.rs` 的 `#[cfg(windows)]` 模組實作完整的 `LearnStore`，檔名（`learning.tsv`、`learning.tsv.tmp`、`learning.tsv.corrupt`）、標頭（`#shanjie-learning v1`）與上限（`MAX_BYTES = 16 MiB`）與 Unix 相同，目錄內不建立鎖檔；`LearnStore` 不 `derive(Debug)` 且模組內零日誌（R2）。
- **權杖身分與安全屬性**：
  - DACL 主體一律用目前權杖的 `TokenUser`：目錄與檔案皆使用不帶 `OICI` 的受保護 DACL `D:P(A;;FA;;;<TokenUser>)(A;;FA;;;SY)`，並以 `SetKernelObjectSecurity` 僅寫入物件本身（不做子樹自動繼承巡訪，避免改寫目錄內既有硬連結對端的 DACL）；`append` 的允許 ACE 白名單僅限 `{TokenUser, SYSTEM}`。
  - 所有權核對接受 `Owner SID == TokenUser || Owner SID == TokenOwner`（Medium IL 下 `TokenOwner == TokenUser`，不放寬；Elevated CI 允許自建 `BUILTIN\Administrators` 物件，同時 `C:\Windows`（`TrustedInstaller`）仍回 `StoreError::Ownership`）。
  - 完整性標籤 `S:(ML;;NRNW;;;ME)`（`NO_READ_UP | NO_WRITE_UP`，擋住 Low IL 讀寫）；目錄與檔案皆設 `FILE_ATTRIBUTE_NOT_CONTENT_INDEXED`。
- **兩段式零 TOCTOU 開啟與原子寫入**：
  - `open(dir)` 逐層檢查並建立目錄（遇 reparse point 立刻回 `StoreError::Io`），先唯讀開啟並長期持有不含 `FILE_SHARE_DELETE` 的 `dir_handle`（釘住目錄防止更名／刪除）驗型別／屬性／所有權，再於持有 `dir_handle` 期間以 `CreateFileW`（加 `FILE_FLAG_OPEN_REPARSE_POINT`）開啟寫入 handle 並核對 NTFS File ID（`dwVolumeSerialNumber`/`nFileIndexHigh`/`nFileIndexLow`）完全一致後套用受保護 DACL、Mandatory Label 與 `NotContentIndexed`（零 TOCTOU、不用 `SetNamedSecurityInfoW`）。
  - `load()` 先唯讀加 `FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS` 開啟，於同一 handle 驗證 `FILE_TYPE_DISK`、`!DIRECTORY`、`!REPARSE_POINT`、所有權與 `nNumberOfLinks == 1`（任一不符直接回 `Opened::Corrupt`，不讀內容、不改 ACL、不更名）；僅超限或標頭損壞時於原讀 handle 仍開啟期間以 `CreateFileW`（加 `FILE_FLAG_OPEN_REPARSE_POINT`）取得寫入 handle、核對相同 NTFS File ID 與屬性後套用安全屬性，再關閉原讀 handle 並以 `FileRenameInfoEx`（退回 `FileRenameInfo`）原子隔離為 `.corrupt`。
  - `save`／`save_forgetting` 以 `FILE_FLAG_OPEN_REPARSE_POINT`＋`FileDispositionInfoEx` 清舊 `learning.tsv.tmp`，以 `CREATE_NEW`＋嚴格 `SECURITY_ATTRIBUTES`＋`NotContentIndexed` 建新檔、寫完 `FlushFileBuffers`（`save_forgetting` 失敗仍續更名）後直接以 `FileRenameInfoEx` 原子取代 `learning.tsv`；`append` 驗證型別、屬性、連結數、所有權、`SE_DACL_PROTECTED`、白名單與長度上限後單次 `WriteFile`；`clear` 逐一對三檔以 `FILE_FLAG_OPEN_REPARSE_POINT`＋`FileDispositionInfoEx` 刪除，保留目錄與 ACL。
- **跨沙箱讀取控制**：核心另提供 `shanjie_engine_set_learning_read(engine, enabled)`（`docs/spec/c-abi.md`、`docs/spec/learning.md` §3.2），供常駐程序在服務低權限／沙箱用戶端時遮蔽全部 `Learner` 讀取路徑。
- 驗證：`ffi::tests::learning_open_persists_and_clears_on_windows`、`core/tests/learn_store.rs`、各 `engine_*.rs` 學習測試與 `core/tests/learn_store_win.rs`（含 `C:\Windows` 所有權、目錄釘住、junction／symlink／開著的 hardlink、寬鬆 DACL、`.corrupt` 屬性、真降權 Medium-IL／Low-IL 子行程隔離與 `set_learning_read`）。

### 2.6 測試的平台差異

- 測 POSIX 權限位元、symlink 或 `mkfifo` 本身的步驟標 `#[cfg(unix)]`（例如 `core/tests/learn_store.rs` 的 `mode()`／`from_mode()`／`symlink`／`mkfifo`／`/usr` 步驟、`engine_learn.rs` 的 `getrusage` 與 Unix append 拒絕測試、`ffi.rs` 與 `lm.rs` 的 symlink 步驟）；Windows 專屬的 ACL、junction、symlink、hardlink 與 Medium／Low IL 子行程隔離測試在 `core/tests/learn_store_win.rs`。
- 同一個測試只有幾步用 symlink 的，只把那幾步標 `#[cfg(unix)]`，其餘照跑：`lm::tests::load_opts_maps_the_trigram_table`（驗證 trigram 真的有 mmap、與讀進記憶體的分數逐位元相同、空檔／截斷／壞檔頭／目錄都拒絕）、`lm::tests::load_opts_maps_all_ngram_files`（驗證 `.sjlm`、`classes.sjc`、`kn.sjkn` 與兩張 `trigram*.sjt3` 皆經 mmap 載入、逐位元一致與各類錯誤優先序；懸空 symlink 與 FIFO 步驟在 Unix，目錄與壞檔步驟各平台皆跑）、`core/tests/kn_tiny.rs` 的 `load_reads_the_side_file_beside_the_model`（懸空 symlink 步驟只在 Unix）與 `ffi.rs` 的 `child_lm_tables`（損壞、截斷，懸空 symlink 只在 Unix）。
- 只拿 symlink 組模型資料夾的 fixture（`core/tests/common/toy.rs::lm_path` 等）有 `#[cfg(windows)]` 分支，改用 `fs::copy`；所以 engine_rerank、engine_fuzzy、engine_fuzzy_rerank 在 Windows 上照跑。
- 呼叫 `learning_open` 的跨平台測試（`learn_store.rs`、`engine_learn.rs`、`engine_newword.rs`、`engine_predict.rs`、`engine_english.rs`、`engine_english_next.rs`、`engine_mixed.rs`、`engine_half_punct.rs`、`engine_fuzzy_rerank.rs`）在 Windows 全數啟用；因為 `LearnStore` 持有不含 `FILE_SHARE_DELETE` 的目錄 handle，測試在 `remove_dir_all` 前先 `drop` 引擎／store，且 `engine_learn.rs::store_write_failure_sets_the_status_flag_and_keeps_the_commit` 於 Windows 以 `learning.tsv.tmp` 子目錄作障礙。
- Windows 不能刪除或改寫正在被 mmap 的檔（Unix 可以）。在還持有 `Lm`／`Colloquial`／engine 時刪或改寫對映檔的測試：`tri_tiny.rs` 的 `load_reads_each_profiles_table_beside_the_model`、`core/tests/kn_tiny.rs` 的 `load_reads_the_side_file_beside_the_model`（刪除 `kn.sjkn` 前補 `#[cfg(windows)] drop(on);`）、`engine_lm.rs` 的 `load_lm_refuses_a_bad_trigram_table`、`ffi.rs` 的 `child_lm_tables`，以及 `lm::tests::load_opts_maps_all_ngram_files`（在刪除／覆寫側檔前明確 `drop(lm)`）與 `colloquial::tests::colloquial_table_maps_sjlm`（在 `remove_dir_all` 前 `drop(colloq)`）。處置：刪除或改寫之前放掉持有映射的物件（既有測試用只在 Windows 編譯的 `#[cfg(windows)] drop(...)`），之後還要用到它的斷言在 Windows 上改成重新載入（`child_lm_tables` 另備一份沒被動過的複本資料夾載入引擎）。Unix 的既有行不動。
- f64 逐位元比對的 golden：`engine_digits.rs`、`pack_oov.rs` 與 `engine_auto_english.rs` 拿 macOS libm 的位元當答案，glibc 與 Windows 的 `log10` 在最後一位不同，所以跳過條件是 `!cfg!(target_vendor = "apple")`（Linux 照樣跳過；iOS 模擬器照樣比對）：`engine_digits.rs` 的三支與一個斷言、`pack_oov.rs`、`engine_auto_english.rs` 各一支。其他測試在 Windows 上的浮點不同一律視為缺陷，不改容差。

### 2.7 換行

`.gitattributes` 對 `data/**`、`eval/**`、`core/tests/**`、`cli/tests/**`、`scripts/**` 設 `text=auto eol=lf`。

- 理由：Windows 預設 `core.autocrlf=true`，checkout 會變成 CRLF，`DigitTable::parse` 遇到 `\r` 會失敗，數字表會在沒有訊息的情況下關掉。
- 用 `text=auto`，git 判定為二進位的檔（`eval/golden/` 下的 `.sjlm`、`.sjc`、`.sjkn`、`.sjtl`、`.sjt3`）不當文字處理，位元組不會被改。
- Unix 上沒有作用。驗證：`git ls-files --eol` 對上述二進位檔顯示 index 欄 `-text`、同資料夾的 `.tsv`／`.txt` 顯示 `i/lf`（CI 的換行檢查見 §2.9）。

### 2.8 評測 CLI

Windows 只建 `shanjie-eval`（`cargo build -p cli --release --bin shanjie-eval`）。`shanjie-replay` 用 Unix 專用的 API，Windows 上不建。

### 2.9 CI

Linux `debug` job 在既有步驟之後加三步：

1. `cargo build --release --locked -p cli --bin shanjie-eval`；
2. `scripts/ci-rowstats.sh rowstats-linux`：跑六組評測（dev302 `--dev 302`、打字測驗 `eval/dev/user-typing.txt`、錯字回報 `eval/dev/user-reported.txt`，各在聊天與書面設定下），Windows 輸入法出貨的旗標 `--context --packs acg,it --tinylm data/lm/tinylm.sjtl`，聊天另加 `--colloquial-core data/lm/colloquial.sjlm`，`--threads 4`，各寫一份 `--rowstats`（`--threads` 不改輸出的任何位元組）。這一組旗標驗的是兩個平台的核心逐位元組相同（常駐程序依 §5.5 第 5 點於放行情境帶入 `--context` 對應的左文與情境設定，詞包預設開 `acg,it,meme,beauty`；§5.11 第 12 點另有無前文重排三句對照指令）；
3. `actions/upload-artifact` 上傳這六份（artifact `rowstats-linux`）。

`windows` job（映像 `windows-2025`，`needs: changes`，和其他 job 同時開跑，`run=false` 時略過（不跟著 `mac_core`），逾時 45 分鐘，所有步驟用 bash）：

1. Rust 1.97.1（與 Linux 比對的那一邊相同）；
2. checkout（`.gitattributes` 讓資料是 LF）；
3. `scripts/fetch-models.sh` 取模型並核對 `data/*.sha256`；Git Bash 沒有 `shasum` 時改用 `sha256sum -c`（同一種檢查檔格式）；
4. 核心套件的單元測試與 doc-test（`cargo test -p core --release --locked --lib --bins`，再另跑 `--doc`）；`core/tests/*.rs` 在並行的 `windows-tests` job 跑；
5. 建 `shanjie-eval`，`scripts/ci-rowstats.sh rowstats-windows` 產生同樣六份；
6. 這六份以 artifact `rowstats-windows` 上傳；
7. 換行檢查：`git ls-files --eol data eval scripts core/tests cli/tests` 沒有 `w/crlf` 或 `w/mixed`，每個 `i/lf` 的檔工作區都是 `w/lf`；
8. 只編不測：`rustup target add i686-pc-windows-msvc aarch64-pc-windows-msvc` 後 `cargo build --locked -p core --target` 這兩個目標；
9. `shanjie-tip` 的建置與測試（§3.13）。

`windows-tests` job（映像 `windows-2025`，matrix 分兩片 `windows-tests (1)`、`windows-tests (2)`，`fail-fast: false`，`needs: changes`，`run=false` 時略過（不跟著 `mac_core`），各逾時 45 分鐘，所有步驟用 bash）：checkout、`scripts/ci-shard.sh windows --check-matrix`（matrix 的片名與腳本的相同）、Rust 1.97.1、`scripts/fetch-models.sh`，然後 `cargo test -p core --release --locked --test <這一片的每個測試檔> -- --skip …`。兩片合起來是 `core/tests/*.rs` 的每個檔各一次（含 `engine_cap.rs`）；哪個檔在哪一片由 `scripts/ci-shards.tsv` 決定，沒列到的檔（含新增的）在第 2 片，`scripts/ci-shard.sh` 印出 `--test` 清單並檢查沒有漏掉或重複的檔（`docs/spec/release-and-ci.md` §3.1）。每一片都跳過七個在 release 下斷言每鍵 p95 < 16 ms 的測試：`replay_standard_chat_production_path`、`replay_standard_302_of_302`、`replay_eten_302_of_302`、`replay_with_english_on`、`replay_with_english_on_and_the_revert_switches_off`、`replay_with_english_and_digits_on`、`perf_two_thousand_new_words_per_key`（4 vCPU 的 runner 量不準；它們的選字斷言在 Linux 與 macOS job 照跑）。

`rowstats` job（ubuntu-24.04，`needs: [changes, debug, windows]`，`run=false` 時略過（不跟著 `mac_core`），逾時 5 分鐘）下載兩邊的 artifact，逐檔 `cmp`，數量必須是 6 對 6，任何一份不同就失敗。`debug` 與 `windows` 都成功時它一定會跑；其中一個失敗時它被略過，但整個 run 照樣失敗。

其他 job 不受影響。

### 2.10 已知限制

- Windows 上的每鍵 p95 斷言沒有在 CI 驗證（§2.9 第 4 步）。
- 對映中的 n-gram 模型與伴生表（`.sjlm`、`classes.sjc`、`kn.sjkn`、`trigram*.sjt3`）不能被就地改寫（§2.2）；Windows 另外擋住刪除與 rename 覆蓋，更新這些模型檔要在引擎釋放之後。

## 3. TSF 文字服務（`windows/tip`）

### 3.1 crate、相依與建置

- 套件名 `shanjie-tip`，workspace 成員。DLL **不相依核心**、不載模型，只相依 `shanjie-win-proto`（§5.1）；`cargo tree -p shanjie-tip` 沒有 `core`，`dumpbin /exports` 沒有 `shanjie_` 開頭的匯出。`dumpbin /dependents` 列得到 `d2d1.dll` 與 `dwrite.dll`：候選窗用靜態匯入，不 delay-load、不用裸名稱 `LoadLibrary`（兩者不在 KnownDLLs）。
- 核心在常駐程序裡（`windows/host`），以 path 相依靜態連入，相依名稱改為 `shanjie_core = { package = "core", path = "../../core" }`：核心的套件名 `core` 會遮住標準函式庫的 `::core`，而 `windows` 的程序巨集展開成 `::core::ffi::c_void` 這類路徑。常駐程序**只呼叫 C ABI**（`shanjie_core::ffi::shanjie_*`，語意以 `core/include/shanjie.h` 為準），不用 `Engine` 的 Rust API：Mac 殼也只用這一層，`handled`、`commit`、`preedit`、`cursor_utf16` 的語意與 `catch_unwind` 都已寫在那裡。
- COM 用 `windows` 0.62 與 `windows-core` 0.62（`#[implement]`），只開用到的 feature（候選窗另開 `Win32_Graphics_Direct2D`、`Win32_Graphics_Direct2D_Common`、`Win32_Graphics_DirectWrite`、`Win32_Graphics_Dxgi_Common`、`Win32_Graphics_Gdi`、`Win32_UI_Accessibility`、`Win32_UI_HiDpi`；`ITfFnConfigure::Show` 啟動設定程式另開 `Win32_System_Environment`），放在 `[target.'cfg(windows)'.dependencies]`；這兩個以外沒有新相依，`Cargo.lock` 鎖版本。
- 支援 64 位元 x64（`x86_64-pc-windows-msvc`）與 ARM64（`aarch64-pc-windows-msvc`）；32 位元（x86／WOW64）不支援。
- cargo feature `timing`（預設關）：數字計時檔（§3.11），只用於 VM 量測，不用於給使用者的建置。
- cargo feature `release-ids`（預設關，`shanjie-win-proto`、`shanjie-tip`、`shanjie-host`、`shanjie-settings`、`shanjie-setup-ui`、`shanjie-maintain`、`shanjie-setup` 各有一個同名的）：選正式版身分（§6.1）；不開就是開發版身分。
- C 執行階段靜態連結：`.cargo/config.toml` 對 `cfg(all(windows, target_env = "msvc"))` 設 `-C target-feature=+crt-static`。理由：動態 CRT 會讓 DLL、常駐程序與設定程式相依 `VCRUNTIME140.dll`，沒裝 Visual C++ 可轉散發套件的乾淨 Windows 11 上 `LoadLibrary` 失敗（`regsvr32` 回 3）。這個設定套用到 workspace 裡所有 Windows MSVC 建置，評測 CLI 的輸出由 §2.9 的 rowstats 比對核對。每次建完 DLL、常駐程序與設定程式要用 `dumpbin /dependents` 核對沒有 `VCRUNTIME*`、`MSVCP*`、`api-ms-win-crt-*`、`ucrtbase` 相依，並核對沒有 delay-load 匯入。
- 風格：`unsafe` 區塊都有 `// SAFETY:` 註解；`Drop` 只釋放資源（§3.9）。

### 3.2 COM 進入點與註冊

- 匯出：`DllMain`（只記下模組的 `HINSTANCE`，什麼都不做）、`DllGetClassObject`（只認這個建置的 CLSID，其他回 `CLASS_E_CLASSNOTAVAILABLE`）、`DllCanUnloadNow`、`DllRegisterServer`、`DllUnregisterServer`。`IClassFactory` 不支援聚合（`CLASS_E_NOAGGREGATION`）。
- GUID 與名稱：值放在 `windows/proto/src/ids.rs` 的名稱表（開發版與正式版各一組，§6.1，兩邊共 10 個 GUID 兩兩零交集），`windows/tip/src/guids.rs` 取這個建置的那一組：CLSID、設定檔 GUID、組字虛線顯示屬性 GUID（`display_attr`）、目前詞段高亮顯示屬性 GUID（`display_attr_active`）、候選清單 UIElement GUID（`ui_element_cand`），以及設定檔名稱（開發版「善解輸入法（開發版）」、正式版「善解輸入法」）；語言 0x0404（zh-TW）。
- 註冊（`DllRegisterServer`，需要系統管理員）：
  - `HKLM\SOFTWARE\Classes\CLSID\{CLSID}`：預設值為設定檔名稱；`InprocServer32` 預設值為 DLL 的完整路徑，`ThreadingModel` 為 `Apartment`。
  - `ITfInputProcessorProfileMgr::RegisterProfile`（語言 0x0404，啟用）。
  - `ITfCategoryMgr::RegisterCategory` 登記五個類別（註冊與取消註冊共用 `CATEGORIES` 陣列）：`GUID_TFCAT_TIP_KEYBOARD`、`GUID_TFCAT_TIPCAP_IMMERSIVESUPPORT`、`GUID_TFCAT_TIPCAP_COMLESS`、`GUID_TFCAT_DISPLAYATTRIBUTEPROVIDER`、`GUID_TFCAT_TIPCAP_UIELEMENTENABLED`（UILess 候選清單 `ITfCandidateListUIElement`）。
  - 明確**不**登記 `TIPCAP_SECUREMODE`（安全桌面）。
- 取消註冊（`DllUnregisterServer`）：逐個 `UnregisterCategory`、`UnregisterProfile`、`ITfInputProcessorProfiles::Unregister`（盡力而為，結果忽略），再 `RegDeleteTree` 刪 CLSID 鍵（鍵不存在不算錯）；回傳值只看登錄刪除的結果。只呼叫前兩個時，`HKLM\SOFTWARE\Microsoft\CTF\TIP\{CLSID}`（含 `Category`、`LanguageProfile` 子鍵）會留下（測試 VM 量到，2026-11-21 第 4 時段）；補上 `Unregister` 之後（MSI 0.0.264，2026-11-21 第 5 時段）：無介面安裝後這個鍵在、無介面解除安裝後不在、重開機後仍不在，和裝之前的乾淨機器相同（U6）；開發版與正式版並存時解除安裝正式版，只拿掉正式版的鍵，開發版的鍵與設定檔照舊（D1）。
- 驗證：`regsvr32 /s <dll>` 結束碼 0、讀登錄核對 CLSID 與設定檔鍵存在；`regsvr32 /s /u <dll>` 後鍵不在（含 `CTF\TIP\{CLSID}`）、輸入法清單沒有善解。

### 3.3 安裝位置與信任

- TIP 會被載進每個程序（含提升權限的），所以 DLL、常駐程序 `shanjie-host.exe` 與資料放在同一個只有系統管理員能寫的資料夾（開發版身分為 `C:\Program Files\shanjie-dev\`，正式版身分為 `C:\Program Files\Shanjie\`，由 MSI 裝，§6.2），`regsvr32` 只註冊這個路徑上的 DLL。DLL、常駐程序或模型被一般使用者換掉就等於提權。
- 常駐程序的路徑從 DLL 自己的位置推，資料路徑從常駐程序自己的位置推：`GetModuleFileNameW`（緩衝不夠就加倍重取，最多 65536 單位，仍放不下或取不到就回 `None`，不拿截斷的前綴去推資料夾），資料在常駐程序旁的 `data\`（`lexicon`、`packs`、`lm\bigram.sjlm`、`lm\tinylm.sjtl`、`lm\colloquial.sjlm`）；不帶 `timing` 的建置不讀環境變數（只有帶 `timing` 的量測版讀一個開關，§5.2）。模型檔要與 `data/*.sha256` 相符。
- 執行期不載入別的 DLL。
- 驗證：複製進 VM 後核對 DLL 與每個模型檔的雜湊；用 `Get-Acl` 核對 DLL 與整個資料夾樹，Users、Authenticated Users、Everyone、INTERACTIVE、ALL APPLICATION PACKAGES 都沒有寫入權（最多讀取與執行）。

### 3.4 引擎：在常駐程序裡

- 引擎只在常駐程序裡、只有一個（§5）。DLL 不載入任何模型。
- 常駐程序先建好 pipe 再載模型（§5.2）。啟動時依 HKCU 的 `Layout`（0 標準／1 倚天）以 `shanjie_engine_new_packs` 建初始引擎並載入全部模型，接著呼叫 `shanjie_engine_share` 抽出共用只讀資產 handle（`ShanjieShared`，由單一設定監視執行緒持有）；日後詞包或鍵盤排列熱重載時在鎖外以 `shanjie_engine_new_shared(<shared>, layout, <data>\packs, packs & 0x1F)` 重建引擎，不必重複載入模型檔。目前引擎設定邊界：
  1. **已接入冷啟動與熱生效**：`Layout`（0 標準／1 倚天，預設 0，透過 `ShanjieShared` 背景重建與空閒切換）、`set_key_scheme`（`KeyScheme`，0 或 1，預設 1）、`set_demote`（`DemoteSensitive`，預設 1）、`set_rerank`（`Rerank`，預設 1）、`set_rerank_level`（`RerankLevel`，0..=2，預設 1）、`set_profile`（依 `ProfileMode` 0 自動／1 聊天／2 書面與 `AppProfiles` 覆寫表解析，§5.5 第 5 點；預設 `0` 自動）、`set_left_context`（依 §5.5 第 5 點於組字起點從未受阻的非敏感純 Medium-IL 客戶端帶入最多 64 純量值前文，組字結束／接手／錯誤或受阻客戶端清成 `NULL`）、`set_prediction`（`Prediction`，0 或 1，預設 1）並固定啟用非同步預測 `set_pred_async(1)`、`set_candidate_vertical`（`CandidateVertical`，0 橫排／1 直排，預設 1）並固定啟用直排三欄展開 `set_vertical_expand(1)`、`set_fuzzy`（`FuzzyFlags` 6 位元 `0..=63`，預設 0）、`set_tone3`（`Tone3Sandhi`，預設 1）、`set_abbreviation`（`Abbreviation`，預設 0）、`set_punct_layout`（`PunctLayout`，0 蘋果／1 小麥，預設 0）、`set_half_punct`（`HalfPunct` 為 1 時送 `HalfPunctMask & 0x07FFFFFF`，否則 `0`）、完整五詞包遮罩 `packs & 0x1F`（`SHANJIE_PACK_ACG` (`1`)、`SHANJIE_PACK_QUOTES` (`2`)、`SHANJIE_PACK_IT` (`4`)、`SHANJIE_PACK_MEME` (`8`)、`SHANJIE_PACK_BEAUTY` (`16`)；預設遮罩 `29` = `1|4|8|16`，動漫、資訊、迷因與美妝預設開，經典台詞預設關，與 Mac 一致）、英文混打四開關（`set_english` 預設 `1`、`set_english_reversal_guard` 預設 `1`、`set_english_key_order` 預設 `1`、`set_english_overwrite` 預設 `0`，啟動與重建均顯式覆寫核心預設 `1`；核心從同資料夾自動載入 `digits.tsv`、`english.tsv` 與 `mixed-words.tsv`），以及選字記憶（`learning_open`、`set_learning`、`set_learning_read`、`learning_clear`、`learning_status`，詞包或鍵盤排列重建後自動續接同一個學習目錄，見 §2.5、§5.2、§5.5）；
  2. **引擎固定初始化項目**：`shanjie_engine_set_punctuation`（寫入 Windows 內建公開標點候選表，見下）與 `shanjie_engine_set_ascii(e, 0)`。各 setter 回傳的快照立刻釋放。
- **內建標點候選表**：常駐程序在 `engine::load_with_settings` 與 `engine::rebuild_from_shared` 初始化新引擎時，皆以 `shanjie_engine_set_punctuation` 寫入內建公開標點表（`WINDOWS_PUNCT_TABLE_CSTR`，UTF-8 以 `\n` 分行、`\t` 分欄；回傳非 `0` 視為載入／重建失敗，依 R2 不記內容）。Mac 殼在啟動時讀本機 macOS 私有框架的標點檔，Windows 沒有該系統檔，因此由常駐程序改以純公開表供應擴充候補：完整保留核心 `DEFAULT_PUNCT`（`docs/spec/keys-and-composition.md` §8.3）全部 10 列（`，`、`。`、`：`、`「`、`」`、`、`、`『`、`』`、`‘`、`“`），並僅從 MIT 授權的小麥注音詞庫 `data/lexicon/mcbpmf-data.txt`（`_punctuation__` 的 `…`、`—`）擴充 `。`（附加 `……` U+2026 U+2026、`⋯⋯` U+22EF U+22EF）、`、`（附加 `——` U+2014 U+2014），以及新增 `～`（`——` U+2014 U+2014），共 11 列、零蘋果資料。核心預設表 `DEFAULT_PUNCT` 與 `set_punct_layout` 不變。
- **按鍵習慣、鍵盤排列與設定熱重載**：設定存在 `HKCU\<這個建置的設定機碼>`（開發版 `Software\shanjie-dev`、正式版 `Software\Shanjie`，路徑取自名稱表 `ids.rs`，§6.1）。常駐程序啟動時以防 symlink 方式讀入一次（§5.2），`engine::load_with_settings` 本身不讀登錄，所以測試不受跑測試那台機器的登錄影響。背景監視執行緒偵測 HKCU 變更後即時套用：
  - 只需 setter 的欄位直接更新目前引擎 `g.eng` 與待換引擎 `pending_eng`（若正排隊），並在 `pending_eng` 換入 `g.eng` 前重新套用最新非重建 `Settings`，確保切換後不遺失設定。
  - 需重建引擎的變更（`Packs & 0x1F` 或 `Layout`）在鎖外以 `shanjie_engine_new_shared` 建好新引擎後，空閒時立即切換，組字進行中則暫存於 `pending_eng` 並在組字結束／釋放／斷線／錯誤重設時切換，舊引擎一律在引擎鎖外釋放。
  - **`ClientConfig.layout` 嚴格反映目前活躍引擎 `g.eng` 的排列**：背景重建進行中、`pending_eng` 排隊等候組字結束期間、或重建失敗保留舊引擎時均維持舊值不提前更新；僅在 `g.eng` 實際完成置換的同一把 `SHARED` 鎖內原子同步更新 `ClientConfig.layout` 並遞增 `config_gen`（經 `Out.config_gen` 通知 `shanjie-tip` 透過 `T_GET_CONFIG` 同步）。DLL 只從 `Welcome` 與 `T_CONFIG` 得知 `ClientConfig`，不讀登錄（§3.6、§5.3）。
- 中英混打預設開，核心一併載入 `digits.tsv`、`english.tsv` 與 `mixed-words.tsv`；關閉 `English` 時則退回純注音與既有 replay 行為。
- 與 replay 的差別：replay 每一鍵之後當場把重排算完、套用；常駐程序在背景算，客戶端來問才套用（§5.2）。重排在下一個重新解碼的鍵之前套用完的話，兩者解出的字相同；來不及套用時，那一刻顯示與送出的是 n-gram 的字。`Rerank` 是 0 時 `set_rerank(0)`：會意與常談表照樣載入，但不產生重排工作，解出的字等於 replay 帶 `--no-tinylm`（它連會意與常談表都不載；會意與常談表只在重排工作裡起作用），差別只有凍結視窗 W（有沒有小模型時不同），只影響約 45 字以上的組字。
- 載入失敗或引擎的鎖 poisoned：常駐程序結束（§5.2），不留任何錯誤文字（`shanjie.h` 規定不能記 LM 路徑）。
- 引擎指標需要 `unsafe impl Send`；旁邊有編譯期斷言「核心的引擎型別本身是 `Send`」，斷言不成立就不可寫這行 `unsafe impl`。
- **組字的擁有者**：好幾個 App、`explorer.exe` 這類程序的好幾個 UI 執行緒共用這個引擎。常駐程序記下目前組字的擁有者 `(連線 ID, ctx)`（§5.3）。別的擁有者送來按鍵時，先 `reset(mode 1)`（丟掉，**不能用 mode 0**：那會把前一個視窗的字送進這個視窗），擁有者換成新的，再照常處理，回應帶 `took_over`。DLL 在 `OnSetFocus`、`OnKillThreadFocus`、`Deactivate`、`OnCompositionTerminated` 與文件改動失敗時送 `Release`，panic 之後送 `Reset` 並關連線；常駐程序只在擁有者相符時 reset。
- 輸出開了候選窗或已進入的預測列（`candidate_selected >= 0`），以及未進入的被動預測列（`candidate_selected == -1 && candidate_count > 0`）時，常駐程序在同一個 `SHARED` 鎖內把可見的列、`candidate_selected`、`candidate_first`、`candidate_total`、`candidate_vertical`、`candidate_columns` 與 `pred_pending` 複製進 `Out`（§5.3）；不補任何按鍵。候選窗／預測列的狀態在核心裡，開著時下一個按鍵或 `T_PICK`（§5.2）照常進核心。
- 驗證：兩個視窗不串字（§3.13 (e2)），§5.11 第 10 點的單元測試。

### 3.5 TIP 實例與 TSF 介面

每個 UI 執行緒一個 `TextService` 實例（`#[implement]` 了 `ITfTextInputProcessorEx`、`ITfThreadMgrEventSink`、`ITfThreadFocusSink`、`ITfKeyEventSink`、`ITfCompositionSink`、`ITfDisplayAttributeProvider`、`ITfFunctionProvider`、`ITfFunction`、`ITfFnConfigure`），所有文件修改都在 edit session（`ITfEditSession`）裡做。

- `ActivateEx`：記下 thread manager 與 client id；開計時檔（§3.11）；旗標有 `TF_TMAE_SECUREMODE` 時這個執行緒不動作（不載引擎、不註冊 sink）；否則註冊 sink（`AdviseKeyEventSink`、`ITfThreadMgrEventSink`、`ITfThreadFocusSink`），向 `ITfCategoryMgr::RegisterGUID` 取顯示屬性的 atom，把鍵盤隔間設成開。註冊 sink 失敗會撤銷已註冊的並回傳失敗。
- `Deactivate`：結束自己的組字（§3.8）、撤銷 sink、清掉狀態，之後不動作。
- 實作的 sink 與用途：`OnTestKeyDown`／`OnKeyDown`、`OnTestKeyUp`／`OnKeyUp`（一律回 `pfEaten = FALSE`；`OnPreservedKey` 一律不吃；純 Shift `OnTestKeyDown`／`OnKeyDown` 亦直接回 `pfEaten = FALSE` 以保留 `CjkSpacing` 前字狀態與輪詢世代）、`OnCompositionTerminated`、`OnUninitDocumentMgr`（清除該文件的工作列暫時英數狀態 `ascii_dims`）、`ITfThreadMgrEventSink::OnSetFocus`（換文件時結束組字，非組字且啟用中時經 `T_GET_CONFIG` 同步設定）、`ITfThreadFocusSink::OnSetThreadFocus`（非組字且啟用中時經 `T_GET_CONFIG` 同步設定）、`ITfThreadFocusSink::OnKillThreadFocus`（換到別的執行緒時結束組字）。Deactivate 時銷毀模式提示窗。
- **設定入口**（`ITfFunctionProvider` + `ITfFnConfigure::Show`，包在 `guard::com`）：標準 TSF COM 呼叫端（或 Windows 10 傳統介面）呼叫 `Show` 時，DLL 先檢查目前程序權杖（必須非工作階段 0、非 SYSTEM／服務帳號、非 AppContainer、非提升權限、非受限權杖、完整性剛好是 Medium，否則回 `E_ACCESSDENIED`），套用每程序 2 秒節流，再以 `CreateProcessW` 啟動同資料夾的 `shanjie-settings.exe`（`bInheritHandles = FALSE`、乾淨使用者環境區塊 `CreateEnvironmentBlock(TOKEN_QUERY | TOKEN_DUPLICATE, FALSE)`、優先以 `CREATE_UNICODE_ENVIRONMENT | CREATE_BREAKAWAY_FROM_JOB` 啟動；若呼叫端身處未開放脫離的 Job Object 而使第一次呼叫回傳 `ERROR_ACCESS_DENIED`（5），則保留乾淨環境與套件脫離屬性並移除 `CREATE_BREAKAWAY_FROM_JOB` 重試一次，其餘錯誤碼一律不重試；若呼叫端有套件身分則兩次嘗試皆帶 `EXTENDED_STARTUPINFO_PRESENT` 並以 `UpdateProcThreadAttribute(PROC_THREAD_ATTRIBUTE_DESKTOP_APP_POLICY, PROCESS_CREATION_DESKTOP_APP_BREAKAWAY_OVERRIDE = 4)` 脫離套件環境；失敗不拋窗、只回 HRESULT）。`ITfFunctionProvider` 只在 `GUID_NULL`（或本機 CLSID）+ `IID_ITfFnConfigure`／`IID_ITfFunction`／`IID_IUnknown` 時回傳自身介面，不另外建立子物件。Windows 11 25H2（build 26200.8037）實測顯示現代「設定」之 `SettingsHandlers_Language.dll` 不連結 `msctf.dll`、不查詢 `IID_ITfFnConfigure`，僅對內建微軟輸入法 CLSID 顯示「鍵盤選項」（第三方 TIP 在語言選項下僅顯示「移除」）；使用者於 Windows 11 的設定入口由每機開始功能表捷徑（§6.2、§7）與工作列輸入指示器選單（§3.14）承接。
- **鍵盤開關隔間**（`GUID_COMPARTMENT_KEYBOARD_OPENCLOSE`）：`ActivateEx` 時設成開；每一份文件（document manager）**第一次**拿到焦點時（`OnSetFocus`、`OnSetThreadFocus`）也設成開，因為 Windows 的開關狀態跟著視窗走，新開的視窗可能是關的；之後回到同一份文件時保留當下的值，不覆蓋使用者自己改的狀態，與微軟注音的中英模式各視窗分開記一致。這個隔間為關時，`OnTestKeyDown`、`OnKeyDown` 一律直通。TIP 另有由工作列左鍵切換的每文件（`ITfDocumentMgr`）暫時英數狀態（`ascii_dims`），預設為中文模式。
- 停用的 context：`GUID_COMPARTMENT_KEYBOARD_DISABLED` 或 `GUID_COMPARTMENT_EMPTYCONTEXT` 為真時（例如密碼欄這類 context），`OnTestKeyDown`、`OnKeyDown` 都直通。
- **隱私閘門**（`windows/tip/src/privacy_gate.rs`，供學習、前文讀取、候選窗／預測列、英文斷開提示、中英模式浮窗與 `CjkSpacing` 共用同一組單一實作；每鍵於同步 edit session 內在送出 `Key` 之前取樣，且只送出布林 `allow_learning` 旗標，不傳也不記錄任何程序名、視窗類別或文字）：
  - **程序名單閘門**：每個程序啟動時以 `QueryFullProcessImageNameW` 查詢一次映像路徑並快取，基底檔名（ASCII 不分大小寫）命中 10 個密碼管理器名單（`1password.exe`、`bitwarden.exe`、`keepassxc.exe`、`keepass.exe`、`enpass.exe`、`dashlane.exe`、`lastpass.exe`、`protonpass.exe`、`roboform.exe`、`nordpass.exe`）或映像路徑無法取得時，一律 fail-closed（`allow_learning = false`，並同步停用中英模式浮窗與 `CjkSpacing`）。
  - **Win32 Edit/RichEdit 唯讀檢查（`HwndEditKind`）**：透過 `ctx.GetActiveView().and_then(|v| v.GetWnd())` 取得視窗控制代碼（零 `SendMessage`），以 64 個 UTF-16 單位緩衝呼叫 `GetClassNameW`（拒絕空字串、`n >= 63` 的截斷名稱與非 ASCII 字元）並以唯讀 `GetWindowLongW(hwnd, GWL_STYLE)` 讀取樣式，將活動視窗分成三類：
    - `Password`：類別命中 9 個 Edit／RichEdit 類別白名單（ASCII 不分大小寫：`edit`、`richedit`、`richedit20a`、`richedit20w`、`richedit50a`、`richedit50w`、`richedit60w`、`richeditd2d`、`richeditd2dpt`）且 `GWL_STYLE` 含 `ES_PASSWORD`（`0x0020`），立即判為密碼欄（`allow_learning = false` 且 `suppress_cand = true`）；
    - `RichEditNonPassword`：類別命中 8 個 RichEdit 類別白名單（上述 9 類扣除 `edit`）且 `GWL_STYLE != 0` 且未設 `ES_PASSWORD`；
    - `Other`：其餘所有類別（含未設 `ES_PASSWORD` 的 `edit`）、無效／截斷／非 ASCII 類別名、空 `HWND` 或 `GWL_STYLE == 0`。
  - **`GUID_PROP_INPUTSCOPE` 取樣**：對目前組字範圍（先核對 `comp.ctx` 與目前 `ctx` 為同一介面指標）或預設選取範圍（以 RAII guard 確保 `TF_SELECTION.range` 在 unwind 時也釋放）呼叫 **`ITfContext::GetAppProperty(&GUID_PROP_INPUTSCOPE)`**（回傳 `ITfReadOnlyProperty`，不可用 `GetProperty`）。
    - `GetAppProperty` 回傳 `S_OK`（`windows_core::Error::empty()`，對應 COM 回傳 `S_FALSE` 搭配 `NULL` 輸出指標）或 `E_NOTIMPL` 時，視為宿主未設定 `InputScope`（`NORMAL`，與 Mac 行為對齊：一般文字 App 未設屬性仍可學習，仍受 `TF_TMAE_SECUREMODE`、程序名單閘門、常駐程序權杖閘門與 `ES_PASSWORD` 保護）；`GetAppProperty` 回傳 `E_FAIL` 等其他任何錯誤一律 fail-closed（`ScopeVerdict::FAIL_CLOSED`：`allow_learning = false`、`suppress_cand = false`、`fail_closed = true`）。
    - 初始 `GetValue(ec, range)` 回傳 `E_NOTIMPL`，或**僅在活動檢視經上述唯讀檢查分類為 `RichEditNonPassword`（8 類 RichEdit、`GWL_STYLE != 0` 且無 `ES_PASSWORD`；實測 Windows 11 25H2 build 26200.8037 MSIX 記事本 `RichEditD2DPT` 於空選取與組字中均回傳 `E_FAIL`）時回傳 `E_FAIL`（`0x80004005`）**，視為宿主未設定 `InputScope`（`NORMAL`）；非 `RichEditNonPassword` 宿主的 `E_FAIL` 與其他所有錯誤碼（`S_OK`、`S_FALSE`、`TF_E_DISCONNECTED`、`TF_E_NOLOCK`、`E_OUTOFMEMORY`、`E_INVALIDARG`、`E_ACCESSDENIED` 等）一律回傳 `ScopeVerdict::FAIL_CLOSED`。
    - `GetValue` 回傳 `VT_EMPTY` 且 `range.IsEmpty(ec) == FALSE`（非空範圍可能橫跨多個屬性值）時，必須 `Clone` 並 `Collapse(ec, TF_ANCHOR_START)` 後重查 `GetValue`，**該折疊重查對任何錯誤（含 `E_FAIL` 與 `E_NOTIMPL`）一律無條件回傳 `ScopeVerdict::FAIL_CLOSED`**，仍為空才回 `NORMAL`。
    - `VARIANT` 非空時，若轉型 `IUnknown`／`ITfInputScope` 失敗、`GetInputScopes` 失敗、`n > 0 && scopes.is_null()` 或 `n > 256`（`MAX_INPUT_SCOPES`），一律回傳 `ScopeVerdict::FAIL_CLOSED`（凡 `!scopes.is_null()` 必以 `CoTaskMemFree` 釋放）。
    - 10 個敏感 Windows SDK `InputScope` 碼（全數於 `#[cfg(windows)]` 編譯期 `const assert` 對照 SDK 常數）與 `FAIL_CLOSED` 分級：
      - 5 個密碼／PIN 碼（`PASSWORD_OR_PIN`：`allow_learning = false`、`suppress_cand = true`、`fail_closed = false`，同時停學、停讀前文、抑制候選窗／預測列／`ITfUIElementMgr` UILess／英文斷開提示／中英模式浮窗，並重置且略過 `CjkSpacing`，§3.15）：`IS_PASSWORD`（31）、`IS_NUMERIC_PASSWORD`（63）、`IS_NUMERIC_PIN`（64）、`IS_ALPHANUMERIC_PIN`（65）、`IS_ALPHANUMERIC_PIN_SET`（66）；
      - 5 個私密／帳號碼（`PRIVATE_ONLY`：`allow_learning = false`、`suppress_cand = false`、`fail_closed = false`，停學、停讀前文並經 `blocks_cjk_spacing()` 重置且略過 `CjkSpacing`，但照常開候選窗與提示浮窗；滑鼠點選 `T_PICK`、翻頁 `T_PAGE` 與 `T_SET_ASCII` 亦受常駐程序 `ctx_allow_learning` 封鎖寫入，§5.5）：`IS_EMAIL_USERNAME`（4）、`IS_EMAIL_SMTPEMAILADDRESS`（5）、`IS_LOGINNAME`（6）、`IS_EMAILNAME_OR_ADDRESS`（60）、`IS_PRIVATE`（61）；
      - 取樣錯誤（`FAIL_CLOSED`：`allow_learning = false`、`suppress_cand = false`、`fail_closed = true`）：停學、停讀前文，同時經 `blocks_cjk_spacing()`（`!allow_learning`）重置且略過 `CjkSpacing`，並經 `blocks_hint()`（`suppress_cand || fail_closed`）抑制中英模式浮窗（`modehint`）與英文斷開提示（`cand::capture_hint`，兩者均透過 `RichEditNonPassword` 的 `allow_e_fail` 放行 Win11 記事本初始 `E_FAIL`）。
  - **殘餘限制**：若應用程式僅於執行期呼叫 `EM_SETPASSWORDCHAR` 遮罩一般 Edit／RichEdit、既未於 `GWL_STYLE` 設 `ES_PASSWORD` 也未設敏感 `InputScope`，因在 TSF edit session 內送出 `SendMessage(EM_GETPASSWORDCHAR)` 有重入與死結風險，TIP 不主動查詢該訊息。
- 這個實例未啟用（`ActivateEx` 之前、`Deactivate` 之後、安全模式）、或客戶端被擋住（斷路器、`Refuse { 1 }` 之後、`Refuse { 3 }` 的冷卻，或組字區空時連不上常駐程序，§5.4）時，同樣直通。

### 3.6 按鍵對應與 `OnTestKeyDown`

- 虛擬鍵碼換成 `ShanjieKey`：`VK_SPACE` 2、`VK_RETURN` 3、`VK_BACK` 4、`VK_DELETE` 5、`VK_ESCAPE` 6、`VK_LEFT` 7、`VK_RIGHT` 8、`VK_UP` 9、`VK_DOWN` 10、`VK_HOME` 11、`VK_END` 12、`VK_TAB` 13。
- `VK_PRIOR`（kind 14）、`VK_NEXT`（kind 15）**只在直排一般候選窗開著（`page_keys_open = (candidate_vertical == 1 && candidate_selected >= 0)`）、而且沒有任何修飾鍵（含 Caps Lock）時**才換成按鍵：核心只在直排候選窗開著且沒有修飾鍵時收這兩個鍵（`shanjie.h`）。被動預測列與已進入的直排／橫排預測列（`candidate_vertical ∈ {0, 2}`）上 `page_keys_open` 一律為假，所以 `PageUp`／`PageDown` 不會被吞掉。TIP 實例另外追蹤 `sel_open = (candidate_selected >= 0)` 供 `may_eat` 與 `Poller::tick` 判定是否開窗／已進入列（不同於可見性與 100 ms 慣性）；兩者皆在組字結束的每一條路（直通、`took_over`、`Release`、換焦點、停用、`OnCompositionTerminated`、改文件失敗、panic）清掉。表外的鍵（功能鍵、數字鍵盤、`VK_PROCESSKEY` 等）換不出來，直通。
- 字元鍵（`0`–`9`、`A`–`Z`、`VK_OEM_1`–`VK_OEM_7`、`VK_OEM_PLUS`、`VK_OEM_MINUS`、`VK_OEM_COMMA`、`VK_OEM_PERIOD`）送 kind 1，`ch` 是美式鍵盤上該鍵**不按 Shift** 的字元（`a`、`1`、`,`、`;`、`` ` ``、`\` …）。標準注音排列依實體鍵位，與目前的鍵盤配置無關，所以用固定的表，不呼叫 `ToUnicode`。
- 修飾鍵：Shift → bit0、Ctrl → bit1，Caps Lock 為開時帶 bit4（`GetKeyState` 的 toggle 位元；核心第 1 條直通）。帶 Alt 或 Win 的鍵（含 AltGr＝Ctrl+Alt）不送核心，`pfEaten = FALSE`。
- **`OnTestKeyDown` 不推進引擎**，只回答「可能會吃」，函式是 `may_eat(&cfg, composing, sel_open, key)`：當此文件處於工作列切換之暫時英數模式且組字區空時一律直通（不送常駐程序），唯一例外為 `CjkSpacing` 開啟、非密碼管理器／非排除程式、前字在記憶體記為 `Han` 且鍵為不帶其他修飾的 `A–Z`/`a–z`/`0–9`（含 `Shift+A–Z`，不含 `Shift+數字`），由 TIP 直接插入空白加半形字元；暫時英數模式且組字開著、為標準注音不省韻時，Shift＋可視 ASCII 字元會在 `OnKeyDown` 轉成無修飾 `KIND_CHAR` 送核心。**帶 `MOD_CAPS`（Caps Lock 開著）的鍵不論是否組字或開窗一律回 FALSE**：核心規則 1 在任何狀態下都不處理 `MOD_CAPSLOCK` 並保持組字不動，直接在 `OnTestKeyDown` 拒絕可避免 IMM32／CUAS 把 `CapsLock+A..Z`／`0..9`／OEM／空白吞成 `VK_PROCESSKEY`。其餘情形下，這個實例有開著的組字時，任何換得出來的鍵都回 TRUE；沒有組字時，剛好是核心在組字區空時會處理的鍵才回 TRUE，依 `ClientConfig` 的 `key_scheme`、`layout`、`punct_layout`、`half_punct_mask`、`english` 與 `abbreviation`：
  - 無修飾鍵的字元鍵：`key_scheme == 0`（Mac）下標準排列（`layout != 1`）一律回 TRUE，倚天排列（`layout == 1`）下 `5` 與 `6` 既非注音、非聲調、亦非 `PLAIN_PUNCT` 而回 FALSE（其餘 45 鍵回 TRUE）；`key_scheme == 1`（微軟注音）下單按符號鍵 `[`、`]`、`\`、`'`、`=`、`` ` `` 在非注音／非聲調鍵時照規則 2m 直通而回 FALSE（倚天排列的 `'`＝ㄘ、`=`＝ㄦ 維持回 TRUE，倚天 `5`/`6` 仍回 FALSE）；
  - `MOD_SHIFT`：若 `english_shadow` 為真（`english && layout == 0 && !abbreviation`），納入 `Shift+A..Z`；`key_scheme == 1`（微軟注音）下其餘所有 `Shift+` 符號鍵皆依規則 2m 直通給 App 出半形 ASCII，一律回 FALSE（不讀取 `half_punct_mask` 與 `punct_layout`）；`key_scheme == 0`（Mac）下則先檢查 `half_punct_mask`（bits 0..=20），未命中時依 `SHIFT_PUNCT`，且 `punct_layout == 1`（小麥）額外納入 `Shift+2..8`；
  - `MOD_CONTROL`：`key_scheme == 0` 下僅含 `Ctrl+\`（核心第 1 條例外）；`key_scheme == 1` 下含實測有效的 6 鍵 `Ctrl+,`、`Ctrl+.`、`Ctrl+;`、`Ctrl+'`、`Ctrl+[`、`Ctrl+]`（規則 1m），`Ctrl+\` 與其餘 14 個 `Ctrl+<key>` 皆回 FALSE；
  - 其他回 FALSE，鍵直接交給 App，包括核心會直通的空白鍵、無 `english_shadow` 時的 Shift＋英文字母與 Caps Lock 開著時的鍵（規則 1、22）。理由見 §5.4：IMM32 宿主裡 `OnTestKeyDown` 回 TRUE 而 `OnKeyDown` 放行的鍵會消失（特別是倚天 S0 的 `5`/`6` 與任何狀態下的 `CapsLock` 鍵都不會在「執行」對話框或 Win10 記事本被吞成 `VK_PROCESSKEY`）；組字中 `OnTestKeyDown` 既已回 TRUE，若 `OnKeyDown` 遇規則 21 放行可視 ASCII 鍵（如 `Shift+2..8`、`Shift+-`、`English=0` 時的 `Shift+A..Z`、倚天 `5`/`6`），由 `keys::passthrough_ascii`（同表固定實體美式鍵位，絕不呼叫 `ToUnicode`；`A–Z` 看 `Shift ^ Caps`、`0–9` 與 11 個 OEM 僅看 `Shift`、`Space` 回 `' '`、帶 Ctrl／Alt／Win 與控制／導航／功能鍵回 `None`）轉由 TIP 直接補字並回 TRUE（§3.7、§5.4）。**候選窗開著或已進入預測列（`sel_open == true`）時**照「有組字」算（`composing || sel_open`）：非 `MOD_CAPS` 且換得出來的鍵都回 TRUE，其中核心要吃的鍵（數字 1–9、↑↓←→、Tab、空白、Enter、Esc、Backspace、直排一般候選窗的 Page Up／Page Down）一個都不漏；Page Up、Page Down 在 `page_keys_open == false`（含未開窗、被動與已進入預測列）時不換成按鍵，所以回 FALSE。
- **`ClientConfig` 只來自這條連線的 `Welcome` 與 `T_CONFIG`**（§5.3），DLL 不讀登錄：`client::config()` 回這個執行緒目前連線快取的 `ClientConfig`，沒有連線時是 `None`（連線因閒置關閉後可由 `last_config()` 保留經過版本不符降級處理後的最後已知設定）。收到 `Out` 或 `Polled` 時若 `config_gen` 不同，或在 `OnSetThreadFocus`／`OnSetFocus`（非組字）時，DLL 送 `T_GET_CONFIG` 刷新快取的 `ClientConfig`（§5.4）。組字區空而還不知道 `ClientConfig` 時：任何有效組合下都回 FALSE 的鍵（`may_eat_either`）不連線、直接回 FALSE；其他鍵（含 `Shift+A..Z`）先 `client::ready()`（連上，§5.4），再用連線的 `ClientConfig` 判斷（含倚天連上後拒絕 `5`/`6`）。組字中與窗開著時照上面，非 `MOD_CAPS` 且換得出來的鍵都回 TRUE。
- 驗證：`keys::tests`（各平台都跑，含 `eten_punct_layout_and_half_punct_rules`、`entered_and_passive_prediction_rows_do_not_claim_page_keys`、`ascii_mode_composing_translates_shifted_printable_ascii_and_preserves_modifiers`、`on_test_key_down_refuses_capslock_even_while_composing_or_window_open` 與 `passthrough_ascii_maps_us_physical_keys_and_rejects_non_printable_or_system_mods`）及 `tip::tests::passthrough_commit_char_inserts_only_on_composing_rule21_printable_ascii`；常駐程序 crate 的 `window_keys_match_the_core`（雙按鍵習慣 × 雙鍵盤排列）與 `may_eat_matches_the_core_in_both_schemes` 對真的核心逐組合核對 `(scheme ∈ {0, 1}) × (layout ∈ {0, 1}) × (punct_layout ∈ {0, 1}) × (half_punct_mask ∈ {0, 0x006099FF, 0x07FFFFFF})` 以及 `(scheme ∈ {0, 1}) × (layout ∈ {0, 1}) × (english ∈ {false, true}) × (abbreviation ∈ {false, true})`，乘上每個虛擬鍵與 Shift、Ctrl、Caps Lock 的每種組合（Alt、Win 不送）。組字區空：雙向，0 漏吃、0 誤吃，並明確斷言倚天 S0 的 `5`/`6` 回 FALSE；所有狀態下明確斷言 `MOD_CAPS` 一律回 FALSE 且核心不收；有未完成音節、組字中與窗開著：核對「核心處理的鍵 `may_eat` 都回 TRUE」，且任何 `may_eat == true` 而核心回 `!handled && preedit.is_empty() && selected < 0` 的可視 ASCII 鍵皆由 `keys::passthrough_ascii` 涵蓋。

### 3.7 `OnKeyDown` 與文件的改動

1. 把鍵換成 `ShanjieKey`（§3.6）；換不出來、或前面任何直通條件成立：`pfEaten = FALSE`，不呼叫核心。
2. 用 `RequestEditSession(TF_ES_SYNC | TF_ES_READWRITE)` 開 edit session。**在 edit session 裡**依序：送 `Key` 給常駐程序、等 `Out`（§5.4）→ 照輸出改文件。同步請求被拒時不送、`pfEaten = FALSE`、引擎狀態不變。沒拿到能用的回應時照 §5.6。
3. 照輸出改文件，順序固定（`doc::apply`）：
   - `commit` 非空：有開著的組字就用它取代組字範圍（先清底線屬性）、游標移到其後、結束組字；沒有組字就插在選取處（`InsertTextAtSelection`）。
   - `preedit` 非空：沒有組字就在選取處開始組字（`InsertTextAtSelection(TF_IAS_QUERYONLY)` 取範圍再 `StartComposition`）；把組字範圍的文字設成 `preedit`、套上底線屬性（`GUID_PROP_ATTRIBUTE` 的值為顯示屬性 atom，`VT_I4`）、選取（游標）設在 `cursor_utf16`（核心與 TSF range 都以 UTF-16 單位計）。
   - `preedit` 為空且仍有開著的組字（例如組字中 Backspace 刪光、Esc 清空）：先清底線屬性，把組字範圍設成空字串，再結束組字；不先清空的話，結束組字會把範圍裡的文字留在文件裡。
4. `handled = 1`：`pfEaten = TRUE`。`handled = 0`：先做完第 3 步（`doc::apply` 插入 `commit` 並結束組字）後，若送鍵前處於組字／開窗狀態（`composing_before = composing || sel_open`，且 `!out.core_error && !out.handled && out.preedit.is_empty() && out.candidate_selected < 0`，如規則 21）且 `keys::passthrough_ascii(vk, mods)` 回傳可視 ASCII 字元 `ch`（`tip::passthrough_commit_char`），由 TIP 接手補插該字元：若 `spacing_on && last_char_kind == Han` 且 `cjk_spacing::strict_ascii_alnum` 命中則呼叫 `doc::insert_spaced_ascii`（受隱私閘門節制並更新 `last_char_kind`），否則呼叫 `doc::insert_plain_ascii`（以 `InsertTextAtSelection` 插入單一 UTF-16 碼元並移至其後）並設 `last_char_kind = cjk_spacing::passthrough_next_kind(vk, mods)`；補插成功時設 `pfEaten = TRUE`（使 Win10／IMM32／CUAS 宿主不致因 `VK_PROCESSKEY` 吞字，同時防止 Win11 TSF 原生記事本重複出字），失敗時保持 `pfEaten = FALSE` 並將 `last_char_kind` 重設為 `Unknown`。其餘 `handled = 0`（組字區原為空，或 Enter／Tab／Esc／方向鍵／Ctrl 組合等非可視字元）維持 `pfEaten = FALSE` 與 `last_char_kind = passthrough_next_kind(vk, mods)`，把按鍵交給 App（「先送出組字再把按鍵交給 App」）。核心回非 0（`Out` 的 `core_error`）：當成 `handled = 0`、不改文件。
5. 輸出帶可見清單（一般候選窗 `candidate_selected >= 0`、或通過密碼／PIN 與 `BrowserFirstSyllable` 檢查的被動預測列）時，edit session 裡依 `candlayout::anchor_span`（被動預測列與已進入之直排預測列 `candidate_selected < 0 || candidate_vertical == 2` 直接取游標所在字元：`cursor_utf16 < preedit.len()` 取 `cursor_utf16` 處首個 Unicode scalar、`cursor_utf16 == preedit.len()` 且非空時取游標前最後一個 Unicode scalar，不切破 UTF-16 代理對，不再退回詞段開頭；一般候選窗 `candidate_selected >= 0 && candidate_vertical != 2` 優先取 `active_span_utf16_*` 起點首個 Unicode scalar——在 `key_scheme == 1` 下依 §4.6 起點即為游標／末字位置，與預測列無縫重合——依序回退 `english_run_utf16_*` 首個 scalar 與上述游標字元規則）透過 `doc::sub_range` 切出子範圍並用 `ITfContextView::GetTextExt` 讀錨點矩形（若無有效子範圍、失敗或回傳 `bottom <= top` 退化矩形則回退整段組字範圍 `GetTextExt`）、用 `GetWnd` 取視窗，連同 `Out` 的候選字與模式複製出來（`cand::capture`）；沒有候選或預測列但有開放中的行內英文段（`candidates.is_empty() && english_run_utf16_len > 0` 且通過 `blocks_hint()` 閘門，即排除 `PASSWORD_OR_PIN`、`ES_PASSWORD` 與 `FAIL_CLOSED`，同時對 `RichEditNonPassword` 放行初始 `GetValue` `E_FAIL`）時，複製單行提示「空白：英文斷開」（`cand::capture_hint`）；窗本身在 edit session **之後**才建、畫、顯示、移動或隱藏（§3.15）。TIP 實例分別更新 `page_keys_open`（`candidate_vertical == 1 && candidate_selected >= 0`）與 `sel_open`（`candidate_selected >= 0`，英文段斷開提示不設 `sel_open`），並以統一的 `Presentation<PopupShow>` 依三路規則立即顯示（候選／預測列或斷開提示）、立即隱藏、或保留畫面上的被動預測列進入 100 ms 慣性等待（`waiting = true`，拒絕滑鼠點選；英文段斷開提示存在時不被 `RowAction::Hide`／`KeepWaitingOrHide` 或空預測快照覆蓋）。滑鼠點選預測列格子時經同一條同步 edit session 流程送 `T_PICK`（`client::pick`，失敗不重試）並套用回傳 `Out`。`CjkSpacing` 開啟時（非 10 個 `PASSWORD_MANAGERS`、非排除程式，且 `privacy_gate::sample_context` 的 `blocks_cjk_spacing()`／`!allow_learning` 為假，即排除 `PASSWORD_OR_PIN`、`PRIVATE_ONLY`、`ES_PASSWORD` 與 `FAIL_CLOSED`，fail-closed），`doc::apply` 與 `doc::insert_spaced_ascii` 僅依記憶體狀態 `LastCharKind`（絕不呼叫 TSF `GetText`）在跨 `Han <-> Ascii` 邊界（含送出字串內部邊界與前導邊界）插入半形空白並更新記錄；受阻或無法讀取組字範圍時絕不補空白並一律重設為 `Unknown`；導航／編輯鍵、焦點切換、`Deactivate`、`OnCompositionTerminated` 與 `took_over` 亦立即重設為 `Unknown`。
6. 常駐程序在同一個呼叫裡複製完要用的欄位就 `shanjie_output_free`。
7. 文件改動失敗：結束手上的組字（每一條錯誤路徑都先結束取出的組字，§5.7）、送 `Release`（雙方都丟掉，避免文件與引擎狀態不一致）；edit session 的工作沒做完（例如 panic）同樣清掉。
8. 如果這個實例留著組字、但回應說擁有者換過（`took_over`）：先結束那個組字（同一 context 在目前的 edit session 內結束；不同 context 則排進非同步 edit session），再處理這個鍵。引擎狀態已經丟掉的組字不能沿用，否則會把使用者看得到的字換成新的 `preedit`。
- 驗證：§3.13。

### 3.8 結束組字

- **一律先拿掉底線屬性**：每一條會結束組字的路（`commit`、Backspace／Esc 刪光、`OnSetFocus`、`OnKillThreadFocus`、`Deactivate`）都在同一個 edit session 裡先清掉組字範圍的 `GUID_PROP_ATTRIBUTE`，再 `EndComposition`。不清的話，處理 TSF 的宿主可能照樣在送出的字下面畫虛線。
- `OnCompositionTerminated`（App 自己結束組字）：傳進來的組字是這個實例的組字（比原始指標）時，文字已照顯示留在文件裡，只清掉底線屬性、並送 `Release`（常駐程序只在擁有者相符時 reset）。
- `OnSetFocus` 換文件、`OnKillThreadFocus`、`Deactivate`：每個實例**自己**結束自己開的組字（用非同步寫入的 edit session：`TF_ES_ASYNCDONTCARE | TF_ES_READWRITE`，能立刻跑就立刻跑，否則排隊），顯示的文字留在文件裡（等於送出畫面上的字），並送 `Release`（擁有者相符時常駐程序 `reset(mode 1)`）。不論這個實例還是不是擁有者都要結束自己的組字。
- 失焦時是送出或取消，微軟注音沒有量到；目前行為是送出畫面上的字。

### 3.9 COM 邊界

- 每個 COM 方法的本體都包在同一個包裝裡（`guard`）：`Dll*` 匯出函式、`IClassFactory` 的方法、`DoEditSession`、各 sink。
- 包裝做三件事：進入時用 `Once` 裝上不印 payload 的 panic hook（`DllMain` 不做事，所以不能靠它裝；同 `core/src/ffi.rs` 的 `quiet_panics`）；`catch_unwind`；panic 時回 `E_FAIL`（按鍵方法則 `pfEaten = FALSE`、不回錯誤碼），接住 panic 之後送 `Reset` 給常駐程序、關連線，並丟掉手上的組字物件。
- 失敗一律只回不帶訊息的 HRESULT（`Error::from_hresult`），不用帶訊息字串的 `windows::core::Error`：帶訊息的錯誤會掛進 `IErrorInfo` 或交給偵錯器。
- `Drop` 在 windows-core 產生的 `Release` 裡執行，不在包裝裡，從那裡 panic 出去會讓宿主 abort，所以 `Drop` 只釋放資源、不做會失敗的事。
- 核心在 `panic = "abort"` 的設定下建置會失敗，所以這個 DLL 一直是 unwind 的 panic 策略。

### 3.10 顯示：組字底線與介面層級

- 組字底線與目前詞段標示使用 TSF 原生顯示屬性（`ITfDisplayAttributeProvider`、`IEnumTfDisplayAttributeInfo`、`ITfDisplayAttributeInfo`），提供兩組屬性：
  - `DISPLAY_ATTR_COMPOSING`（`IDS.display_attr`）：`lsStyle = TF_LS_DASH`（虛線）、顏色皆 `TF_CT_NONE`、`bAttr = TF_ATTR_INPUT`，套於整段組字，與微軟注音量測一致（§4.4）。
  - `DISPLAY_ATTR_ACTIVE`（`IDS.display_attr_active`）：`lsStyle = TF_LS_SOLID`、系統選取反白色彩（`TF_CT_SYSCOLOR`：`COLOR_HIGHLIGHTTEXT`／`COLOR_HIGHLIGHT`）、`bAttr = TF_ATTR_TARGET_CONVERTED`，套於有效 `[start .. start + len)` 子範圍（`english_run_utf16_*` 或 `active_span_utf16_*`），對齊 §4.4 目前詞段藍底標示；組字結束時清掉整段組字的 `GUID_PROP_ATTRIBUTE`。
- 組字顯示屬性與 UILess 介面（`ITfCandidateListUIElement`）屬於「系統原生元件」這一級；輸入法清單裡的名稱與切換方式都是系統的。
- 自繪候選窗屬於「自己做、外觀與行為接近原生」這一級（§3.15）：UILess 宿主自行繪製候選清單時回 `pbShow = FALSE` 由宿主接手，一般 Win32 App 或 fallback 時由 DLL 以 Win32 layered popup 加 Direct2D／DirectWrite 在同程序內繪製。

### 3.11 計時檔（量測用）

- 只在開了 cargo feature `timing` 的建置裡有（CI 兩種都建）。每行三欄 `<事件代碼>\t<開始>\t<結束>\n`，**只有數字、tab、換行**；開始與結束是同一個時鐘（`QueryPerformanceCounter` 換成微秒）。格式函式 `format_line` 永遠編譯，檔案只在 `timing` 下存在。
- 事件代碼：1 `ActivateEx`；2 引擎載入（只有常駐程序寫：`new_packs` 之前到 §3.4 最後一個呼叫回來）；3 每個送進常駐程序的按鍵（DLL：進入 `OnKeyDown` 到 edit session 改完文件、**候選窗更新完**、回傳之前（顯示、移動、重畫或隱藏都回來之後；沒有候選窗變化時照舊）；常駐程序：收到到送回）。60–65、69–81 見 §5.8；66–68 見 §3.15。
- 診斷事件（兩欄都是當下時間，除非另註）：40 `OnTestKeyDown` 回 TRUE（兩欄為 OS 執行緒 ID）；41–44 `OnTestKeyDown` 回 FALSE 的原因（實例未啟用、客戶端被擋住、鍵盤隔間關著、context 停用或為空）；45 `OnKeyDown` 的同步 edit session 沒拿到（兩欄為 HRESULT）；47 `ActivateEx` 註冊 sink 失敗；48 `ActivateEx` 在安全模式；49 `ActivateEx` 進來的執行緒（兩欄為執行緒 ID）；50 進入 `OnKeyDown`（兩欄為執行緒 ID）；51–55 `OnKeyDown` 在送出之前就回不吃的原因（實例未啟用、客戶端被擋住、鍵盤隔間關著、context 停用或為空、鍵沒有對應）；56 焦點換過來時鍵盤隔間讀到關、被 TIP 重新打開。都只有數字，不含任何按鍵或文字。
- **只有完整性等級剛好是 Medium 的程序才寫**（程序 token 的 `TokenIntegrityLevel`，RID 0x2000）：High、Low 與 AppContainer 的程序一律不寫。理由：同一個使用者的一般程序改得了該使用者的資料夾（例如把中間的資料夾換成 junction），提升權限的程序照那條路徑建檔就是跨權限寫檔；限定 Medium 後寫入不跨權限。
- 位置：目前使用者的 `%LOCALAPPDATA%\<計時資料夾>\timing\timing-<pid>.txt`（計時資料夾：開發版身分 `shanjie-dev`、正式版身分 `Shanjie`，§6.1；MSI 裝的建置不帶 `timing`，不會建它），資料夾路徑用 `SHGetKnownFolderPath(FOLDERID_LocalAppData, KF_FLAG_NO_PACKAGE_REDIRECTION)` 取，不讀環境變數。封裝的宿主（例如 MSIX 封裝的記事本）寫 AppData 可能被檔案系統虛擬化而導到 `%LOCALAPPDATA%\Packages\<套件>\LocalCache\Local\<計時資料夾>\timing\`，讀取時兩個位置都要看。
- 資料夾由驅動腳本事先建立，TIP 不建；開檔用 `CREATE_NEW`（不開已存在的檔）。資料夾不存在、檔案已存在、開不了或程序不是 Medium 時，這個程序就不寫計時，`ActivateEx` 照常成功，不顯示、不記錄任何錯誤。
- DLL 的檔案在第一次 `ActivateEx` 時開、常駐程序的在啟動時開（每個程序一次），每行寫完就 flush；DLL 寫入用 `try_lock`，鎖忙時那一行直接略過，常駐程序等鎖（§5.8）；寫入失敗則關閉該程序的計時。
- 驗證：`timing::tests::a_line_has_three_numeric_columns`；VM 裡讀回每個計時檔，內容只有 `[0-9\t\n]`、每行三欄、事件代碼只有上面列出的、每行開始 ≤ 結束（事件 70、71、72、76、77、79、80、81 的兩欄不是時間，不套這一條）。

### 3.12 R2（隱私）

組字、送出的文字、候選、按鍵都不寫進任何 log、檔案、`OutputDebugString`、視窗標題或錯誤訊息；唯一的輸出是 §3.11 的計時檔，裡面只有數字。`Key` 含有打出的字元，所以不實作 `Debug`。panic 訊息可能夾帶打字內容，所以 panic hook 什麼都不印（§3.9）。

### 3.13 驗證方式

CI（`windows` job 最後幾步，§5.10）：

- `shanjie-tip` 與 `shanjie-host` 各建帶與不帶 `timing` 兩種，核對匯入與匯出；
- `cargo test --release --locked -p shanjie-win-proto -p shanjie-tip -p shanjie-host`：DLL 的單元測試只測純函式（鍵碼對應表、`OnTestKeyDown` 判斷、計時行格式、問重排的規則 `poll`）、模擬等級，與對測試 pipe 的「問」（逾時、讀到一半、遲到的回應）；常駐程序的測試對真的伺服器與引擎（§5.11 第 10、12 點）；COM 與 TSF 不在 CI 裡起，靠 VM 實測。
- R2 行為測試（`r2_tests`，DLL 與常駐程序各一份，子程序的寫法同 `core/src/ffi.rs` 的子程序測試）：
  - `r2_panic_marker_never_reaches_stdout_or_stderr`：子程序什麼都不先裝，直接呼叫正式的包裝（`guard::com`），在裡面 panic（訊息帶標記字串）。斷言包裝回 `E_FAIL`（panic 沒穿出去）、`GetErrorInfo` 回 `S_FALSE`（沒有掛上錯誤物件）、子程序的 stdout 與 stderr 都找不到標記；正向對照：另一個子程序用預設 hook、不經包裝 panic，標記必須出現在 stderr。
  - `r2_panic_marker_never_reaches_the_debug_output`：父程序以 `DEBUG_ONLY_THIS_PROCESS` 開子程序，收 `OUTPUT_DEBUG_STRING_EVENT`，斷言沒有標記；子程序先送一個 `R2CHILDRAN` 證明真的跑了；正向對照的子程序自己 `OutputDebugStringW(標記)`，父程序必須收到（UTF-8 與 UTF-16LE 兩種都找）。
  - `r2_candidate_text_never_reaches_stdout_stderr_or_the_debug_output`：子程序真的畫一次候選窗（標記字串當候選字），先斷言窗存在、可見、標題長度 0、`hide` 之後不可見；父程序在 stdout、stderr 與偵錯輸出（兩種編碼）裡都找不到標記。
- macOS 與 Linux 上 `shanjie-tip` 只有純函式模組與輔助（`appinfo`、`candlayout`、`cjk_spacing`、`keys`、`langbar`、`leftctx`、`poll`、`privacy_gate`、`timing` 行格式、`tip` 設定啟動旗標與 `passthrough_commit_char`、`cand::candidate_digit_label`／`visible_bounds`／`is_password_scope_id`、`client::sanitize_mismatched_out`／`sanitize_mismatched_config`／`token_may_menu_action`，單元測試照跑）；`shanjie-host` 是空的 bin，照樣編得過，它的測試執行檔另外編進引擎模組（`engine`、`rerank`，沒有 Windows 的程式），所以語意校正在常駐程序的測試（`rerank_tests`，對真的核心與模型）在 Linux 的 `debug` job 也跑（release；本機 macOS 的 `make test-rust` 照跑）。

VM 實測（常駐程序加上的步驟見 §5.11；Hyper-V、zh-TW Windows 11 乾淨檢查點；按鍵從主機送進 VM 主控台、用縮圖截圖、PowerShell Direct 讀狀態；每次跑從同一個檢查點還原）：

- 測試句：取 `eval/dev/user-typing.txt` 第一個「前文空、沒有標點、至少 6 字，且 `shanjie-replay --no-tinylm --learn off --strict` 解對」的列；按鍵由讀音依標準排列換算。
- (a0) 安裝位置：複製到 `C:\Program Files\shanjie-dev\`，核對雜湊與 ACL（§3.3）。(a) `regsvr32 /s`（逾時 60 秒，結束碼 0）、讀登錄、把設定檔加進使用者清單、重開；切到善解後計時檔必須出現事件 1。
- (b) 記事本：打測試句，Enter 之前有底線的組字，Enter 之後文字在記事本裡、沒有底線，讀回與預期逐字相同。(c) 直通：組字區空時 Enter 交給 App（多一個換行）；打 ㄋㄧˇ 再按 Tab，內容結尾是「你\t」（先送出再放行）。(d) 組字中 Backspace、Esc 清空，文件不變。(e) 「執行」對話框（`explorer.exe`）打同一句，逐字相同。(e2) 同一程序的兩個記事本視窗不串字：第一個視窗打 ㄋㄧˇ 不送出，到第二個視窗打 ㄏㄠˇ Enter，第二個視窗只有「好」；回第一個視窗，「你」留在文件裡、沒有底線；再打 ㄏㄠˇ Enter 得到「你好」。
- (g) R2 掃描：計時檔格式（見 §3.11）；計時資料夾只有 `timing-*.txt`；安裝資料夾雜湊不變；`CrashDumps` 與 WER 的 `ReportQueue`、`ReportArchive` 沒有新項目；以 UTF-8 與 UTF-16LE 在 `%TEMP%`、計時資料夾與安裝資料夾搜尋測試句，都找不到。(h) 取消註冊後登錄鍵不在、重開後清單沒有善解、記事本照樣能用微軟注音。
- 對照量測（常駐程序之前、核心在 DLL 內同步載入時；延遲是 TIP 裡面花的時間，不含 App 畫字）：記事本與 `explorer.exe` 多佔的私有記憶體各約 300 MB（切到善解前到打完 12 字後：24.7 → 325.3 MB 與 57.7 → 368.9 MB），模型載入 2.0–2.7 秒（即切換的整段），首鍵延遲 0.09–12.5 ms，每鍵延遲中位數 0.06–0.88 ms、p95 3.4–5.5 ms、最大 4.3–12.5 ms；同一台 VM 的微軟注音在記事本打同一句，私有記憶體約 24.4 → 24.3 MB。

### 3.14 已知限制與範圍外

- 按鍵行為由核心的按鍵習慣（`set_key_scheme`，§3.4）決定：預設 1（微軟注音的做法，§4.6 的差異表），可在設定程式（§7）或登錄值 `KeyScheme` 設 0 改回 Mac 版的做法並熱生效。Windows 版刻意不做單按 Shift 切換中英（Windows 本身以 Shift 鍵切換輸入法語言，容易衝突，見 §4.6）；另有以下可開關功能與工作列介面（Ctrl+Space 本身不攔截，交由 Windows TSF 系統快速鍵於實測中直接切換中／英，見 §4.6；Caps Lock 開著時打字母直通，§3.6）：
  - **工作列輸入指示器模式圖示與原生右鍵選單**（`windows/tip/src/langbar.rs`、`PROTO = 6`、`T_MENU_ACTION = 0x0C`）：
    - **模式圖示與對比**：實作 `ITfLangBarItemButton`＋`ITfSource`（`CLSID_SHANJIE`、`GUID_LBI_INPUTMODE`、`TF_LBI_STYLE_SHOWNINTRAY | TF_LBI_STYLE_BTN_BUTTON`、`IDS.profile_name`），以 Direct2D＋DirectWrite 繪製 32-bpp ARGB 預乘圓角方框「解」（中文）／「英」（英文）圖示（依 `GetDpiForMonitor`＋`GetSystemMetricsForDpi(SM_CXSMICON)` 取 16／24／32 px，反符號連結讀取 `SystemUsesLightTheme` 切換深色字 `#1A1A1A`／白色字 `#FFFFFF`，並在 `cand.rs`／`modehint.rs` 收到 `WM_SETTINGCHANGE("ImmersiveColorSet")` 或開啟選單時刷新對比並發送 `OnUpdate(TF_LBI_ICON)`）。`GetIcon` 每次回傳呼叫端所有之 `HICON` 並即時 `DeleteObject` 中間 `HBITMAP`（像素快取僅存位元組、常駐零 GDI handle），`Deactivate` 與 `advise()` 回滾必呼叫 `RemoveItem`、清空 sinks（上限 16、驗 `ITfLangBarItemSink::IID`、絕不核發 `0` 或 `TF_INVALID_COOKIE`）並 `detach()` 解除與 `TextService` 之循環參照（追蹤 `dll::OBJECTS`）；`ACTIVE_LANGBAR` 執行緒局部儲存一旦接觸即設 `langbar::attempted()` 為真，`DllCanUnloadNow` 據此一律回傳 `S_FALSE` 以保護 TLS 析構函式。
    - **左鍵切換**：`OnClick(TF_LBI_CLK_LEFT)` 以 `GetFocus()`（無焦點時退回 `last_focus_dim`）切換該文件 `ascii_dims`、組字中透過 `SYNC_WRITE` 送 `T_SET_ASCII`（遭拒則回滾）、非組字中透過 `SYNC_READ` 顯示 `modehint`（「英」／「注」無焦點提示浮窗，1.0 秒自動隱藏，經 `privacy_gate::blocks_hint()` 與 10 密碼管理器抑制），最後觸發 `OnUpdate(TF_LBI_ICON | TF_LBI_TOOLTIP)`；於 Win32／MSIX／提升權限／AppContainer 皆可用。組字結束仍保留該文件的暫時英數狀態，直到再次以工作列圖示左鍵切回、或文件釋放／停用。
    - **14 項原生右鍵選單**（`OnClick(TF_LBI_CLK_RIGHT)` 與 `InitMenu`／`OnMenuSelect` 共用 `collect_menu_entries`／`build_menu_spec`／`dispatch_menu_cmd`，封閉命令列舉 `MenuCmd::from_id`，僅靜態字串搭配 `{M}.{m}.{p}` 與固定 5 詞包名）：Windows 10／11 工作列對 `GUID_LBI_INPUTMODE`＋`TF_LBI_STYLE_BTN_BUTTON` 之右鍵係透過 `OnClick(TF_LBI_CLK_RIGHT)` 而非 `InitMenu` 派送，故 `OnClick(TF_LBI_CLK_RIGHT)` 以原生 Win32 `CreatePopupMenu`／`InsertMenuItemW`／`TrackPopupMenuEx(TPM_NONOTIFY | TPM_RETURNCMD)`（依 `MonitorFromPoint`＋`GetMonitorInfoW` 夾限至 `rcWork`、具 `menu_open` 防重入守衛及 KB135788 `SetForegroundWindow`／`WM_NULL`，擁有者優先取 `popup_owner_hwnd`→`GetFocus`→`GetActiveWindow`→瞬時隱藏 `STATIC` 視窗並以 RAII 立即銷毀 `HMENU`/`HWND`）顯示完全相同之 `build_menu_spec` 並交由 `dispatch_menu_cmd` 分派；傳統浮動語言列仍保留 `InitMenu`／`OnMenuSelect`。選單項目依序為：(1) 隱私狀態列（密碼／PIN／私密欄顯示「學習已暫停（安全輸入）」、密碼管理器或不明程序顯示「學習已暫停（此 App）」，否則隱藏）；(2)「標準鍵盤」；(3)「倚天鍵盤」；(4)「避免把敏感字詞排在前面」；(5)「即時預測」；(6)「可省略韻母」（`!prediction` 時灰字）；(7)「中英混打（實驗）」（倚天 `layout == 1` 時灰字）；(8)「語意校正」（`!demote_sensitive || rerank_levels_mask == 0` 時灰字）；(9)「已開啟的詞包」唯讀區塊（`loaded_packs_mask != 0` 時加前後分隔線，依序僅列已載入詞包：`動漫與遊戲詞`、`經典台詞`、`資訊與 AI 詞`、`美妝與保養詞`、`迷因與實況用語`）；(10)「這個 App 用聊天設定」（依伺服器每連線 `app_chat_state` 疊加，於受限／AppContainer／低完整性／提升權限／密碼管理器／`shanjie-settings.exe`／`shanjie-host.exe` 或無法驗證 PID 映像名時隱藏，於 `ProfileMode != 0` 時灰字）；(11)「有新版本 {M}.{m}.{p}，按此更新…」（僅 `release-ids && !timing` 且 `UpdateCheckedByVersion == APP_VERSION_STR && UpdateStatus == Available && available > APP_VERSION`，點擊送 `OpenUpdatePage`）；(12)「善解輸入法設定…」；(13)「清除選字記憶…」；(14)「選字記憶無法存檔」（`learning_status_flags & (0x01 | 0x02) != 0` 時顯示灰字，正常隱藏）。
    - **安全邊界（S1–S11）與多權限矩陣**：
      - DLL 零 `Software\Shanjie` 登錄寫入、零 `ShellExecuteW`、零 `comctl32.dll`、零 `winhttp.dll`、零 delay-load（由 `check-msi.ps1` 驗證 DLL 與常駐程序匯入表）。所有設定切換與介面啟動一律經 `T_MENU_ACTION (0x0C)`（40 ms 逾時、0 位元組逾時保留連線且不計入按鍵斷路器）委由常駐程序執行；常駐程序以防 `REG_LINK` 寫入 HKCU（單一 mutex 序列化＋150 ms 節流，連線執行緒絕不碰 `SharedHandle`），並以 `CreateProcessW(bInheritHandles=false, CreateEnvironmentBlock, CREATE_UNICODE_ENVIRONMENT | CREATE_BREAKAWAY_FROM_JOB)`（`ERROR_ACCESS_DENIED` 時退回無 breakaway）啟動 `<host_dir>\shanjie-settings.exe`（固定編譯期參數，2 秒節流）。
      - `TF_TMAE_SECUREMODE` 早退與 `may_register_langbar`（非 Session 0、非服務帳號、`< SYSTEM_RID`、`client::may_connect()`）於任何 `ITfLangBarItemMgr` 查詢與圖示建立前執行；每個 `LangBarButton` COM 方法包 `guard::com`、檢查 `active && !detached`，且在呼叫任何外部 COM／pipe 或進入彈出選單訊息迴圈前釋放所有 `RefCell` 借用。
      - `may_menu_action`（`!app_container && !restricted && integrity >= MEDIUM_RID`）：未授權客戶端送 `T_MENU_ACTION` 時常駐程序靜默斷線（零回應、零副作用），DLL `InitMenu` 與右鍵 `OnClick` 亦預先灰化切換／開啟項。`ToggleThisAppChat` 額外要求 `!elevated && integrity == MEDIUM_RID`，且僅依 OS 驗證之 `GetNamedPipeClientProcessId` → `QueryFullProcessImageNameW`（絕不退回 `Hello.app_id`），守 `APP_PROFILES_MAX = 256` 上限（達上限仍允許刪除）並於切回內建預設時刪除鍵值。
      - `shanjie-settings.exe` 僅接受封閉 CLI 參數（無參數、`--check-update`、`--clear-learning`、`--open-update`；其他參數以 `4` 退出），各有獨立單一實例 mutex：`--clear-learning` 以 ComCtl v6 `TaskDialogIndirect`（預設焦點在「取消」）二次確認後走 W4 線上／加鎖離線清除；`--open-update` 獨立重讀並重驗 HKCU `Update` 子機碼後僅開啟 `updater::download_url_for(ver)`。
      - 多權限行為：標準／MSIX（Medium）完整可用；提升權限（High）左鍵與一般設定／開啟可用、隱藏「這個 App 用聊天設定」；AppContainer／Low／Restricted 左鍵切換可用、右鍵切換與開啟項灰化且伺服器靜默拒絕；Session 0／SYSTEM／服務帳號／`TF_TMAE_SECUREMODE` 完全不註冊工作列項目。
      - 註：Windows 11 25H2 工作列圖示、深淺主題切換、左鍵 `OnClick(TF_LBI_CLK_LEFT)` 與右鍵 `OnClick(TF_LBI_CLK_RIGHT)` 14 項原生選單，以及 Windows 10 22H2 深色工作列圖示與右鍵 14 項原生選單（含即時預測、中英混打、避免把敏感字詞排在前面即時切換與開啟 C++/WinRT WinUI 3 設定視窗），皆已於實機 VM 驗收（Win10 深淺主題切換與左鍵未另行單獨量測）。
  - **中英自動空白**（`CjkSpacing`，預設關，`cjk_spacing.rs`）：完全僅用記憶體 `LastCharKind`（絕不呼叫 TSF `GetText`）補前導與送出內部 `Han <-> Ascii` 空白，以及暫時英數模式中或組字中規則 21 補插時於 `Han` 後接 `A-Za-z0-9`（不含 `Shift+數字`）補空白，排除 19 個終端機與程式碼編輯器執行檔、10 個密碼管理器與 `privacy_gate` 的 `blocks_cjk_spacing()`（`!allow_learning`，涵蓋 `PASSWORD_OR_PIN`、`PRIVATE_ONLY`、`ES_PASSWORD` 與 `FAIL_CLOSED`）。
  - 組字中直通的鍵分兩類處理：(a) `CapsLock` 開著時的鍵（核心規則 1，核心在任何狀態都不處理且保留組字不動）直接在 `OnTestKeyDown` 由 `keys::may_eat` 回 `FALSE` 交給 App（§3.6），故 `CapsLock+A..Z`／`0..9`／OEM／空白在 IMM32／CUAS 宿主也不會變 `VK_PROCESSKEY` 被吞；(b) 組字中核心照規則 21 送出組字再直通（`!handled && preedit.is_empty() && candidate_selected < 0`）的可視 ASCII 鍵（例如不在 `docs/spec/keys-and-composition.md` §8.1 的 `Shift+2..8`、`Shift+-`、`scheme` 0 下 `English=0` 時的 `Shift+A..Z`，以及倚天 `5`／`6`）於 `doc::apply` 後由 TIP 直接補插並回 `pfEaten = TRUE`（§3.7、§5.4），在 Win10 記事本與「執行」對話框等 IMM32／CUAS 宿主不再消失，且 Win11 TSF 原生記事本不會重複出字；僅非可視控制／編輯鍵（如 `Tab`、`Shift+Tab`、`Shift+Enter`、`Ctrl+...`）仍回 `pfEaten = FALSE` 交由 App 處理，在 IMM32 宿主裡仍會被吞掉（已接受的限制）。
- 即時預測列（直排／橫排外觀、100 ms 慣性、滑鼠點選與 `BrowserFirstSyllable`）與完整候選窗（直排 1×9／3×9 展開、橫排 1×9／5×9 展開、底部列、捲動點、滑鼠點選與滾輪翻頁、`ITfCandidateListUIElement` UILess 與目前詞段藍底標示）已啟用；不做完整 UIA 候選節點樹（仍以 `NotifyWinEvent` `EVENT_OBJECT_IME_*` 搭配 `ITfCandidateListUIElement`，§3.15）。
- 語意校正依 §5.5 第 5 點於組字起點傳入最多 64 純量值左文（未取用前文時僅看組字區裡的字），並依 `ProfileMode`／`AppProfiles` 套用聊天或書面情境；開關（`Rerank`）與強度（`RerankLevel` 0..=2，預設 1 標準）可在設定程式熱調整。重排算完之前按 Enter，最多等 100 ms（§5.2），等不到就送出 n-gram 的字。常駐程序的限制與範圍外見 §5.2、§5.12。
- 安裝程式見 §6；沒有簽章，DLL、常駐程序、設定程式與 MSI 都未簽章（建置流程留了簽章步驟的位置，§6.9；自動更新見 §7）。給使用者的建置不能開 `timing`（每個按鍵的時間戳就是打字節奏），要用看得到的方式驗證：feature 開著時多匯出一個符號（`SjMarkTiming`），`check-msi.ps1` 核對 MSI 裡的 DLL 與 exe 沒有它（§6.9），而不是掃原始碼。
- 支援 x64 與 ARM64（ARM64 已在 Windows 11 Arm 23H2 VM 驗過 MSI 安裝、打字、候選窗與解除安裝）；x86（32 位元）不支援；Chrome、Office、遊戲等其他宿主的相容性尚未驗證；CI 裡沒有離螢幕的 TSF 測試宿主。
- 候選窗（§3.15）在測試 VM 沒量到的宿主：小算盤（AppContainer，切不到善解）、以系統管理員身分執行的記事本與密碼欄（量測時宿主沒有跑到前景）；密碼欄不開窗是程式的行為，在 VM 裡沒有核對到。
- 候選窗的其他限制：`GetTextExt` 讀不到錨點與組字矩形時（例如 `TS_E_NOLAYOUT`），候選窗是開著的狀態但不顯示，只能盲選；`core_error` 時 DLL 收起窗，核心那邊的窗可能還開著；DPI 不感知的 App 在 150% 時 `GetTextExt` 的座標可能是虛擬化後的邏輯座標，窗會偏位（沒有換算，沒量到）；候選窗開著時，核心不處理但 `OnTestKeyDown` 回 TRUE 的鍵（例如 Ctrl＋字母）在 IMM32 宿主裡會被吞掉，和組字中相同（§5.4）。
- 有記憶體上限的程序裡配置失敗會直接 abort，crash dump 內會含組字；這是所有輸入法共有的限制。
- 顯示比例切換之後的慢鍵（原因未查明，候選窗之後那一片待查）：測試 VM 的驗收裡，顯示比例從 100% 切到 150% 再切回之後，記事本第一輪重播有 6 個鍵的 DLL 端事件 3 超過 15 ms（最慢 308.6 ms），記事本三輪合計的 p95 是 17.6 ms；接著量的「執行」對話框 p95 是 2.0 ms。準備完就重播的對照量測（這一版與前一版的建置各兩趟、交替）四趟的 p95 都在 2.5 ms 以內、最慢的鍵 9.3 ms，但沒有重做縮放，所以沒有重現，也沒有排除。

### 3.15 候選窗與 UILess（`windows/tip/src/{cand.rs,candlayout.rs,uielem.rs}`）

DLL 在 App 自己的程序裡畫候選窗與即時預測列（Win32 layered popup 加 Direct2D 與 DirectWrite），並透過 `ITfCandidateListUIElement`（`uielem.rs`）支援 UILess 宿主。窗**只顯示**：候選字、選取列、欄數、第一列在全部清單裡的位置、直／橫排模式都是核心在常駐程序裡算好、經 `Out` 與 `PollResult::Snapshot` 送來的（§5.3）；DLL 不挑字、不改順序、不從 `candidates` 送出任何字。鍵盤選字一律把按鍵送給常駐程序；滑鼠點選候選／預測格只經 `T_PICK` 送出索引，翻頁鈕與滾輪一律經 `T_PAGE`（`delta ∈ {-1, 1}`）翻頁（絕不送 `PAGE_UP`/`PAGE_DOWN` 鍵），展開鈕依方向送 `Tab`（直排嚴格限 `key_scheme == 1 && candidate_total > 9`）或 `↓`（橫排），設定齒輪鈕與 `ITfFnConfigure::Show` 共用單一 `launch_settings()`（完整套用權杖白名單與 2 秒節流，資格不符時隱藏）。

- **視窗與安全邊界**：
  - 每條 UI 執行緒最多一個。狀態放 `thread_local!`（`STATE`），用 `HWND` 比對；守 `GWLP_USERDATA == 0`、`cbWndExtra == 0`、零 `SetPropW`，絕不呼叫 `ChangeWindowMessageFilter(Ex)`，不處理帶指標之 `WM_USER`/`WM_APP`。
  - 建立時用 `ITfContextView::GetWnd` 取得 owner（取 `GA_ROOT`），**只有**它屬於目前執行緒（`GetWindowThreadProcessId`）才用；否則用 `GetFocus` 的 root（一樣要屬於目前執行緒），再不行就不設 owner。owner 在 `CreateWindowExW` 的 `hWndParent` 給；owner 換了就銷毀重建。對視窗呼叫 API 前先確認 `IsWindow` 而且屬於這條執行緒；`WM_NCDESTROY` 立即歸零快取並清除狀態。
  - `WS_POPUP`；`WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_LAYERED`；類別名稱 `ShanjieDevCandidate`，不設標題。`WM_MOUSEACTIVATE` 回 `MA_NOACTIVATE`；顯示用 `SetWindowPos(HWND_TOPMOST, SWP_SHOWWINDOW | SWP_NOACTIVATE)`。
  - 視窗程序整段包 `guard::run`；處理 `WM_MOUSEACTIVATE`、`WM_MOUSEMOVE`（啟動 `TrackMouseEvent(TME_LEAVE)` 更新 hover 高亮）、`WM_MOUSELEAVE`（清 hover）、`WM_LBUTTONDOWN`／`WM_LBUTTONUP`（僅在 `shown && !waiting` 且同格 `HitTarget` 配對時觸發一次）、`WM_MOUSEWHEEL`（有號 `i16 -> i32` 飽和累積，單則訊息至多發射 1 次 `T_PAGE`）、`WM_CANCELMODE`／`WM_CAPTURECHANGED`（清按下／hover／滾輪狀態）、`WM_NCDESTROY`、`WM_SETTINGCHANGE`；派發任何回呼或 `launch_settings()` 前必先釋放 `STATE` `RefCell` 借用並加 `Cell<bool>` 重入防護鎖。
  - 視窗類別在第一次建窗時用 `Once` 註冊（DLL 自己的 `HINSTANCE`、不用 `CS_GLOBALCLASS`），不取消註冊，也不在 `DllMain` 呼叫 user32（§3.2）；註冊過之後 `DllCanUnloadNow` 一律回 `S_FALSE`。
  - 所有建窗、顯示、`UpdateLayeredWindow` 以及 `ITfUIElementMgr::BeginUIElement`/`UpdateUIElement`/`EndUIElement` 皆在 edit session **之後**且無任何 `RefCell` 借用下進行；`OnCompositionTerminated` 與 `PollSession::give_up` 呼叫 `cand::hide_later()`：同步立即歸零 UILess 與 D2D 快取，並以無 `HWND` 依賴且帶單調遞增世代計數器之 `SetTimer(None, ...)` 排程於 edit session 外恰呼一次 `EndUIElement`（並視需要隱藏 D2D 窗），任何較新 `show`/`show_hint`/`BeginUIElement`/`hide_now`/`destroy` 皆遞增世代並取消舊計時器。
  - 建窗前後用 `SetThreadDpiAwarenessContext` 切到 Per-Monitor V2、再切回原值，RAII 包住，任何路徑（含 panic）都還原。
- **畫法與六種顯示模式**：
  - `ID2D1DCRenderTarget`（`D2D1_RENDER_TARGET_TYPE_SOFTWARE`）畫進 32 bpp DIB（尺寸上限嚴格夾於工作區且 `<= 8192` px），`UpdateLayeredWindow(ULW_ALPHA)` 呈現。所有數字快捷鍵標籤皆經 `candidate_digit_label`（`MAX_VISIBLE_ROWS = 9`）夾限為 `'1'`–`'9'`（超出回 `None`，絕不溢位成 `':'`..`'K'`）；單欄列表亦以 `visible_bounds` 夾限至多 9 列。
  - 六種模式由 `(candidate_vertical, candidate_columns, candidate_selected)` 決定（`candlayout::mode_of`）：
    1. `VerticalCand`（`vertical == 1, columns == 0, selected >= 0`）：直排 1×9 含 28/42 px 底部列與 1/2 px 分隔線（淺 `#EFEBEF`／深 `#393C39`），外框對齊 §4.3（100% 142×323、150% 215×486），底部列有 ▲▼ 翻頁鈕、展開鈕（限 `key_scheme == 1 && total > 9`）、設定齒輪鈕（限權杖合規），多頁時右側畫捲動點。
    2. `VerticalCandExpand`（`vertical == 1, columns == 3, selected >= 0`）：直排 3×9 展開（最多 27 項，100% 306×323、150% 461×486），選取底色僅蓋目前格、目前欄顯示 1–9，底部列翻頁鈕換 ◀▶。
    3. `HorizontalCand`（`vertical == 0, columns == 0, selected >= 0`）：橫排 1×9 單列，含 1–9 編號、選取底色與右側控制列（多頁 ◀▶、展開 ▼、設定齒輪）。
    4. `HorizontalCandExpand`（`vertical == 0, columns == 9, selected >= 0`）：橫排 5×9 展開網格（最多 45 項，目前列顯示 1–9）與底部列（◀▶ 與設定齒輪）及右側捲動點。
    5. `VerticalPred`（`vertical == 2`）：直排預測列（被動首格 `⇥`、已進入 1–9）。
    6. `HorizontalPred`（`vertical == 0, selected == -1`）：橫排被動預測列（首格 `⇥`）。
  - **英文段斷開提示（「空白：英文斷開」）**：`candidates.is_empty() && english_run_utf16_len > 0` 且通過統一 `privacy_gate` 的 `blocks_hint()` 閘門（排除 `PASSWORD_OR_PIN`、`ES_PASSWORD`、`FAIL_CLOSED`，同時對 `RichEditNonPassword` 放行初始 `GetValue` `E_FAIL`）時，以單行純文字提示浮窗顯示（經 `Presentation<PopupShow>` 呈現，不改變 `page_keys_open`／`sel_open`），並於顯示時立即取消延遲隱藏計時器、結束任何作用中 `UIElement`（`uielem::end_active()`）與歸零 D2D 互動快取，使滑鼠移動、點擊與滾輪事件在提示列上被忽略；組字結束、打開候選窗或出現預測列時自動隱藏或切換。
  - **中英模式提示浮窗（`modehint.rs`）**：無焦點分層視窗（`WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT`），顯示「英」或「注」，以 `WM_TIMER` 於 1.0 秒後自動隱藏；以統一 `privacy_gate::sample_context(...).blocks_hint()` 與 `appinfo::process_info()` 抑制 `PASSWORD_OR_PIN`、`ES_PASSWORD`、`FAIL_CLOSED` 與 10 個密碼管理器（同時對 `RichEditNonPassword` 放行初始 `GetValue` `E_FAIL`）；`DllCanUnloadNow` 於 `modehint::attempted()` 為真時回傳 `S_FALSE`，`Deactivate` 時銷毀視窗。
- **密碼／PIN 與私密欄位閘門**：
  - 密碼／PIN 欄：context 的 `GUID_PROP_INPUTSCOPE`（經 `privacy_gate::sample_range`／`sample_context` 以 `GetAppProperty` 取樣，§3.5）含 5 個密碼／PIN 碼（`IS_PASSWORD` 31、`IS_NUMERIC_PASSWORD` 63、`IS_NUMERIC_PIN` 64、`IS_ALPHANUMERIC_PIN` 65、`IS_ALPHANUMERIC_PIN_SET` 66），或活動視窗屬於 9 個 Edit／RichEdit 類別且具 `ES_PASSWORD`（`0x0020`）樣式時，停學且同步抑制 D2D 候選窗、預測列、英文段斷開提示、中英模式浮窗與 `ITfUIElementMgr` UILess（`cand::capture`、`cand::capture_hint`、`modehint::capture_from_context` 在按鍵、模式切換、點選、翻頁與輪詢所有路徑皆檢查；組字與按鍵照常）；`FAIL_CLOSED` 取樣錯誤另透過 `blocks_hint()` 同步抑制英文段斷開提示與中英模式浮窗。
  - 私密／帳號欄：輸入範圍含 5 個 `PRIVATE_ONLY` 碼（`IS_EMAIL_USERNAME` 4、`IS_EMAIL_SMTPEMAILADDRESS` 5、`IS_LOGINNAME` 6、`IS_EMAILNAME_OR_ADDRESS` 60、`IS_PRIVATE` 61）時停學、停讀前文並經 `blocks_cjk_spacing()` 略過且重置 `CjkSpacing`（`allow_learning = false`），但照常開候選窗與提示浮窗（`suppress_cand = false`、`fail_closed = false`），讓使用者在瀏覽器私密視窗或帳號欄仍可正常選字；點選候選字（`T_PICK`）、翻頁（`T_PAGE`）與切換英數（`T_SET_ASCII`）由常駐程序 `ctx_allow_learning` 確保不寫入 `learning.tsv`。
- **UILess（`uielem.rs`）**：
  - 僅於通過共享密碼／PIN 與 `ES_PASSWORD` 閘門（`o.show.is_some()`）且 `candidate_selected >= 0` 時觸發（絕不對被動預測列 `candidate_selected == -1` 或英文段斷開提示呼叫 `BeginUIElement`）。
  - 呼叫 `BeginUIElement` 前預填 `bshow = TRUE`、`elem_id = TF_INVALID_UIELEMENTID`；失敗或回無效 ID 時立即歸零快取、退回 DLL D2D 窗且絕不對無效 ID 呼 `Update`/`End`；`bshow == FALSE` 時隱藏 D2D 窗由宿主繪製；每次更新送 `UpdateUIElement`；每條關閉路徑必送一次 `EndUIElement`。
  - `GetDescription` 固定回 `"Shanjie Candidates"`；`GetCount` 回可見頁項數；`GetString` 驗界並以安全 `SysAllocStringLen`（OOM 回 `E_OUTOFMEMORY`）；`GetPageIndex` 驗 `pupagecnt`、支援 `pindex == NULL` 查長度、逐格 `.add(i).write(...)` 寫入至多 5 頁起點；`SetPageIndex` 回 `E_NOTIMPL`。所有 COM 方法皆包 `guard::com_with(..., clear_cache)`。
- **主題與位置**：照 `AppsUseLightTheme` 與 `WM_SETTINGCHANGE` 切換淺／深色；`cand::capture` 透過 `candlayout::anchor_span` 與 `doc::sub_range` 決定錨點字元並以 `GetTextExt` 取錨點矩形（子範圍失敗或 `!candlayout::rect_usable` 時回退整段組字範圍）：
  - **被動預測列與已進入之直排預測列（`candidate_selected < 0 || candidate_vertical == 2`）**：直接取游標所在字元（`cursor_utf16 < preedit.len()` 時取 `cursor_utf16` 處單一 Unicode scalar；`cursor_utf16 == preedit.len()` 且非空時取游標前最後一個 Unicode scalar，不切破 UTF-16 代理對），不再跳回詞段開頭（`active_span_utf16_*`），因此被動預測列左緣始終跟隨游標字元，按 `Tab` 進入直排預測列時亦保持零水平跳動。
  - **一般候選窗（`candidate_selected >= 0 && candidate_vertical != 2`）**：優先取 `active_span_utf16_*` 起點首個 Unicode scalar，依序回退 `english_run_utf16_*` 首個 scalar 與上述游標字元規則；在 `key_scheme == 1` 下 `active_span_utf16_start` 已於開窗時依 §4.6 對齊游標或末字，與預測列對齊點完全重合，按 `↓` 零水平跳動。
  - 再由 `candlayout::place` 飽和計算錨點下方／上方翻轉與螢幕工作區左右往內推（允許超出宿主視窗邊框但夾限於螢幕工作區內）。
- **候選字的保存與歸零（R2）**：`Show`、D2D hover 重畫快取與 UILess `Cache` 皆禁 derive `Debug`，於 `hide`、`hide_later`（同步立即，不等 timer）、`show_hint`、`destroy`、`WM_NCDESTROY`、`Deactivate`、`OnKillThreadFocus`、`OnSetFocus`、`OnCompositionTerminated`、`PollSession::give_up`、`show_inner` 失敗、`Drop` 與 panic 全路徑以 `write_volatile` 逐元覆寫 `0u16` 並釋放；隱藏 D2D 窗時先換上 1×1 透明內容再 `SW_HIDE`。候選字不進任何 log、計時檔、錯誤訊息、視窗標題、視窗屬性、`OutputDebugString` 或 `GetDescription`。
- **計時事件**（DLL，只有 Medium 程序寫，§3.11）：66 一次候選窗更新（開始＝`Out` 到手，結束＝`UpdateLayeredWindow` 回來）；67 程序裡第一個窗的建立（開始＝取得 Direct2D 與 DirectWrite factory 之前，結束＝`CreateWindowExW` 之後；factory 通常已由預熱建好，所以多半不含建 factory 的時間，和預熱加入前的數字不能直接比）；68 每次顯示的位置，連續六行、兩欄相同、各是一個 `i32` 的 `u32` 表示（負的座標用二補數）：錨點矩形的 left、top、right、bottom，然後窗左上角的 x、y（螢幕像素）。只有數字。
- **驗證**：
  - 單元測試：`candlayout::tests`（尺寸、寬度、擺位與極端值，各平台）；`window_keys_match_the_core`（§3.6）；常駐程序 crate 的 `the_window_the_host_sends_is_the_one_the_core_gives`（對直接呼叫核心）、`a_connection_never_gets_the_candidates_of_a_window_it_does_not_own`（兩條連線）、`replay_keys_vertical`（一串鍵，從開窗、↓、數字選、Enter 選到送出，算出的字等於寫定的預期字；預期字由 `print_replay_keys_vertical` 產生）；R2 子程序（§3.13）。
  - 測試 VM（乾淨檢查點）：記事本與「執行」對話框送 `replay_keys_vertical` 那一串鍵，讀回的字逐字相同；開窗位置對（組字前後截圖的範圍框對照事件 68，開再關的差異核對畫面上真的有窗）；開始功能表搜尋框與 Win+S 搜尋看得到窗；開、關、更新前後前景與焦點視窗不變；100%、150%、淺色、深色的外框與顏色；記事本多佔的私有記憶體仍小於 10 MB；DLL 端事件 3 的 p95 小於 16 ms；小算盤與系統管理員的記事本、密碼欄、R2 掃描另記。

## 4. 微軟注音參考（量測）

用途：Windows 版按鍵與介面的對照依據。這些是內建微軟注音的實測行為，不是善解的行為。

### 4.1 量測環境

- Windows 11 25H2 專業版（zh-TW），乾淨的 Hyper-V Gen2 測試 VM，每一輪從同一個檢查點還原；內建的微軟注音，預設版本（沒有切「使用舊版」），VM 上只有這一個輸入法；解析度 1920×1080。
- 按鍵從主機送進 VM 主控台（和實體鍵盤一樣經過輸入法），VM 裡沒有安裝任何工具。
- 截圖來自 Hyper-V 的縮圖介面，是 16 位元 RGB565：顏色只能精確到這個精度，下面的色值是讀值，不是精確的十六進位值。
- 其他確認過的行為：「執行」對話框（Win32 文字框）開起來是英文模式，新開的記事本（Windows 11 新版）是中文模式，亦即中英模式**每個視窗各自記**；單按 Shift 切中英，在組字中按時組字留著、只切到英文；組字中按 ↓ 叫出候選窗。
- 輸入法會學最近選的字：在候選窗選了某字，下次同一個讀音它排第一；預設不顯示聯想詞。所以會選字的格子要每格從檢查點還原再量；照同一個順序量兩輪排除不了這個狀態（2026-11-10 補量因此更正了 S2 Shift+Enter 與 S4 兩格，細節與補量的其他結果在 `docs/windows/ms-zhuyin-ref.md` 最後「補量」）。

### 4.2 按鍵表

記事本，淺色、100%。狀態：S0 組字區空；S1 有未完成音節（ㄋ）；S2 組字中（ㄋㄧˇ＝「你」）；S3 候選窗開著（S2 再按 ↓）。「組字」＝還在輸入法裡、有底線；「送出」＝進了記事本。

| 鍵 | S0 組字區空 | S1 未完成音節 ㄋ | S2 組字中「你」 | S3 候選窗開著 |
|---|---|---|---|---|
| 空白 | 直接送出半形空白 | 不動作 | 在組字裡接一個空白 | 翻到下一頁 |
| Enter | 換行 | 不動作（ㄋ 留著） | 送出「你」 | 選目前那個字、關窗，**仍在組字**（不送出） |
| Shift+Enter | 換行 | 不動作 | 照原樣送出組字，不換行 | 關窗，組字留著 |
| Esc | 不動作 | 清掉 ㄋ | 清掉整段組字 | 關窗，組字留著 |
| Backspace | 不動作 | 清掉 ㄋ | 刪掉「你」（整個音節） | 不動作 |
| Delete | 不動作 | 不動作 | 不動作 | 不動作 |
| Tab | 插入 Tab | 不動作 | 不動作 | 候選窗展開成三欄（全部 25 項，最後一項是注音「ㄋㄧˇ」本身） |
| Shift+Tab | 插入 Tab | 不動作 | 不動作 | 同 Tab，展開 |
| ↑ | 不動作 | 不動作 | 換游標前那個字：第一次換成單字清單的第 3 項、第二次換成第 2 項，第三次開窗（目前的字排第一） | 跳到最後一頁、選最後一項 |
| ↓ | 不動作 | 不動作 | 開候選窗 | 選下一項 |
| ← | 不動作 | 不動作 | 游標移到「你」前面 | 不動作 |
| → | 不動作 | 不動作 | 不動作 | 展開成三欄（同 Tab） |
| Home | 不動作 | 不動作 | 游標移到組字開頭 | 不動作 |
| End | 不動作 | 不動作 | 不動作 | 跳到最後一頁、選最後一項 |
| Page Up | 不動作 | 不動作 | 不動作 | 跳到最後一頁（循環）、選第一項 |
| Page Down | 不動作 | 不動作 | 不動作 | 下一頁 |
| 1 2 5 8 9 | 開新音節（ㄅ ㄉ ㄓ ㄚ ㄞ） | 聲母鍵取代 ㄋ（ㄅ ㄉ ㄓ）；韻母鍵併進音節（ㄋㄚ、ㄋㄞ） | 組字後面開新音節 | 選第 n 個、關窗，仍在組字，選的字排到第一 |
| 3 4 6 7（聲調） | 組字放聲調符號（ˇ ˋ ˊ ˙） | ㄋ＋聲調，整段反藍標示（不成字） | 組字後面接聲調符號 | 選第 3、4、6、7 個（同數字鍵） |
| 單按 Shift | 切英文 | 清掉 ㄋ、切英文 | 切英文，「你」留在組字裡 | 關窗、切英文，組字留著 |
| Shift+A | 送出「A」 | 丟掉 ㄋ、送出「A」 | 組字裡接「A」 | 不動作 |
| `,`（ㄝ） | 組字 ㄝ | 併成 ㄋㄝ | 組字後面接 ㄝ | 不動作 |
| `.`（ㄡ） | 組字 ㄡ | 併成 ㄋㄡ | 組字後面接 ㄡ | 不動作 |
| Shift+, | 送出「<」 | 丟掉 ㄋ、送出「<」 | 組字裡接「<」 | 不動作 |
| Shift+. | 送出「>」 | 丟掉 ㄋ、送出「>」 | 組字裡接「>」 | 不動作 |
| Ctrl+, | 組字放全形「，」（Ctrl+. 是「。」） | 丟掉 ㄋ、組字放「，」 | 組字後面接「，」 | 關窗，組字後面接「，」 |
| Caps Lock | 不動作 | 不動作 | 不動作 | 不動作 |
| Ctrl+Space | 切英文 | 清掉 ㄋ、切英文 | 切英文，組字留著 | 關窗、切英文，組字留著 |
| Win+Space | 不動作（只有一個輸入法） | 不動作 | 不動作 | 不動作 |

Windows 版的按鍵預設照這張表（核心的按鍵習慣 1，`docs/spec/keys-and-composition.md` §4.1.1 的 `m` 規則），並固定啟用直排三欄展開 `set_vertical_expand(1)`（`total > 9` 時 S3 按 `Tab`、`Shift+Tab` 或 `→` 展開成 3×9）與候選窗底部列、捲動點、滑鼠點選（`T_PICK`）、滾輪翻頁（`T_PAGE`）、設定齒輪鈕、UILess（`ITfCandidateListUIElement`）及目前詞段反白底色（§3.15）。習慣 1 下 `S2 ↓` 候選範圍（句首／句中從游標字起頭往右列多字詞與單字、句尾僅列末字、目前顯示項置首、選字後游標移至 `start + l`）與視窗對齊皆已對齊微軟注音，`S2 ↑` 第 3 次亦開啟游標前該字之單字清單；仍與微軟不同或刻意留存差異的項目見 §4.6「不照微軟的列」：詞庫字序與學習來源、刻意不做的單按 Shift 切換、不攔截而交由 Windows TSF 切換中／英的 Ctrl+Space（上表的「單按 Shift」「Ctrl+Space」兩列），以及 `total <= 9` 時 S3 的 `Tab`／`→` 維持未展開吃掉。把登錄值 `KeyScheme` 設成 0 時，Windows 版照核心現行的規則（Mac 版）：直排窗用規則 3v–5p，橫排窗（`CandidateVertical = 0`）用規則 3–8（§4.6 的左右欄對照）。

送出「你」之後（S4）和一般打字相同：空白、Enter、Tab、方向鍵、Home、End 交給記事本；注音鍵、數字鍵、`,` `.` 開新的組字；Shift+A、Shift+, Shift+. 直接送出；Ctrl+, 開組字放標點。

組字區上限：31 個音節都還在組字裡，第 32 個起開始把前段送出，第 35 個起一次送出好幾個字（補量直接讀回已送出的字）。畫面上輸入法用藍底標示目前的詞段。

### 4.3 候選窗外觀

候選窗跟著 Windows 設定裡的 App 模式（`AppsUseLightTheme`），不跟 Windows 模式（`SystemUsesLightTheme`，工作列）、也不跟宿主 App 自己的配色：深色時記事本是深色、「執行」對話框（Win32）仍是淺色，但兩邊的候選窗都是深色；App 模式深色、Windows 模式淺色時候選窗是深色，反過來是淺色（測試 VM，記事本）。直排，每頁 9 列，編號 1–9；選取列左側有一條選取條；右側有捲動點，底部有 ▲▼ 兩個翻頁鈕和兩個圖示。窗出現在插入點正下方，左緣和組字的字對齊；「執行」對話框在螢幕下半部時，候選窗開在組字的**上方**。尺寸（像素）：

| | 100% | 150% |
|---|---|---|
| 候選窗外框 | 142 × 323 | 215 × 486（約 1.5 倍） |
| 邊框 | 1 | 2 |
| 邊框到內容的留白 | 4 | 6 |
| 每列間距 | 32 | 48 |
| 選取列的底色塊 | 高 28（上下各留 2）、寬 132、圓角 | 高 42 |
| 選取條（左側直條） | 寬 3、高 16 | 沒量 |
| 序號／候選字 X 偏移（格內） | 序號 12、候選字 28（間隔約 11） | 沒量 |
| 候選字／序號字級 | 14 px／14 px（漢字實高 12–13 px） | 沒量 |
| 底部列（▲▼、兩個圖示） | 高 28，上方 1 px 分隔線 | 高 42，分隔線 2 |
| 外框圓角 | 約 8 | 沒量 |
| 展開成三欄後的寬 | 約 306（高不變） | 約 461（高不變） |

沒有陰影：邊框外一圈就是底下 App 的顏色（測試 VM 的 24 位元截圖，100% 與 150%、淺色與深色）。

直排每頁 9 列：留白 4＋9 × 32＝292，加分隔線與底部列，正好是外框高 323；150% 同樣的算式。展開（Tab 或 →）：同一個窗往右長成三欄、共 25 項，選取色塊只蓋住第一欄那一格，底部列的翻頁鈕從 ▲▼ 換成 ◀▶。

顏色（24 位元，測試 VM 的截圖，記事本、100%）：

| | 淺色 | 深色 |
|---|---|---|
| 窗底 | #F9F9F9 | #2C2C2C |
| 邊框 | #EAEAEA | #1F1F1F |
| 選取列底色 | #F0F0F0 | #383838 |
| 選取條 | #0067C0 | #4CC2FF |
| 候選字 | #1A1A1A | #FFFFFF |
| 編號 | #5F5F5F（選取列 #5B5B5B） | #CFCFCF（選取列 #D2D2D2） |

都是中性灰。較早的 RGB565 縮圖讀值（下表）因為綠色多一個位元而偏色（淺色偏粉紅、深色偏綠），只留作底部列分隔線的參考：

| | 淺色 | 深色 |
|---|---|---|
| 窗底 | #FFFBFF | #292C29 |
| 邊框 | #EFEBEF | #181C18 |
| 選取列底色 | #F7F3F7 | #393839 |
| 選取條 | #0065C6 | #4AC3FF |
| 候選字 | #181818 | #FFFFFF |
| 編號 | #5A5D5A（選取列 #5A595A） | #CECFCE（選取列 #D6D3D6） |
| 底部列的分隔線 | #EFEBEF | #393C39 |

### 4.4 組字底線

組字底線是虛線：100% 時高 2 px，線段 3 px、間隔 3 px，顏色和字相同（淺色黑、深色白），在字的正下方、中間沒有空隙。組字中目前的詞段另外用藍底標示。

### 4.5 設定頁預設值

微軟注音的設定在「設定 › 時間與語言 › 語言與地區 › 微軟注音」，分五個子頁：一般、按鍵指派、學習、進階、使用資料收集。登錄（`HKCU\Software\Microsoft\IME\15.0\IMETC`）的預設值：

| 登錄值 | 預設 |
|---|---|
| Default Input Mode | 0 |
| Left Shift Usage／Right Shift Usage | 0／1 |
| Enable Fuzzy Input | 0 |
| Prompt Associate Phrase.Phonetic | 1 |
| Fixed Candidate Order.New Phonetic | 0 |
| Enable New Phrase Learning、Enable Personal Regulating、Enable User Defined Phrases | 1 |
| Enable Punctuation Auto Finalize | 0 |
| Enable Intelligent Auto Input Switch | 0 |
| Output Big5 Only | 0 |
| Include Extension A／B Characters、Include HKSCS Characters | 0 |
| Keyboard Layout Setting.New Phonetic | 0x00020010 |

各子頁選項的預設（畫面上的字）：

| 子頁 | 選項 | 預設 |
|---|---|---|
| 一般 | 預設輸入模式 | 中文 |
| 一般 | 選取輸入字元類型 | 繁體中文 |
| 一般 | 使用 Shift + 空格鍵切換字元寬度 | 開啟 |
| 一般 | 用標點符號完成輸入字元 | 關閉 |
| 一般 | 自動將中文模式中的按鍵順序切換為英數字元 | 關閉 |
| 一般 | 選取候選字型大小 | 普通 |
| 一般 | 提示輸入字元的相關片語 | 關閉 |
| 一般 | 根據相近讀音組轉換注音 | 關閉 |
| 一般 | 使用嗶聲來通知輸入錯誤 | 開啟 |
| 一般 | 使用 IME 工具列 | 關閉 |
| 一般 | 使用舊版的微軟注音 | 關閉 |
| 按鍵指派 | 鍵盤配置 | 標準 |
| 按鍵指派 | 使用左側／右側 Shift 鍵 | 切換輸入模式 |
| 學習 | 根據我輸入的字調整第一個候選字 | 開啟 |
| 學習 | 固定候選字視窗中的候選字順序 | 關閉 |
| 學習 | 讓 IME 根據我輸入的字學習造詞 | 開啟 |
| 學習 | 啟用使用者造詞詞典 | 開啟 |
| 進階 | 字元集 | 標準 Unicode（Big5 為另一選項） |
| 進階 | 包含擴充 A、擴充 B、香港增補字符集、更多 CNS11643 字元 | 都不勾 |
| 使用資料收集 | 將資料儲存到檔案、自動將資料傳送給 Microsoft | 關閉（灰的，需到系統的「改進手寫筆跡與鍵入辨識」調整） |

對照：「提示輸入字元的相關片語」預設關閉，所以送出後沒有聯想詞（登錄的 `Prompt Associate Phrase.Phonetic` 是 1，可見它對應的不是這個畫面選項，推論為舊版注音用的值）；「根據我輸入的字調整第一個候選字」預設開、「固定候選字順序」預設關，所以選過的字排到第一；左右 Shift 預設都是切換輸入模式，與單按 Shift 切英文一致。

### 4.6 與善解 Mac 版不同的地方

左欄是上面量到的微軟注音，右欄是善解 Mac 版現行的按鍵規則（按鍵習慣 0，見 `docs/spec/keys-and-composition.md`）。Windows 版的候選窗開成直排（§3.15），按鍵取決於按鍵習慣（`set_key_scheme`，§3.4）：**習慣 0** 照核心的直排規則（`docs/spec/keys-and-composition.md` §4.1、§4.3：1–9 選、↓↑ 移、空白＝下一個、Page Down／Up 移 9 個），也就是下表右欄；**習慣 1**（Windows 的預設，登錄值 `KeyScheme` 沒有值或為 1）照微軟注音的整頁直排（§4.1.1 的 `m` 規則：↑↓ 循環、空白與 Page Down 翻整頁並選那一頁第一項、Page Up 往前翻、End 到最後一頁、Shift+Enter 關窗），也就是下表左欄，只有後面「不照微軟的列」那張表的幾列例外。兩邊相同的格不列（例如 S2 的 Enter、Esc、Backspace，S3 的 Esc、數字鍵，S0 的聲調鍵）。Mac 版的做法可在設定程式（§7）或登錄值 `KeyScheme` 切換並熱生效（§3.4、§5.2）。

| 情境 | 微軟注音 | 善解 Mac 版 |
|---|---|---|
| 候選窗預設 | 直排、每頁 9 個 | 橫排（設定「直排」預設關） |
| 候選窗的底部列（▲▼、兩個圖示）、捲動點、展開成三欄、滑鼠點選 | 有 | Mac 版有自己的橫排、直排、橫排網格展開與滑鼠點選，無微軟式底部列（▲▼、圖示）、捲動點與直排三欄展開（Windows 版兩者皆已實作，見 §3.15） |
| S1 Enter | 不動作，ㄋ 留著 | 送出畫面上的整串，含未完成的符號 |
| S1 Shift＋字母 | 丟掉 ㄋ、送出那個字母（組字區有字則接在組字裡） | 忽略（中英混打關著時）；中英混打開著時開英文段（習慣 1 即使中英混打開著，S1 含數字層僅顯示未完成注音尾段者仍丟掉未完成音節並送出／插入大寫字母；S0 則照常開英文段） |
| S2 空白 | 在組字裡接一個空白 | 開候選窗 |
| S2 Shift+Enter | 照原樣送出組字，不換行 | 送出組字，再把換行交給 App |
| S2 ↑ | 換游標前那個字：第一次換成單字清單的第 3 項、第二次換成第 2 項，第三次開窗（目前的字排第一） | 忽略 |
| S2 ↓（多字組字） | 句首／句中從游標字起頭往右列多字詞與單字、句尾僅列末字；選長度 `l` 後游標移至 `start + l` | 句首從 0 往右、句中與句尾一律從游標往左取最長詞段 `[cursor−l, cursor)`；選後游標不動（習慣 1 規則 `15d` 已對齊微軟，見下表） |
| S2 Shift＋字母 | 字母接進組字 | 送出組字，再把按鍵交給 App（中英混打關著時） |
| S0／S2 單按符號鍵（`[` `]` `\` `'` `=` `` ` ``）與所有 `Shift+<symbol>` | 全部輸出對應半形 ASCII（S0 直通進文件、S1 丟掉 ㄋ 送出、S2 插入半形單位、S3 吃掉留窗）；倚天 `'` `=` 維持注音 | 全形標點（依 Mac 規則 2、`PunctLayout` 與 `HalfPunctMask`；`Shift+2..8` 與 `Shift+-` 在未開對應設定時直通／送出） |
| `Ctrl+<key>`（21 鍵實測） | 僅 6 鍵放全形標點：`Ctrl+,` `，`、`Ctrl+.` `。`、`Ctrl+;` `；`、`Ctrl+'` `、`、`Ctrl+[` `【`、`Ctrl+]` `】`；`Ctrl+\` 與其餘 14 鍵無輸出（直通） | 僅 `Ctrl+\` 放「、」，`Ctrl+,` `Ctrl+.` 等其餘 `Ctrl+<key>` 不處理、直接交給 App |
| 標點候選表（對標點按 `↓`） | 不展開標點候補表（按 `Ctrl+.` `↓` 僅列 `["。"]`，無 `……`／`⋯⋯`／`——`） | 展開 `WINDOWS_PUNCT_TABLE`／`DEFAULT_PUNCT` 替代（`。` 下有 `……`／`⋯⋯`，`、`／`～` 下有 `——`） |
| S3 Backspace | 不動作 | 關候選窗 |
| S3 ↑ | 跳到最後一頁的最後一項（循環） | 上一個；直排在第一個時不動 |
| S3 Tab、→ | 候選窗展開成三欄 | Tab：關窗、送出組字、把 Tab 交給 App；→：下一個 |
| S3 Page Up | 跳到最後一頁（循環） | 直排：往前 9 個，已在最前面時不動；橫排（預設）：核心不處理，走表外鍵路徑 |
| S3 ↓ | 選下一項 | 橫排（預設）：展開成網格；直排：下一個 |
| S3 空白 | 下一頁 | 橫排：下一頁；直排：下一個 |
| S1 空白 | 不動作 | 完成音節 |
| S1 聲調鍵 `3 4 6 7`（`tone > 0`） | ㄋ＋聲調，整段反藍標示（不成字） | 照規則 10 忽略（習慣 1 在中英混打／鍵序回退未收下時顯示 `ㄋˇ` 並整段反白標示，見 `keys-and-composition.md` §4.1.1 規則 10m 與 `shanjie.h`） |
| S1 Shift+Enter | 不動作 | 送出 ㄋ，再把換行交給 App |
| S2 Tab | 不動作 | 送出組字，再把 Tab 交給 App |
| Ctrl+Space | 任何狀態都切英文（S1 清掉 ㄋ、S3 關窗，組字留著） | 不處理，直接交給系統／App（Windows 版亦不攔截，由 Windows TSF 系統快速鍵切換中／英，見下表） |
| 組字區上限 | 31 個音節，第 32 個起把前段送出 | 128 個單位（`MAX_SYLLABLES`），到了送出整段並清空 |

不照微軟的列（Windows 版在習慣 1 下，也包括還沒做的功能）：

| 情境 | 微軟注音 | Windows 版（習慣 1） |
|---|---|---|
| S2 ↓ 開窗範圍、視窗對齊與選後游標 | 句首／句中從游標字起頭往右列多字詞與單字（目前顯示項排第 1）、句尾僅列末字；窗左緣對齊該字；選長度 `l` 後游標移至 `start + l` | **已對齊**（規則 `15d`，`docs/spec/keys-and-composition.md` §4.1.1）：依 `start = cursor`（句首／句中）或 `N - 1`（句尾）往右取連續非標點音節段 `[start, start + avail)`、不夾帶往左算出之被動預測列、目前顯示項排第 1、窗左緣對齊 `start`、選字後游標移至 `start + l`（句尾保留既定 `mixed`／`whole` 中英混合詞行為）；僅候選字與順序來自善解詞庫 |
| S2 ↑ 換字與第三次開窗 | 只換游標前那個字（第 1 次第 3 項、第 2 次第 2 項），第 3 次開該字單字清單（目前字排第 1） | 照規則 `16u`（`docs/spec/keys-and-composition.md` §4.1.1）：換字序號、第 3 次開游標前該字 `[a - 1, a)` 單字清單（不夾帶預測列）且目前字排第 1、選字後游標移至 `a` 皆對齊微軟；換字在核心裡等於改選、學習規則相同（依隱私閘門與權杖權限決定是否寫入學習檔，§2.5、§3.5、§5.5），單字清單的字與順序來自善解詞庫（如 `ㄨㄛˇ` 依善解詞庫順序） |
| S3 Tab、→ | 候選窗展開成三欄 | 已實作（`set_vertical_expand(1)`：`total > 9` 時 `Tab`、`Shift+Tab`、`→` 展開為直排 3×9；`total <= 9` 時吃掉、維持未展開；見 §3.15 與 `docs/spec/keys-and-composition.md` §4.1.1 規則 8m） |
| 單按 Shift | 切中英（各視窗各自記） | 刻意不做（Windows 本身以 Shift 鍵切換輸入法語言，與單按 Shift 切換衝突；中英模式可由工作列圖示左鍵切換並於游標旁顯示「英」／「注」提示，或交由 Windows 自己的 `Ctrl+Space`／`Win+Space`） |
| Ctrl+Space | 切中英（各視窗各自記） | 善解本身不攔截，交由 Windows TSF 系統快速鍵處理（程式碼由 `tip.rs` 依 `GUID_COMPARTMENT_KEYBOARD_OPENCLOSE` 判讀開關狀態）；Win11 25H2 與 Win10 22H2 記事本實測確認維持在善解 CLSID 下按 `Ctrl+Space` 後打 `s u 3` 送出 `su3`，再按一次切回中文（`測試`） |
| 一般候選窗底部列（▲▼／◀▶、圖示）、捲動點、展開成三欄、滑鼠點選與滾輪翻頁 | 有 | 已實作（§3.15：支援直排 1×9／3×9 與橫排 1×9／5×9 展開、底部列 ▲▼／◀▶ 翻頁鈕與滾輪 `T_PAGE`、展開鈕、設定齒輪鈕、右側捲動點與 `T_PICK` 滑鼠點選；僅細部圖示與像素間距依本機 Direct2D 繪製） |
| 單按與 `Shift+`／`Ctrl+` 標點鍵（規則 1m／2m）與標點候選表 | 依 Win11 25H2 實測對齊（21 鍵 `Ctrl+<key>` 與 81 列標點矩陣） | **已對齊**（習慣 1：6 鍵 `Ctrl+<symbol>` 全形、`Ctrl+\` 直通、單按與 `Shift+<symbol>` 半形 ASCII、S3 吃掉留窗、無 `……`／`⋯⋯`／`——` 標點表；`KeyScheme = 0` 可切回 Mac 標點） |

Windows 版標點候選註記（`docs/spec/keys-and-composition.md` §8.3）：Windows 沒有 macOS 的系統標點表，常駐程序於載入與詞包熱重建時主動呼叫 `shanjie_engine_set_punctuation` 安裝內建公開標點表（§3.4，保留 `DEFAULT_PUNCT` 10 列並以 MIT 來源的 `data/lexicon/mcbpmf-data.txt` 補上 `……`、`⋯⋯`、`——`）。該表與 `PunctLayout`／`HalfPunctMask` 皆在切換至 **Mac 按鍵習慣（`KeyScheme = 0`）** 時生效：按 `Shift+.` 打「。」再按 `↓` 可選 `……` 與 `⋯⋯`；按 `\` 或 `Ctrl+\` 打「、」，以及按 Shift+`` ` ``（`Shift+~`）打「～」，再按 `↓` 皆可選 `——`。在 Windows 預設的 **微軟注音習慣（`KeyScheme = 1`）** 下，對齊 Win11 微軟注音實測，不展開標點候選表（`Ctrl+.` + `↓` 僅列 `["。"]`，不會選到 `……` 或 `⋯⋯`）。

## 5. 常駐程序（`windows/host`）

每個使用者的每個登入工作階段一支 64 位元常駐程序 `shanjie-host.exe`（x64 或 ARM64），**只有它**載入模型、只有一個引擎；TSF 文字服務 DLL 是薄客戶端，不相依核心，每按一鍵經 named pipe 同步往返一次。連不上就直通，不退回 DLL 內核心。候選窗由 DLL 在 App 的程序裡畫（§3.15），資料走同一條連線（`Out` 的候選欄位）；常駐程序不主動推送：語意校正的結果由 DLL 來問（`Poll`，§5.3、§5.4）；協定保留的推送型別號碼不用。

### 5.1 程式放哪裡

- 八個 Windows 相關 crate，都是 workspace 成員：
  - `windows/proto`（`shanjie-win-proto`）：線上格式（`PROTO = 6`）、HKCU 設定綱要與驗證（`settings.rs`）、兩種身分的名稱表（`ids.rs`，§6.1）。純 Rust、不分平台、不相依 `windows` crate；CI 在 Linux（`debug`，debug 與 release）與 Windows 編、測，本機 macOS 的 `make test-rust` 也跑。
  - `windows/host`（`shanjie-host`，產出 `shanjie-host.exe`）：pipe 伺服器、引擎、擁有者切換、重排執行緒、HKCU 防 symlink 熱重載（`settings_reg.rs`）、記憶體內診斷緩衝（`diag.rs`）、計時檔。主程式、pipe 伺服器與登錄監視在 `cfg(windows)` 裡，macOS 與 Linux 上是空的 bin；引擎模組（`engine.rs`、`rerank.rs`）與 `diag.rs` 沒有 Windows 專屬程式（除了重排執行緒優先順序與程序映像名查詢），測試執行檔在每個平台都編它。相依 `shanjie_core`（§3.1 的改名寫法，放在 `cfg(windows)`；其他平台只列為測試用的相依）、`shanjie-win-proto`、`windows`／`windows-core` 0.62。只呼叫核心的 C ABI。
  - `windows/tip`：不相依核心，改相依 `shanjie-win-proto`。`client.rs`（連線、伺服器核對、逾時、斷路器、啟動常駐程序、`T_GET_CONFIG` 同步）取代 DLL 內的引擎；`tip.rs` 另實作 `ITfFunctionProvider` + `ITfFnConfigure::Show`；`pipeio.rs`、`token.rs` 與 `timing.rs` 兩端共用，常駐程序與設定程式以 `#[path]` 引入。
  - `windows/settings` + `windows/settings-ui`（`shanjie-settings` Rust `staticlib`+`rlib` 後端與 C++/WinRT WinUI 3 前端，產出 `shanjie-settings.exe` 與模組化自包含 payload，§7）：只相依 `shanjie-win-proto`、`windows`／`windows-core` 0.62；macOS 與 Linux 上只編、測純 Rust 與可攜單元測試。
  - `windows/installer-ca`：安裝程式的自訂動作 DLL，不在這條連線上（§6.8）。
  - `windows/setup-ui`（`shanjie-setup-ui`）：自製原生 Win32 安裝與維護共用函式庫（介面、MSI 外部 UI 驅動、強化內嵌 MSI 提取器，§8）。
  - `windows/maintain`（`shanjie-maintain`，產出 `shanjie-maintain.exe`）：由 MSI 安裝之 Stage-1 維護程式（不含內嵌 MSI，供 ARP 修復／解除安裝，§8）。
  - `windows/setup`（`shanjie-setup`，產出 `bopomola-<版本>-x64-setup.exe` 與 `bopomola-<版本>-arm64-setup.exe`）：Stage-5 自製圖形化安裝程式，於建置期內嵌已簽章 MSI 與 SHA-256（§8）。
- DLL、常駐程序、設定程式、資料都在同一個安裝資料夾（開發版身分 `C:\Program Files\shanjie-dev\`、正式版身分 `C:\Program Files\Shanjie\`，§3.3、§6.2）；常駐程序與設定程式從自己的 `GetModuleFileNameW` 推資料夾，資料在常駐程序旁的 `data\`。
- 支援 x64 與 ARM64（不支援 32 位元 x86／WOW64）。

### 5.2 程序模型

- pipe 名稱 `\\.\pipe\<前綴><使用者 SID>-<工作階段 ID>`，前綴開發版身分是 `shanjie-dev-`、正式版身分是 `shanjie-`（§6.1）。名稱不帶協定版本：版本不同的兩端要碰得到彼此，才會走到 `Refuse { 1 }`。提升權限的 App 也連這一支（§5.5 第 5 點）。
- **實例**：啟動時一次建好全部 N＝64 個實例（`nMaxInstances = N`，第一個帶 `FILE_FLAG_FIRST_PIPE_INSTANCE`），之後以 `DisconnectNamedPipe`、`ConnectNamedPipe` 重複使用、永遠不關。第一個實例建不起來（已經有一支在跑）就結束。實例數已滿，誰都加不了實例，與 DACL 無關。不另外用具名 mutex。VM 驗收讀事件 65（同時連線數的最高值）核對 N。
- **先建 pipe、再載模型**：載入期間收到 `Hello` 或 `Key` 立刻回 `NotReady`，客戶端直通。模型載入失敗、或引擎的鎖 poisoned，常駐程序就結束，讓下一個客戶端啟動新的一支。
- **預熱**：模型載完之後、`install()` 之前，常駐程序用同一個引擎送一串固定的假按鍵（`a u / 6 w u 0 space y l 3 g ; 4`，ㄇㄧㄥˊ ㄊㄧㄢ ㄗㄠˇ ㄕㄤˋ，不按 ↓、不開候選窗、不送出），讓第一個真的按鍵不必面對還沒進記憶體的模型頁面（這是推論，量測見 §5.8 的事件 69）；不論成敗，最後一律 `reset`（模式 1），所以引擎之後沒有組字、沒有前文，學習本來就關；語意校正開著時，假按鍵留下的重排工作在 `reset` 之前取出、直接釋放，不執行。預熱期間 `ready()` 仍是假，客戶端照 `NotReady` 直通。某一鍵被核心拒絕就停止預熱、記事件 70，照常 `install()`，不讓常駐程序起不來；`reset` 本身失敗時，這個引擎不放上線，釋放後重新載入一次（不再預熱），再失敗就照模型載入失敗結束。只有帶 `timing` 的量測版讀環境變數 `SHANJIE_HOST_NO_WARM=1` 來跳過預熱，不帶 `timing` 的建置（含 MSI 裝的）不讀、設定頁也沒有。DLL 啟動常駐程序時環境區塊只有 `SystemRoot`；Run 值與安裝程式完成頁啟動的常駐程序，環境區塊來自啟動它的程序（推論，待驗收：§6.4）；不帶 `timing` 的建置不讀這個變數，所以每一種啟動方式下，使用者環境裡的它都影響不了常駐程序。事件 2 的結束仍是載入完成的時刻（預熱之前），它在 `install()` 之後才寫。
- **HKCU 設定讀取與背景熱重載**（`windows/host/src/settings_reg.rs`、`windows/proto/src/settings.rs`）：
  - 載模型之前以防 symlink 方式讀一次 `HKCU\<這個建置的設定機碼>`（開發版身分 `Software\shanjie-dev`、正式版身分 `Software\Shanjie`，路徑取自名稱表 `ids.rs`，§6.1）。流程使用 `RegOpenCurrentUser` 開啟使用者 hive，再逐層以 `REG_OPTION_OPEN_LINK` 開啟機碼（不跟隨 `REG_LINK`），開啟後查 `SymbolicLinkValue` 確認型別不是 `REG_LINK`；任一層為連結就立即拒絕並退回預設值。所有 `REG_DWORD` 值在 `Settings::from_lookup` 依契約範圍夾限或退回預設值，`AppProfiles` 子機碼上限 256 筆且檔名只接受 ASCII `[A-Za-z0-9._-]`（1..=128）。事件 71、76（§5.8）仍記啟動時讀到的 `KeyScheme` 與 `Rerank` 來源。
  - **監視執行緒**：`install()` 之後啟動背景監視執行緒，獨立持有 `ShanjieShared` handle（`SharedHandle`）。設定機碼存在時，**先**呼叫 `RegNotifyChangeKeyValue(bWatchSubtree = true, REG_NOTIFY_CHANGE_NAME | REG_NOTIFY_CHANGE_LAST_SET)` 掛上事件再讀值（避免漏通知）；機碼不存在時絕不建立機碼，改以非遞迴（`bWatchSubtree = false`, `REG_NOTIFY_CHANGE_NAME`）監視 `HKCU\Software`，待設定機碼出現再切換監視；收到 `ERROR_KEY_DELETED` 時關閉 handle、以預設值熱套用並回到監視 `HKCU\Software`。
  - **防抖、差異與重建**：變更通知做 200 ms 去抖動（debounce）並與上次套用的 `Settings` 及 `Update` 子機碼狀態做差異比對：無實質差異不做任何引擎操作；僅 `Update` 子機碼變更時只更新 `ClientConfig.update_avail` 並遞增 `config_gen`（不重建、不呼叫 setter）；只影響 `DiagLog` 時清緩衝並遞增 `clear_gen`；只影響非重建 setter（`KeyScheme`、`DemoteSensitive`、`Rerank`、`RerankLevel`、`Prediction`、`CandidateVertical`、`FuzzyFlags`、`Tone3Sandhi`、`Abbreviation`、`PunctLayout`、`HalfPunct`/`HalfPunctMask`、`English`、`EnglishReversalGuard`、`EnglishKeyOrder`、`EnglishOverwrite`）、情境設定（`ProfileMode`、`AppProfiles`）或 `ClientConfig` 欄位（如 `BrowserFirstSyllable`、`CjkSpacing`）時在 `SHARED` 鎖內即時更新目前引擎、待換引擎（`pending_eng`）及啟動雜湊覆寫表（供下一次按鍵同步 `set_profile`），於 `Rerank 0 -> 1` 時以 `Once` 懶啟動重排執行緒、於 `Prediction 0 -> 1` 時以 `Once` 懶啟動預測執行緒、`Prediction 1 -> 0` 時清空 `PRED` 槽並清除非重排產生的 `g.snap`（`!s.from_rerank`）；若影響重建項目（`Packs & 0x1F` 或 `Layout`），則套用 500 ms 重建冷卻時間（`REBUILD_COOLDOWN`），在 `SHARED` 鎖外以 `shanjie_engine_new_shared` 重建引擎（固定啟用 `set_pred_async(1)`、`set_vertical_expand(1)`、`set_ascii(0)`、`apply_windows_punctuation_raw` 與最新非重建設定含英文混打四開關、`CandidateVertical`、`Prediction`）：成功時空閒立即切換，組字進行中則暫存於 `pending_eng` 等空閒邊界（`release`、`drop_connection`、組字結束、核心錯誤重設）切換並於換入前重套最新非重建設定且清除舊 `RR`／`PRED` 槽，並僅在 `g.eng` 實際置換時原子同步 `ClientConfig.layout`、`loaded_packs_mask` 與遞增 `config_gen`；被換下的舊引擎一律在 `SHARED` 鎖外釋放；重建失敗（例如詞包檔損毀／無法讀取）時保留原本正常運作的引擎、原五詞包狀態與 `ClientConfig.layout`。遭遇非預期錯誤時休眠 500 ms 退避（不忙等）。
  - **無 UAF 的 `catch_up` 與 `key`**：`catch_up()` 與 `key()` 在 `Enter` 等候重排期間放開 `SHARED` 鎖時，絕不跨鎖保存裸 `*mut ShanjieEngine`；重拿 `SHARED` 鎖後先核對 `owner` 與引擎世代號 `eng_gen` 均未變更，再重新讀取 `g.eng`。
  - **記憶體內診斷緩衝**（`windows/host/src/diag.rs`）：常駐程序內維護兩個固定上限的環形緩衝區（`ASCII_CAP = 200`、`OTHER_CAP = 800`），完全不寫磁碟、不 derive `Debug`。只記錄主機端可驗證的純事件（切換焦點 App 的主機查詢基底檔名、設定熱重載差異、僅於 `DiagLog=1` 時由常駐程序實作的 `T_SET_ASCII` 切換事件 `event=ascii tag=ascii_on`/`ascii_off` — 絕不記 `interrupted`），絕不記錄任何按鍵、組字、候選字、送出文字或 `Hello.app_id`。切換 `DiagLog` 任一方向（1→0 或 0→1）立即清空兩個緩衝區並遞增 `clear_gen`。
  - 信任邊界：寫得進 `HKCU\Software` 的只有同一個使用者的 Medium 以上程序，它們本來就能影響常駐程序（§5.5 第 1、5 點已接受），加上防 `REG_LINK` 檢查，避免透過登錄符號連結導向其他機碼。
- **語意校正（背景重排）**：核心的重排工作介面是 `shanjie_engine_rerank_take`／`shanjie_rerank_run`／`shanjie_engine_rerank_apply`／`shanjie_rerank_free`（`docs/spec/semantic-rerank.md` §6、§7）；常駐程序的做法（`engine.rs`、`rerank.rs`；同一份寫在 `docs/spec/semantic-rerank.md` §8.5）：
  - **取**：每處理完一個 `Key`，仍握著引擎鎖時 `rerank_take`。有工作就放進「排隊」那一格、叫醒重排執行緒；它取代還沒開始的舊工作與已跑完還沒套用的舊工作（核心只在重新解碼時產生工作，所以新工作出現時舊的都已過期），正在跑的那一個只標成不要。沒有新工作時，原有的工作留著（不重新解碼的鍵不讓工作過期）。這一鍵讓組字結束（送出或清空）時，丟掉這個擁有者的工作。
  - **算**：整個常駐程序一條重排執行緒（`THREAD_PRIORITY_NORMAL`），一次只跑一個工作，只呼叫 `rerank_run` 與 `rerank_free`：不碰引擎、不拿引擎鎖。跑完在重排鎖裡核對這個工作還要不要（擁有者沒變，而且它是這個擁有者最新的工作）：要就放進「跑完」那一格，不要就由這條執行緒自己釋放。
  - **套用是拉取**：跑完不主動推送。擁有者的客戶端來問（`Poll`，§5.3、§5.4）時，才在引擎鎖裡 `rerank_apply`：回 0 就把整個組字記成快照、編一個快照號、回給客戶端；回 5（過期、候選窗開著、每段都維持第一名）回「沒有變化」。套用過的工作當場釋放。
  - **快照**：整個常駐程序只有一格，記著擁有者 `(連線 ID, ctx)` 與快照號（`u64`，整個程序單調遞增，從 1 起；0 是客戶端「還沒有」的值），只在引擎鎖裡存與清。客戶端在之後的 `Poll` 帶回這個號碼（表示已寫進文件）才清掉；在那之前每次 `Poll` 都回同一份，不再套用。任何一個 `Key`（它的回應本來就帶完整組字）、任何連線的 `Release`、目前擁有者連線的 `Reset`／斷線、換擁有者，都清掉它（非擁有者的 idle 連線斷線／`Reset` 不影響目前擁有者的未確認快照）。
  - **`Poll` 的擁有者核對**：先用一份不必拿鎖的擁有者副本（只在引擎鎖裡更新）比對 `(連線 ID, ctx)`：不是擁有者就回固定的回應（「沒有變化」、旗標 0），不碰任何鎖、不動工作，內容不含任何組字，除了標頭的 `seq` 之外逐位元組固定。副本說是擁有者才 `try_lock` 引擎鎖：拿不到回「還在跑」，拿到之後用真的擁有者、工作的擁有者與快照的擁有者再核對一次，不符照樣回固定的回應。
  - **旗標**：每個 `Out` 與 `Polled` 帶 `pending`：這個擁有者還有沒套用的工作（排隊中、正在跑、已跑完），或有已套用、客戶端還沒確認的快照。非擁有者拿到的一律是 0。
  - **Enter**（`kind` 3，擁有者送的、候選窗沒開；同 Mac 殼的 `waitForRerank`）：有已跑完還沒套用的工作時不等，直接套用再處理這個 Enter；有排隊中或正在跑的工作時，先放掉引擎鎖，最多等 100 ms（`ENTER_WAIT`）等它跑完，再等鎖（`lock_wait`，不是 `try_lock`：這個鍵已經收下了），確認擁有者沒變才套用，接著處理這個 Enter；等不到就照當下的組字處理。等待期間其他連線照常拿鎖；擁有者在等待期間換了就不套用，這個 Enter 照「別的擁有者送來的鍵」處理（§5.3）。等待算在這一鍵的回應時間裡。
  - **兩把鎖的順序**：引擎鎖（`SHARED`）→ 重排鎖（`RR`）；握著重排鎖時絕不去拿引擎鎖。重排鎖 poisoned 和引擎鎖一樣結束程序（結束碼 6）；重排執行緒起不來或結束了（它不會返回，結束就是 panic）以結束碼 9 結束程序，免得旗標永遠是 1、每個 Enter 白等 100 ms。
  - **工作的釋放**：每個工作恰好釋放一次（`engine::Job` 在 `Drop` 裡 `rerank_free`，一個工作同時只在一個地方：排隊格、重排執行緒手上、跑完格）。正在跑的只由重排執行緒釋放；其餘（沒開始跑的、跑完的，不論套用過沒有）由連線執行緒在重排鎖裡釋放：被新工作取代、換擁有者、`Release`／`Reset`、斷線、組字結束、套用之後。
  - **核心回 4**（`rerank_take` 或 `rerank_apply` 攔下 panic，引擎已自己重設）：擁有者清成沒有，下一個鍵照換擁有者處理（客戶端收到 `took_over`，結束手上的組字、字留著）。
  - 狀態全部是單格（一個排隊、一個在跑、一個跑完、一份快照、一個擁有者副本），不按 `(連線, ctx)` 開表。
- **即時預測背景計算與滑鼠點選**（`windows/host/src/pred.rs`、`engine.rs`、`docs/spec/prediction.md` §12）：
  - **重用狀態機與鎖序**：`pred.rs` 直接重用 `rerank::Slots<PredJob>` 與獨立的 `PRED` 鎖；`Once` 懶啟動一條 `THREAD_PRIORITY_NORMAL` 的 `pred_thread`（失敗或異常結束以 `EXIT_PRED = 10` 離開）。鎖序嚴格遵守 `SHARED -> RR` 與 `SHARED -> PRED`（兩者絕不巢狀，背景執行緒絕不碰 `SHARED`）；每個 `shanjie_engine_pred_take` 取出的 `PredJob` 都在 `Drop` 裡呼叫 `shanjie_pred_free` 恰好一次，並在 `Prediction 1 -> 0`、`ShanjieShared` 重建切換、換擁有者、`Release`、`Reset`、斷線與組字結束時清除。
  - **三處 `pred_take`**：`engine::key`、`engine::pick`（與 `rerank_take` 一起），以及 `engine::poll` 裡 `shanjie_engine_rerank_apply` 回傳 `rc == 0` 之後（仍在 `SHARED` 鎖內），皆呼叫 `shanjie_engine_pred_take` 更新或清掉 `PRED`。
  - **`Poll` 順序與條件**：`engine::poll` 先查 `RR` 再查 `PRED`；任一進行中（或 `shanjie_engine_pred_pending != 0`）即回傳 `Running` 並帶 `pending`、`pred_pending`；`shanjie_engine_pred_apply` 回傳 `rc == 0`（含 0 個候選清空或結束慣性的結果）皆當作 `PollResult::Snapshot` 遞送；回 `SHANJIE_NO_CHANGE`（5）直接忽略而不中止等候；回 `4` 時清除擁有者、`RR` 與 `PRED` 並回空閒。
  - **`T_PICK`（`engine::pick`）**：**絕不**呼叫 `catch_up()`。`g.owner != Some(me)` 時不觸碰引擎或任何槽位，直接回傳 `Out { ran: true, core_error: true, took_over: true, handled: false, .. }`；`g.owner == Some(me)` 時清掉 `g.snap` 並在 `SHARED` 鎖內直接呼叫 `shanjie_engine_pick`：`rc == 0` 更新 `g.window`／`g.composing` 並呼叫 `rerank_take` 與 `pred_take`、`rc == 2` 不重設引擎且回 `core_error: true, handled: false`、`rc == 4` 清除擁有者與 `RR`／`PRED` 並回 `core_error: true`。
- **誰啟動**：DLL 連線得到 `ERROR_FILE_NOT_FOUND`，而且呼叫端同時符合以下全部條件時，才 `CreateProcessW`；`ERROR_PIPE_BUSY` 不啟動、直通。
  - 呼叫端完整性剛好是 Medium、不是 AppContainer、不是提升權限、不是受限權杖、工作階段不是 0、使用者不是 SYSTEM／LocalService／NetworkService、沒有套件身分（`GetCurrentPackageFullName` 回 `APPMODEL_ERROR_NO_PACKAGE`；封裝 App 開的子程序會留在它的套件執行環境裡）。
  - 不等：送出 `CreateProcessW` 就讓這一鍵直通，不在 `OnKeyDown` 或 `ActivateEx` 裡等 pipe 出現。每個程序同時只啟動一次；啟動後 10 秒內不再啟動，期間的鍵直通。啟動 15 秒後、或它啟動的常駐程序已經結束，連線仍是 `ERROR_FILE_NOT_FOUND`，記一次「啟動後仍找不到」（事件 63 原因 5），照退避重試；永久直通只由 `Refuse { 1 }` 觸發。
  - `lpApplicationName` 是 DLL 旁的 `shanjie-host.exe` 的絕對路徑；命令列加引號、只有一個固定旗標 `--resident`，不帶任何從宿主取得的字串；工作目錄是安裝資料夾；環境區塊只有 `SystemRoot`。
  - 只繼承 NUL 的三個標準 handle（`EXTENDED_STARTUPINFO_PRESENT`、`STARTF_USESTDHANDLES`、`PROC_THREAD_ATTRIBUTE_HANDLE_LIST`），啟動後關掉。旗標 `NORMAL_PRIORITY_CLASS | CREATE_NO_WINDOW | DETACHED_PROCESS | CREATE_BREAKAWAY_FROM_JOB | CREATE_UNICODE_ENVIRONMENT`（`setup-ui` 的 `launch_host_if_medium_user` 亦帶 `NORMAL_PRIORITY_CLASS`）；宿主的 Job 不准脫離時不啟動、這一鍵直通。
- **啟動優先權正規化、模型預讀與設定快取（`server.rs`、`engine.rs`）**：
  - **優先權正規化**：常駐程序在 `run()` 初始化計時器後立即呼叫 `normalize_process_priority()`，以 best-effort 設回 `NORMAL_PRIORITY_CLASS`、清除 Win11 EcoQoS（`ProcessPowerThrottling` 設 `ControlMask = PROCESS_POWER_THROTTLING_EXECUTION_SPEED`、`StateMask = 0`）及設定 `ProcessMemoryPriority = MEMORY_PRIORITY_NORMAL`；再回讀實際值寫入事件 `80`（`EV_HOST_PRIO`）與 `diag::set_startup_priority`（Win10 不支援 `GetProcessInformation(ProcessPowerThrottling)` 時記回錯誤碼如 `87`，不失敗退出）。
  - **背景預讀模型**：`install_with_learning` 完成後由 `spawn_prefetch_models` 啟動單一背景執行緒（不阻塞接單），對 8 個隨附二進位檔案（`data\lexicon\lexicon-core.sjlx`、`data\lm\bigram.sjlm`、`data\lm\classes.sjc`、`data\lm\kn.sjkn`、`data\lm\trigram.sjt3`、`data\lm\trigram-chat.sjt3`、`data\lm\tinylm.sjtl`、`data\lm\colloquial.sjlm`）以 `CreateFileMappingW(PAGE_READONLY)`、`MapViewOfFile(FILE_MAP_READ)`、`PrefetchVirtualMemory`、`UnmapViewOfFile` 預暖 Standby 頁快取（best-effort，單檔失敗或超過上限略過）。
  - **設定快取（`CONFIG_CACHE`）**：`engine.rs` 以獨立的 `RwLock<ConfigCache>` 快取 `ClientConfig` 與 `profile_mode`／`app_profiles_hashed`，嚴格遵守鎖序 `SHARED -> CONFIG_CACHE`（持有 `CONFIG_CACHE` 時絕不拿 `SHARED`）。所有會改變設定、`app_profiles` 或 `learning_status_flags` 的路徑在 `SHARED` 鎖內呼叫 `sync_config_cache`（按鍵／選字／ASCII 切離路徑以 `sync_learning_flags_if_changed` 只在旗標實質改變時同步）；連線執行緒的 `Hello -> Welcome` 與 `GetConfig` 改由 `engine::client_config_for` 只拿一次 `CONFIG_CACHE` 讀鎖，不再因慢速 `Key` 阻塞在 `SHARED` 上。
- **安裝程式的兩種啟動**（命令列 `--resident --logon`，見下一條）：登入時由 HKLM 的 Run 值啟動，與安裝程式完成頁的「完成」鈕啟動（§6.4）。這兩種不經過上面 DLL 的條件，由 `--logon` 的檢查（見「自我檢查」）判斷要不要留下。
- **命令列**：視窗子系統（`#![cfg_attr(not(test), windows_subsystem = "windows")]`；Run 值與安裝程式啟動它時不帶 `CREATE_NO_WINDOW`，主控台程式會在使用者桌面開出視窗；它不讀寫標準輸出入）。只認兩種：剛好 `--resident --logon`（`Launch::Logon`）；其他任何命令列，包括 `--resident`、沒有參數、順序相反或多出的參數，都當 `--resident`（`Launch::Resident`），不因多餘的參數結束、不印任何東西。
- **生命週期**：活到登出，沒有連線也不自己結束（載入一次約 2 秒）。沒有看門狗：誰連不上、符合條件，誰啟動。
- **已知限制**：登入時預先啟動由安裝程式的 Run 值做（§6.4）；沒有它的環境（開發版身分、用基本或無介面方式裝而還沒登出再登入），只在有套件身分的 App（例如 Windows 11 的記事本）或 AppContainer 裡打字時不會啟動常駐程序，那些 App 只有英文，要有一個一般的桌面程式（例如「執行」對話框、多數 Win32 App）先打過字。
- **自我檢查**（`main` 一開始）：權杖不是剛好 Medium、提升權限、AppContainer、受限權杖、工作階段 0、SYSTEM 或服務帳號、或有套件身分，就結束。接著 `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)`；**命令列是 `--resident --logon` 時**再問 `ITfInputProcessorProfiles::IsEnabledLanguageProfile`（這個建置的 CLSID、0x0404、這個建置的設定檔 GUID，`server::profile_enabled`；COM 只在這一問期間存在這個執行緒）：回「沒啟用」或任何失敗（含 COM 初始化）就以結束碼 8 結束，不載模型、不建 pipe；只帶 `--resident` 的啟動不做這一步。之後是 `WerAddExcludedApplication`（寫 HKCU；以檔名 `shanjie-host.exe` 登記，開發版與正式版身分共用；失敗就結束：記憶體裡有所有 App 的組字，dump 不能落地），不印 payload 的 panic hook 在這一切之前就裝好了。`--logon` 的意思是「使用者自己把善解從輸入法清單拿掉了就不留」：註冊之後這位使用者的這個值是 1，拿掉之後是 0（測試 VM 量到，§6.3）。

### 5.3 線上格式（`windows/proto`）

- 固定寬度、小端，不用自描述的序列化。每則：`u32 len`、`u16 proto`、`u16 type`、`u64 seq`，後面是型別專屬的內容。字串一律 UTF-16 長度加資料，解碼先驗長度上限再配置記憶體。所有線上型別均不實作 `Debug`（R2）。
- 客戶端 → 常駐程序：
  - `Hello { build_hash, pid, tid, app_id }`（`app_id` 上限 `APP_ID_MAX_UTF16 = 256` UTF-16；`pid`、`tid`、`app_id` 僅供資訊，絕不拿來授權或寫進診斷）；
  - `Key { ctx, ShanjieKey, allow_learning, left_context }`（`allow_learning` 旗標 0／1，由 DLL 隱私閘門 §3.5 取樣並由常駐程序依權杖與修飾鍵閘門覆核；`left_context` 上限 `LEFT_MAX_UTF16 = 256` UTF-16，於組字起點從通過 §5.5 第 5 點權杖與隱私閘門的純 Medium-IL 客戶端帶入最多 64 純量值前文（終端機僅取結尾 ≤ 2 連續漢字），其餘按鍵與受阻情境送空）；
  - `Release { ctx }`、`Reset { ctx }`（DLL 接住 panic 後送出並關連線）；
  - `Poll { ctx, snap }`（固定 16 位元組，解碼不配置記憶體）；
  - `GetConfig`（無 payload，請求最新 `ClientConfig`）；
  - `Pick { ctx, index }`（候選／預測點選，轉進 `engine::pick_with_auth`，先依連線權杖與組字當下 `ctx_allow_learning` 套用 `set_learning_read`／`set_learning` 再呼 `shanjie_engine_pick`，非擁有者或 `rc == 2` 回 `core_error = true, handled = false`；不呼叫 `catch_up()`）；
  - `SetAscii { ctx, on }`（中英模式同步：`engine::set_ascii_with_auth` 檢查擁有者；非擁有者回非破壞性 `Out { ran: true, core_error: true, took_over: true, handled: false }`；擁有者先清空 `g.snap`、丟棄 `RR` 與 `PRED` 槽，並依連線權杖與 `g.ctx_allow_learning` 套用 `set_learning_read`／`set_learning(auth.write && g.ctx_allow_learning)` 後於 `on == true` 且非標準／省韻模式時改呼叫 `shanjie_engine_reset(e, 2)`、否則呼叫 `shanjie_engine_set_ascii`；同時排空 `rerank_take` 與 `pred_take`，核心錯誤或組字結束時清 `set_left_context(NULL)`、`ctx_allow_learning = false`、`set_learning(0)` 並於鎖外切換 `pending_eng`；換手、`release`、斷線、組字清空與 `ShanjieShared` 重建均強制歸 0）；
  - `GetDiag`（無 payload，僅限授權的 `shanjie-settings.exe`，§5.5）；
  - `ClearLearning`（無 payload，僅限授權的非沙箱非受限 Medium 以上客戶端，清空記憶體並刪除學習檔，回 `Cleared { ok }`，§5.5）；
  - `Page { ctx, delta }`（`delta` 僅收 `-1` 或 `+1`，候選翻頁，轉進 `engine::page_with_auth` 依連線權杖與 `ctx_allow_learning` 同步 `set_learning_read`／`set_learning` 後呼叫 `shanjie_engine_page`；非擁有者回 `core_error = true, took_over = true, handled = false`，未開窗時回 `handled = false` 不重設組字，`rc == 2` 回 `core_error = true, handled = false` 且不重設狀態，`rc == 4` 清除擁有者與 `RR`／`PRED`／`ctx_allow_learning` 並於鎖外切換 `pending_eng`）；
  - `MenuAction { action }`（`T_MENU_ACTION = 0x0C`，封閉列舉 `0..=10`、零字串：`SetLayoutStandard`、`SetLayoutEten`、`ToggleDemoteSensitive`、`TogglePrediction`、`ToggleAbbreviation`、`ToggleEnglish`、`ToggleRerank`、`ToggleThisAppChat`、`OpenSettings`、`OpenClearLearning`、`OpenUpdatePage`；未通過 `may_menu_action` 之連線靜默斷線，通過者依伺服器權威前置條件與速率限制執行並一律以同 `seq` 回 `Config(ClientConfig)`，§3.14）。
- 常駐程序 → 客戶端：
  - `Welcome { build_hash, config: ClientConfig }`（`ClientConfig` 為固定寬度零字串結構，含 20 個欄位：`config_gen: u64`、`key_scheme`、`layout`、`punct_layout`、`half_punct_mask`、`english`、`cjk_spacing`、`prediction`、`browser_first_syllable`、`abbreviation`、`candidate_vertical`、`profile_mode`、`diag_log`、`rerank_levels_mask`、`learning_status_flags`、`demote_sensitive`、`rerank`、`loaded_packs_mask`、`app_chat_state`（每連線由伺服器依 OS 驗證之客戶端映像名疊加）、`update_avail: (u16, u16, u16)`，每個欄位與保留位元於解碼時嚴格檢核範圍）；
  - `Refuse { reason }`（1 協定版本不同、2 連線數已滿、3 客戶端核對不過；格式在任何版本都不變）；
  - `NotReady`、`Busy`；
  - `Out { config_gen, ran, core_error, took_over, handled, pending, pred_pending, commit, preedit, cursor_utf16, candidate_selected, candidate_first, candidate_total, candidate_vertical, candidate_columns, english_run_utf16_start, english_run_utf16_len, active_span_utf16_start, active_span_utf16_len, candidates }`（`candidates` 上限 `CAND_MAX = 45` 項以容納橫排 5×9 展開 45 項與直排 3×9 展開 27 項；`pred_pending`、`candidate_vertical ∈ {0, 1, 2}`、`candidate_columns ∈ {0, 3, 9}`（收合一般候選窗／預測列／無候選為 `0`、直排 3×9 展開為 `3`、橫排 5×9 展開為 `9`）、`english_run_utf16_start`／`english_run_utf16_len` 與 `active_span_utf16_start`／`active_span_utf16_len` 皆實線傳遞）；
  - `Polled { config_gen, kind, pending, pred_pending, … }`（`kind` 0「沒有變化」、1「還在跑」、2「快照」附 `snap: u64` 與 `Out`）；
  - `Config(ClientConfig)`（`GetConfig` 與 `MenuAction` 的回應）；
  - `Diag { clear_gen, empty, text }`（`text` 上限 `DIAG_MAX_UTF16 = 16384`，`empty == true` 時 `text` 必為空，文字僅允許 printable ASCII 與 `\n`）；
  - `Cleared { ok }`（`ClearLearning` 的回應）。
  - 型別號碼 `0x86`（`T_PUSHED`）保留不用：兩端都不送，收到一律當格式錯誤。
- `proto` 不同 → `Refuse { 1 }`（`PROTO = 6`：在 PROTO 5 基礎上新增 `T_MENU_ACTION = 0x0C` 與 `ClientConfig` 5 個工作列選單固定欄位；PROTO 5 與 PROTO 6 互通時固定回 `Refuse { 1 }`）；`Welcome.build_hash != proto::BUILD_HASH`（例如升級期間同 `PROTO = 6` 之舊 DLL 連上新常駐程序）時不拒絕連線，改為在 `Link` 標記 `version_mismatch = true`、每條不符連線發出一次符合 R2 的診斷（計時事件 `78` `EV_BUILD_MISMATCH` 與靜態 ASCII `OutputDebugStringA`，不含路徑、文字與建置雜湊），並將 `ClientConfig`（`sanitize_mismatched_config`：固定 `candidate_vertical = true`、`prediction = false`、關閉其餘新介面旗標並清零 `loaded_packs_mask`／`app_chat_state`／`update_avail`，保留 `key_scheme`／`layout`／`config_gen` 維持基本組字）與所有 `Out`／`Snapshot`（`sanitize_mismatched_out`：未開窗（`candidate_selected < 0` 或 `candidates`／`preedit` 為空）時一律清空候選與被動預測列並設為 `candidate_selected = -1`、`candidate_first = 0`、`candidate_total = 0`、`candidate_vertical = 0`、`candidate_columns = 0`；開窗時強制單欄直排 `candidate_vertical = 1`、`candidate_columns = 0`、`candidates.truncate(9)`、`candidate_selected` 夾限於 `0..(candidates.len() as i32)` 並維持 `candidate_first + candidates.len() <= candidate_total`，同時清空 `pred_pending`、`english_run_utf16_*`、`active_span_utf16_*`，確保輸出恆符合 `proto::out_ok`／`proto::snapshot_ok`）降級為安全單欄基本行為。單欄預測列／候選標籤由 `cand::candidate_digit_label(idx)` 嚴格限制於 `'1'`–`'9'`（`idx >= 9` 回傳 `None`，絕不溢位成 `':'`..`'K'`）。`Refuse` 的格式在任何版本都不變（沒有旗標），所以版本不同的兩端讀得懂它。收到 `NotReady` 時客戶端關掉連線，下一鍵再連；收到 `Busy` 時 `Key`／`Pick`／`Page`／`SetAscii` 在同一個 500 ms 期限內保持原連線退避重送，期限內仍 `Busy` 才關掉連線（§5.6）。`Release`、`Reset` 沒有回應。
- **擁有者由常駐程序指定**：`owner = (連線 ID, ctx)`，連線 ID 單調遞增、不重用；客戶端只送自己的 `ctx`（`ITfContext` 的指標值），它只在自己那條連線裡有意義。換擁有者先 `reset(mode 1)`（§3.4 的那一套：一個引擎）；新擁有者的 `Out` 不帶舊擁有者的候選窗（reset 之後窗是關的）。`Release` 要 `(連線, ctx)` 完全相符才 reset；`Reset` 與斷線只看連線，是目前的擁有者才 reset 並清掉擁有者。
- **解析規則**（兩端共用）：
  - 讀到 `len` 之後、配置記憶體之前，先檢查 16 ≤ `len` ≤ 64 KiB，而且等於這則訊息實際的位元組數。
  - 型別依方向用白名單；第一則一定是 `Hello` 而且只有一次，之前收到別的就斷線。
  - 字串長度不得超過剩下的內容與個別上限（`APP_ID_MAX_UTF16`、`LEFT_MAX_UTF16`、`DIAG_MAX_UTF16`），結尾不能有多出來的位元組，旗標只收 0 或 1。
  - 任何一條不符就斷線、不回應。
  - 候選清單在解碼時就拒絕超過 `CAND_MAX`（45）項（不先配置）。
  - 快照裡的 `Out` 客戶端另外核對（`snapshot_ok`）：通過 `out_ok`、`ran` 為真、不是 `core_error`、不是 `took_over`、`commit` 為空、`preedit` 非空、`candidate_selected == -1`（允許 `candidate_selected == -1` 的被動預測列）。
  - 客戶端另外核對（`out_ok`，所有加法先轉 `u64` 防溢位）：`ran` 為真（`client` 同步呼叫另核對 `seq` 等於送出的那一則）；`cursor_utf16`、`english_run_utf16_start + english_run_utf16_len`、`active_span_utf16_start + active_span_utf16_len` 均不大於 `preedit` 長度；`commit`、`preedit` 不含 C0、C1 控制字元與落單代理字元；`candidate_vertical <= 2`、`candidate_columns ∈ {0, 3, 9}`；候選為空時 `candidate_selected == -1`、`candidate_first == 0`、`candidate_total == 0`、`candidate_columns == 0`；候選非空時每項皆須通過 `cand_ok`（非空、≤ `CAND_MAX_UTF16`、無控制／落單代理／U+2028／U+2029／雙向控制字元），若為被動預測列（`candidate_selected == -1`）須滿足 `1 <= len <= 9`、`candidate_first == 0`、`candidate_total == len`、`candidate_columns == 0`、`candidate_vertical ∈ {0, 2}`、`preedit` 非空；若為一般候選窗或已進入預測列（`candidate_selected >= 0`）須滿足 `0 <= candidate_selected < len <= CAND_MAX`、`preedit` 非空、`candidate_first + len <= candidate_total`（收合一般候選窗與已進入預測列之 `candidate_columns` 為 `0`，展開窗為 `3` 或 `9`）。
- 驗證：`shanjie-win-proto` 的單元測試與 fuzz 測試（PROTO 6 每個訊息往返、PROTO 5 ↔ 6 `Refuse { 1 }`、`T_PAGE` 與 `T_MENU_ACTION` 編號區隔與封閉列舉、`T_PUSHED` 拒絕、`ClientConfig` 範圍與保留位元拒絕、`out_ok` 的 `u64` 溢位／被動預測列／空候選 `candidate_columns`／45 與 46 項邊界、`Page` 壞 `delta`、`Diag` 壞字元與超長、`settings.rs` 預設值／夾限／`AppProfiles` 上限與清洗）；CI 在 Linux 與 Windows 跑，本機 macOS 的 `make test-rust` 也跑。

### 5.4 通訊

- **直通在 `OnTestKeyDown` 決定**：斷路器生效、`Refuse { 1 }` 之後的永久直通、`Refuse { 3 }` 的 60 秒冷卻期間一律回 FALSE；帶 `MOD_CAPS`（Caps Lock 開著）的鍵依核心規則 1 在任何狀態（含組字與開窗）皆於 `may_eat` 直接回 FALSE。組字區是空的、照 §3.6 會吃的鍵（含 W3 `english_shadow` 開啟時的 `Shift+A..Z`），`OnTestKeyDown` 先確認這條執行緒有能用的連線：沒有就當場連線（開 pipe、核對伺服器、`Hello`；pipe 不存在時照 §5.2 的條件啟動常駐程序、不等），連不上（含 `NotReady`）就回 FALSE，鍵照原樣交給 App。若文件處於工作列切換之暫時英數模式且組字區空時，一般按鍵不連線、直接回 FALSE（僅 `CjkSpacing` `Han` + `A-Za-z0-9` 觸發由 TIP 吃下補空白並與字元一併插入）。理由：IMM32（CUAS）的宿主（例如「執行」對話框與 Win10 傳統 Win32 `Edit` 記事本）裡，`OnTestKeyDown` 回 TRUE 的鍵會變成 `VK_PROCESSKEY`，`OnKeyDown` 再放行也收不回原本的字元，鍵就消失了（VM 實測：常駐程序還沒起來時在「執行」對話框送的鍵沒有出現）。相對地，組字／開窗中 `OnTestKeyDown` 既已回 TRUE，若 `OnKeyDown` 遇到規則 21 送出／清除組字並回 `handled = false`（`!out.core_error && out.preedit.is_empty() && out.candidate_selected < 0`）且 `keys::passthrough_ascii` 為可視 ASCII 鍵，TIP 會在 `doc::apply` 之後直接補插該字元（配合 `CjkSpacing` 時走 `doc::insert_spaced_ascii`，否則走 `doc::insert_plain_ascii`）並回 `pfEaten = TRUE`（§3.7），使 Win10／IMM32／CUAS 不致吞字、且 Win11 TSF 原生記事本不會重複出字。explorer 會先呼叫 `OnTestKeyDown`，所以啟動也從這裡發生。組字區空時核心一定會直通的鍵（空白鍵、關閉混打時的 Shift＋英文字母、Caps Lock 開著時的鍵）在 §3.6 就回 FALSE。留著的舊連線在 `OnTestKeyDown` 先以零位元組的 `PeekNamedPipe` 核對（不等待），常駐程序已經結束就丟掉重連。剩下的已知限制：`OnTestKeyDown` 之後才知道的失敗（`OnKeyDown` 收到 `Busy`、讀取逾時、常駐程序剛好在兩次呼叫之間結束）以及組字中規則 1／21 放行的非可視鍵（`Tab`、`Shift+Tab`、`Shift+Enter`、`Ctrl+...` 等）在 IMM32 宿主裡仍會讓那一鍵消失。
- **第一個鍵才連線**（不在 `ActivateEx` 連）；一個 TIP 實例最多一條連線。組字區是空的而且閒置 60 秒，客戶端自己關連線（UI 執行緒上 15 秒一次的 `SetTimer`）。連線曾經存在後 `DllCanUnloadNow` 一律回 `S_FALSE`。
- 常駐程序每條連線一條執行緒，本體包 `catch_unwind`。引擎一把鎖：`Key`／`Pick`／`Page`／`SetAscii` 一律 `try_lock`，拿不到就立刻回 `Busy`（客戶端在同一個 500 ms 期限內保持原連線退避重送，期限屆滿仍 `Busy` 才依 §5.6 處理）；`Release`、`Reset` 與斷線清理等鎖（沒有人在等它們的回應，跳過會留下錯的擁有者、讓已經送出的字再出現一次），等的時間最多是別人一次核心呼叫。先放掉鎖再寫回應，寫入逾時 1 秒就斷那條連線。
- 閒置逾時只用在 `Hello` 之前（1 秒）。依客戶端的 AppContainer SID 或 PID 限制每個客戶端的連線數（4）：只拿來限流，不拿來授權。送出最後一則（`Refuse`、`NotReady`）之後等客戶端關閉最多 1 秒再 `DisconnectNamedPipe`，免得客戶端讀不到。
- **每鍵同步**：`OnKeyDown` 在同步 edit session 裡送 `Key`、等 `Out`，拿到就照 §3.7 改文件；edit session 沒拿到時不送。
- **逾時 500 ms**（寫入與讀取共用一個期限）。overlapped I/O，不做可警示的等待、不 pump 訊息；逾時就 `CancelIoEx`，再 `GetOverlappedResult(bWait = TRUE)` 等取消完成，才釋放 `OVERLAPPED` 與緩衝。
- **寫入失敗**：組字區是空的時候重連一次、重送一次；組字開著時照 §5.6 關管線結束組字。寫完之後讀取失敗或逾時不重送（0 位元組逾時改走下方 `PendingKey` 收割）。
- **斷路器**：連續兩次逾時，這個程序 10 秒內不再連線、直通。`TIMEOUTS` 計數器**只在收到 `ServerMsg::Out` 時歸零**（以及非逾時錯誤／伺服器明確拒絕時）；`connect()` 握手收到 `Welcome` 絕不歸零 `TIMEOUTS`，避免跨重連連續逾時逃過斷路器。
- **0 位元組逾時恢復（`PendingKey` 狀態機，保留 R2 不留按鍵歷史）**：
  - **進入條件**：凡送出 `Key`（不論已在組字中或非組字狀態啟動新組字的首鍵）遇到 `ERR_TIMEOUT (1460)` 且 `read == 0`（0 位元組離管，串流仍在訊息邊界）：不關閉管線、不呼叫 `end_stale()`、不直通、**不計入 `TIMEOUTS` 斷路器**；吃掉該鍵，維持原有 `composing` 旗標（不對 idle 首鍵誤設 `true`）、`svc.comp` 與候選窗（`idle_tick` 亦檢查 `pending_key.is_none()`，於等待期間保持管線開啟），在 `Link` 記下單一在途鍵 `PendingKey { seq, deadline_ms: now + 5000, started_us }`（`EV_PENDING_KEY` `ENTER(1)` 之 `col2` 記 `0`＝原已在組字、`1`＝非組字首鍵），並在 `TextService` 存對應的 `PendingKeyMeta { vk, mods, composing_before, t_start_us }`（實作 `Drop` 以 `write_volatile`＋`compiler_fence(SeqCst)` 立即清零，絕不保留按鍵歷史或重播；因進入 `PendingKey` 時 `OnKeyDown` 已回傳 `pfEaten = TRUE`，`composing_before` 設為 `true`）與 `pending_ctx: Option<ITfContext>`，並將 `Poller` 切入 `PendingKey` 專用模式（共用 30 ms `SetTimer` 至 5,000 ms 期限，**抑制 `ClientMsg::Poll`**、**忽略 `sel_open`**、**支援 `comp == None`**）。等待期間 `OnTestKeyDown` 亦將 `client::has_pending_key()` 視為組字中以吃下後續一聲空白鍵、`Backspace`、`Enter` 與方向鍵且不重跑 `client::ready()`。任何 `code != ERR_TIMEOUT`、`read > 0`、寫失敗、`Busy` 耗盡或 `NotReady` 一律照 §5.6 關管線（組字空且寫失敗則重連一次）。
  - **九條狀態轉換**：
    1. **30 ms timer 未滿幀**：以 4-byte `PeekNamedPipe`＋`proto::frame_len` 檢驗；`bytes_read < 4` 或 `total_avail < frame_len` 直接返回，零 edit session、零半幀截斷；無效 `frame_len` 或管線錯誤則於非同步 edit session（`comp.ctx` 優先、否則取 `pending_ctx`）關閉連線並退回 `end_stale()`（若已有組字）。
    2. **30 ms timer 滿幀收割**：於非同步 `ASYNC_WRITE` edit session（`comp.ctx` 優先、否則取 `pending_ctx`；若兩者皆空則清空 `pending_key_meta`/`pending_ctx`、轉 `late` 並呼叫 `poll_ended()`）透過 `answer_counted` 跳過先前 `Seq::Late`（若僅為 `Seq::Late` 緩衝而 `Out(N)` 尚未到達且未逾 5 秒則保持 `PendingKey` 等待），收到 `ServerMsg::Out(N)` 後以 `PendingKeyMeta` 套用 `doc::apply`（idle 首鍵自動開啟新 `ITfComposition`；含 `commit`、規則 21 `passthrough_commit_char(true, ...)` 確保 idle 首鍵未處理可視 ASCII 亦走 `insert_passthrough_ascii` 不吞字、更新 `page_keys_open`/`sel_open`、經世代號保護 `schedule_poll_action` 在 edit session 外更新 UI）、歸零 `TIMEOUTS`、依 `Out.preedit` 更新 `core.composing`、切回正常 `Poller::key_answered` 並清零 `PendingKeyMeta`／`pending_ctx`；`doc::apply` 失敗記 `EV_DOC_APPLY_FAILED(PENDING_REAP=5, hr)` 並 `release`；收到 `Busy`/`NotReady`/異常型別或讀取錯誤則關連線（`BROKEN_OR_BAD` 不誤增 `TIMEOUTS`）並退回 `end_stale()`。
    3. **下一鍵 `K+1` 抵達（5 秒窗口內）**：`key_down` 帶原始 `(vk, mods, ascii_mode)` 進 `SYNC_WRITE` edit session，先呼叫 `reap_pending_key(Some(500 ms))`（限 `min(500 ms, 剩餘 5 秒)`）：若失敗或 `Out(N)` `doc::apply` 錯則 `end_stale()` 並中止（不送 `K+1`）；若 `Out(N)` 仍未到且未逾 5 秒則吃掉 `K+1`、**不計入 `TIMEOUTS`**、不關管線、保留 UI 與 `PendingKey(N)`；若成功套用 `Out(N)` 則歸零 `TIMEOUTS` 並依 **post-`Out(N)` 最新狀態**重算 `(composing_after, page_keys_after, sel_after)`——若 `ascii_mode && !composing_after` 則不送 `ClientMsg::Key` 而於本機依 `passthrough_ascii`／`CjkSpacing` 直接處理 `K+1`；否則重跑 `map_key(vk, mods, page_keys_after)`、`translate_ascii_composing` 與 `left_context` 並以全新 500 ms 期限送出 `K+1`（若 `K+1` 接著進入 `PendingKey(K+1)`，仍須於 edit session 外提交 `Out(N)` 已更新之 UI 並寫入 `pending_ctx`）。
    4. **`Esc` 按下**：`PendingKey` 期間按純 `Esc`（無 Alt/Win/Ctrl）走零 pipe I/O 本機逃生，直接關管線、清零 `PendingKeyMeta`／`pending_ctx`、停 `Poller`，並在同步 edit session 清底線與組字文字並結束組字（idle 狀態則無需結束組字；不增減 `TIMEOUTS`）。
    5. **5 秒期限屆滿或 `read > 0`／斷管**：關管線、執行 `end_stale()`（若已有組字）、清零 `PendingKeyMeta`／`pending_ctx`、停 `Poller`；`ERR_TIMEOUT` 計入 `TIMEOUTS`（單次 `0 -> 1` 不跳、連續 2 次開 10 秒斷路器），`BROKEN_OR_BAD`（斷管／壞資料／拒收）關管線而不累計 `TIMEOUTS`。
    6. **滑鼠點選／翻頁／展開（`Pick`／`Page`／`Expand`，不含 `Settings`）**：`PendingKey` 期間若 `PeekNamedPipe` 仍在等待則記 `EV_PENDING_KEY(PICK_DISCARD, 0)` 直接丟棄點擊；若已滿幀／逾時／斷管則於 `SYNC_WRITE` edit session（`comp.ctx` 優先、否則 `pending_ctx`）收割並套用 `Out(N)`（或失敗 `end_stale()`）並記 `EV_PENDING_KEY(PICK_DISCARD, 1)` 後**丟棄該過期點擊**，絕不送出 `Pick`/`Page`/`Expand`。
    7. **`SetAscii`（`toggle_ascii_from_langbar`）**：於 `toggle_ascii_dim` 與 `poller.key()` 之前檢查 `client::has_pending_key()`，命中直接返回，絕不翻轉 `ascii_dims` 或送出 `T_SET_ASCII`。
    8. **`MenuAction`**：`pending_key.is_some()` 期間直接略過回 `None`。
    9. **焦點切換／組成結束／停用（`OnSetFocus`、`OnSetThreadFocus`、`OnKillThreadFocus`、`OnCompositionTerminated`、`Deactivate`）**：取出 `pending_ctx` 後清零 `PendingKeyMeta`／`pending_ctx`，將 `pending_key.seq` 轉移進 `link.late.timed_out(seq, 0)`（使後續 `get_config()` 自動跳過遲到 `Out(N)`），並以 `open.map(ctx_id).or(pending_ctx.map(ctx_id))` 送出 `ClientMsg::Release { ctx }` 並停止 `Poller`、結束自有組字。
- **Enter 的等待**：有重排工作還沒跑完時，常駐程序處理 Enter 最多多等 100 ms（§5.2），在 500 ms 的期限之內。
- **問背景重排與預測結果**（`poll.rs` 是規則，`tip.rs` 接計時器與 edit session，`client::poll` 是一次交換）：
  - **計時器**：任何 `Key`、`Pick`、`Page` 或 `Expand` 的回應帶 `pending || pred_pending` 而且組字開著，DLL 就開這個 UI 執行緒的計時器（`SetTimer` 的執行緒計時器，30 ms 一次，從宿主的訊息迴圈觸發；已開就續用），並從這個回應起算 600 ms；每個帶旗標的這類回應重新起算，`Poll` 的回應不重新起算。停的時機：組字結束、焦點離開、任何回應兩個旗標都是 0、600 ms 到了、一次 `Poll` 逾時（停到下一個帶旗標的回應）。**下一個按鍵不取消**：不重新解碼的鍵讓重排工作維持有效（`shanjie.h`）。`Poller::tick` 以 `sel_open = (candidate_selected >= 0)` 判斷：候選窗開著或已進入預測列時不問，被動預測列期間（`sel_open == false`）仍正常輪詢。
  - **問與寫在同一個非同步 edit session**（`TF_ES_ASYNCDONTCARE | TF_ES_READWRITE`，對組字所在的 context 要）：計時器觸發時只要一個 edit session，記下當下的世代號（每個按鍵、`Pick`／`Page`／`Expand`、組字結束、焦點改變都加一）與組字物件；上一個要來的 session 還沒跑時不再要。session 執行時，**送出 `Poll` 之前**核對：仍有組字、是同一個組字物件（比指標）、世代號沒變；任一不符就不問、不寫、不開新組字。核對通過才送 `Poll`（帶 `ctx` 與上一次寫入的快照號），拿到快照就在同一個 session 裡寫入並記下快照號，同時於 session 內擷取 `Option<cand::Show>`（`GetTextExt`、密碼／PIN 與 `BrowserFirstSyllable`），**不在 `DoEditSession` 裡動視窗**，改以世代號保護的 `SetTimer(None, ...)` 在 edit session 外套用視覺狀態與 100 ms 慣性。被動預測列快照不變更組字文字時不觸發 `EV_RERANK_SHOWN` 計時事件。
  - **寫入**（`doc::apply_snapshot`）：只對原本那個組字物件設文字、底線、目前詞段反白（`DISPLAY_ATTR_ACTIVE`）與游標；不開組字、不插入、不結束組字。
  - **滑鼠點選、翻頁與展開鈕（`T_PICK`、`T_PAGE`、展開）**：點選候選窗／預測列格子送 `client::pick(ctx, index)`（`T_PICK`）、點選底部翻頁鈕或滑鼠滾輪（`WM_MOUSEWHEEL` 單則訊息至多一次）送 `client::page(ctx, delta)`（`T_PAGE`）、點選展開鈕送 `Tab`（直排嚴格限 `key_scheme == 1`）或 `↓`（橫排），皆透過同步 `TF_ES_SYNC | TF_ES_READWRITE` edit session 檢查仍有組字（500 ms 期限，管線失敗不重連，短暫 `Busy` 於同期限內保持原連線重試）；拿回 `Out` 後若 `core_error && !took_over` 或 `T_PAGE` 回 `!handled`（為真則不改文件並保留候選 UI 與輪詢狀態），其餘照 §3.7 更新文件、目前詞段反白（`DISPLAY_ATTR_ACTIVE`）、視覺狀態與 `Poller`；設定齒輪鈕不開 edit session，直接呼叫 `launch_settings()`。
  - **期限 40 ms**（寫入與讀取共用，`POLL_MS`），不是按鍵／點選的 500 ms：它在 UI 執行緒上、不在任何按鍵裡。**斷路器不算 `Poll`**：`Poll` 的逾時與失敗只記事件 62，不計入「連續兩次逾時」。`Poll` 不連線、不啟動常駐程序：沒有連線或客戶端被擋住時不問、計時器停，由下一個按鍵照 §5.6 處理。
  - **遲到的回應**：`Poll` 在讀到任何位元組之前逾時，連線不關，客戶端在連線物件裡記下它的 `seq`；之後讀回應時，先丟掉 `seq` 小於或等於記下那個值的回應，丟的則數不超過還沒收到回應的逾時 `Poll` 數，丟完就清掉紀錄。介於紀錄與目前 `seq` 之間的 `seq` 照舊是格式錯誤。紀錄跟著連線消失。常駐程序若已套用，快照留著（§5.2），下一個 `Poll` 或下一個 `Key` 的回應會帶回來。
  - **讀到一半**：逾時的當下已經從 pipe 讀走位元組（`pipeio` 在取消之後回報實際讀到的位元組數；取消輸給完成的那一次讀取算完成），串流不在訊息邊界上，照讀寫錯誤處理（關連線，§5.6）。
- **同步設定（`T_GET_CONFIG`）**：DLL 在 `OnSetThreadFocus`、`OnSetFocus`（啟用中且非組字），以及收到 `Out`／`Polled` 的 `config_gen` 與目前快取不同時呼叫 `client::get_config()`。期限固定 40 ms（同 `Poll`）、不連線、不啟動常駐程序、不計入斷路器；讀到 0 位元組逾時保留連線並記遲到 `seq`，讀到一半或格式錯誤才關連線。
- 常駐程序是組字狀態的唯一來源；DLL 不留按鍵紀錄、不重放。

### 5.5 安全

1. **客戶端核對伺服器**（連上之後、送任何訊息之前；任一步失敗就斷線、直通，Medium 客戶端記事件 63 原因 9）：
   - (a) 只用 handle：`GetSecurityInfo` 讀 pipe 的擁有者 SID，必須等於客戶端自己的 `TokenUser`；`GetNamedPipeServerSessionId` 必須等於自己的工作階段。每個客戶端都做，AppContainer 也是。
   - (b) 不是 AppContainer 的客戶端再查伺服器程序的權杖（`GetNamedPipeServerProcessId` → `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)` → `OpenProcessToken(TOKEN_QUERY)`）：使用者相同、完整性剛好是 Medium、不是 AppContainer、不是受限權杖。
   - (c) 映像路徑（`QueryFullProcessImageNameW`，不分大小寫）必須等於 DLL 旁的 `shanjie-host.exe`，只當補充、查不到就拒絕；和 (b) 一樣只對非 AppContainer 客戶端做（AppContainer 開不了常駐程序的程序）。
   - 受限權杖的判斷直接讀 `TokenRestrictedSids` 的群組數，查詢失敗就拒絕。
   - 邊界：同一個使用者、同為 Medium 的程式本來就能裝鍵盤鉤子或注入，對 Medium 客戶端這是縱深防禦。擋得住的是其他使用者冒充（擁有者 SID、工作階段不同），以及對非 AppContainer 客戶端的 Low／AppContainer 冒充者（伺服器權杖不是 Medium）。AppContainer 客戶端只做得到 (a)：同一個使用者的 Low 程序搶先建的 pipe，擁有者與工作階段都相同，(a) 分不出來，這是接受的殘餘風險（需要同一使用者的 Low 程式先在跑、搶在常駐程序之前）。任何本機使用者都能搶先佔用別人的 pipe 名稱讓對方只剩英文；登入時預先啟動（安裝程式的 Run 值，§6.4）會縮小這兩個空檔。
   - 客戶端的使用者是 SYSTEM、LocalService、NetworkService，或完整性是 System 以上，一律不連線、直通。
2. **SDDL**（程式裡一個常數）：`D:P(A;;0x12019F;;;<使用者 SID>)(A;;0x120083;;;AC)(A;;0x120083;;;S-1-15-2-2)S:(ML;;NW;;;LW)`。
   - 使用者 SID 那條是 `FILE_GENERIC_READ | FILE_GENERIC_WRITE`：留著建實例要的權限，沒有 `WRITE_DAC`、`WRITE_OWNER`、`DELETE`。
   - `AC` 與 `S-1-15-2-2` 只有 `FILE_READ_DATA | FILE_WRITE_DATA | FILE_READ_ATTRIBUTES | SYNCHRONIZE | READ_CONTROL`，沒有 `FILE_CREATE_PIPE_INSTANCE`。沒有 Everyone、Users；`PIPE_REJECT_REMOTE_CLIENTS`；位元組讀取模式（客戶端不呼叫 `SetNamedPipeHandleState`）。
   - 客戶端 `CreateFileW` 要的權限剛好是 `FILE_READ_DATA | FILE_WRITE_DATA | SYNCHRONIZE | READ_CONTROL`（要 `GENERIC_READ`／`GENERIC_WRITE` 會多出 AppContainer 拿不到的權限）。
3. **常駐程序不能冒用客戶端身分**：客戶端開 pipe 一律帶 `SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION`。測試伺服器模擬客戶端之後，斷言模擬等級是 `SecurityIdentification`。
4. **常駐程序核對客戶端**：讀到 `Hello` 之後 `ImpersonateNamedPipeClient` → `OpenThreadToken(OpenAsSelf = TRUE)` 讀 `TokenUser`（等於常駐程序的使用者）、`TokenSessionId`（等於常駐程序的工作階段）、AppContainer、受限權杖（`TokenRestrictedSids`）、完整性、提升權限 → `RevertToSelf`。任何一項查不到就拒絕（`Refuse { 3 }`）；`RevertToSelf` 失敗就結束程序。查到的類別記在連線的 `Client` 結構（含 `restricted` 與經 `GetNamedPipeClientProcessId` 取得且非 0 才記的 `pid: Option<u32>`，絕不信任 `Hello.pid`）。常駐程序永遠不以客戶端身分做任何事。
   - **特權訊息閘門**：
     - `T_GET_DIAG`：只允許 `!app_container && !restricted && !elevated && integrity == MEDIUM_RID` 且透過主機驗證的 `client.pid` 查詢 `QueryFullProcessImageNameW` 精確等於 `<安裝資料夾>\shanjie-settings.exe`（ASCII 不分大小寫比對）；不符時靜默斷線不回應。
     - `T_CLEAR_LEARNING`：只允許 `!app_container && !restricted && integrity >= MEDIUM_RID`；不符時靜默斷線不回應；授權通過時同步清除記憶體與 `LearnStore` 檔案並回 `Cleared { ok }`。
   - **常駐程序學習隱私與跨工作階段鎖**（`windows/host/src/learn_lock.rs`、`startup.rs`、`engine.rs`）：
     - 啟動時透過 `SHGetKnownFolderPath(FOLDERID_LocalAppData, KF_FLAG_NO_PACKAGE_REDIRECTION, None)` 定位 `%LOCALAPPDATA%`（不信任環境變數）：第一層以 `FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE` 驗 `%LOCALAPPDATA%` 非 reparse point 磁碟目錄（與 `core/src/learn_store.rs` 一致）；第二層以不含 `FILE_SHARE_DELETE` 釘住 `%LOCALAPPDATA%\<IDS.timing_dir>` 並驗非 reparse point 與所有權（防 junction TOCTOU）；第三層以 `share_mode = 0`、`FILE_FLAG_OPEN_REPARSE_POINT` 與受保護 DACL 獨占持有 `host.lock` 至程序結束。若另一登入工作階段已持有鎖或驗證失敗，維持記憶體模式（`learning_unavailable = true`）不觸碰磁碟檔。
     - 依連線權杖分級控制學習讀寫：寫入權限限 `!app_container && !restricted && !elevated && integrity == MEDIUM_RID`，並與每鍵 `ClientMsg::Key.allow_learning`（DLL 端 §3.5 隱私閘門結果，只能收窄不能放寬）取交集，同步記錄於目前擁有者的 `ctx_allow_learning`（於 `own`、引擎置換、組字結束、`Release`、斷線與任何核心錯誤無條件歸 `false`）；滑鼠點選（`T_PICK`）、翻頁（`T_PAGE`）與中英模式同步（`T_SET_ASCII`）亦強制以 `auth.write && ctx_allow_learning` 寫入 `set_learning`，確保在仍會顯示候選窗的 `PRIVATE_ONLY` 欄位點選候選或切中英結算自動送出時絕不寫入 `learning.tsv`。讀取權限限 `!app_container && !restricted && integrity >= MEDIUM_RID`（Low IL、AppContainer、受限權杖固定 `set_learning(0)` 與 `set_learning_read(0)`，防側通道洩露已學詞；提升權限 High IL 可讀不可寫）；修飾鍵於進入核心前依白名單過濾（剝除 `MOD_COMMAND` 等非允許位元）。
5. **提升權限的 App 與左文／AppContainer 隱私政策**（重審 §5.5 #1、#5，雙端 fail-closed）：
   - **提升權限／高完整性 App（`elevated || integrity > MEDIUM_RID`，含 High `0x3000`、UIAccess `0x2100`、System）**：連同一支 Medium 常駐程序，絕不啟動它（§5.2 的條件）；常駐程序的自我檢查保證它不會以提升權限執行；客戶端照第 1 點核對伺服器。**左文雙端封鎖**：DLL 絕不呼叫 TSF `GetText` 一律送空前文，常駐程序端對非純 Medium（`elevated || integrity != MEDIUM_RID || restricted`）強制忽略任何非空前文並傳 `NULL` 給核心（避免高完整性文件既有內容外洩至 Medium 常駐程序）。**接受的風險**：管理員 App 的按鍵經 pipe 進到一般權限的常駐程序，送出的字再回到管理員 App，同一個帳號下的一般權限惡意程式可以注入或讀取常駐程序，因此能讀到、也能偽造打進管理員視窗的字（Windows 的 UIPI 原本擋住的事）。Mozc、小狼毫、PIME 都是同樣的設計。縮小的措施：安裝資料夾只有系統管理員能寫（§3.3）、第 1 點的伺服器核對、§5.3 的控制字元檢查。常駐程序維持 Medium（學習要寫 `%LOCALAPPDATA%`，Low 寫不了）。
   - **AppContainer 客戶端（`app_container.is_some()`）**：因只做得到第 1 點 (a)，為避免擴大 Low 冒充者竊取面，DLL 與常駐程序雙端停用左文並強制傳 `NULL` 給核心；計算聊天／書面風格時不查使用者 `AppProfiles` 覆寫表（僅套全域 `ProfileMode` 與內建清單，防止探測清單）。MSIX 封裝的非 AppContainer Medium 桌面 App（`has_package() && app_container.is_none()`，如 Windows 11 新版記事本）已過完整 `(a)+(b)+(c)` 核對，正常啟用左文與 `AppProfiles`。
   - **TSF 讀取前隱私閘門**（`windows/tip/src/privacy_gate.rs`，與 §3.5 學習隱私閘門共用同一實作，全 fail-closed）：任一成立即不呼叫 `GetText` 並送空前文——`!active`（含 `TF_TMAE_SECUREMODE`）、上述權杖閘門未過、取不到小寫 exe 基名（`GetModuleFileNameW` 倍增緩衝上限 65,536 單位）、命中 10 個密碼管理器黑名單（`1password.exe`、`bitwarden.exe`、`keepassxc.exe`、`keepass.exe`、`enpass.exe`、`dashlane.exe`、`lastpass.exe`、`protonpass.exe`、`roboform.exe`、`nordpass.exe`）、對目前作用中檢視（`GetActiveView()?.GetWnd()`）執行唯讀 `GetClassNameW`（64 UTF-16 單位緩衝，拒接截斷 `n >= 63`）與 `GetWindowLongW(GWL_STYLE)`（不呼叫 `SendMessage`）命中 9 個 Edit／RichEdit 類別（`edit`、`richedit`、`richedit20a`、`richedit20w`、`richedit50a`、`richedit50w`、`richedit60w`、`richeditd2d`、`richeditd2dpt`，ASCII 不分大小寫）且 `GWL_STYLE & ES_PASSWORD != 0`（`HwndEditKind::Password`）、或經 `ITfContext::GetAppProperty(&GUID_PROP_INPUTSCOPE)` 查詢選取範圍（`GetAppProperty` 僅 `S_OK`／`Error::empty()` 與 `E_NOTIMPL` 視為缺省，其餘錯誤含 `E_FAIL` 一律 fail-closed；初次 `GetValue` 遇 `E_NOTIMPL` 視為不支援，遇 `E_FAIL` **僅在**上述檢視分類為 8 個 RichEdit 類別之一（`richedit`、`richedit20a`、`richedit20w`、`richedit50a`、`richedit50w`、`richedit60w`、`richeditd2d`、`richeditd2dpt`，不含一般 `edit`）且 `GWL_STYLE != 0`、`ES_PASSWORD` 未設（`HwndEditKind::RichEditNonPassword`，對應 Windows 11 新版記事本 `RichEditD2DPT` 未設 `InputScope` 時 `GetValue` 回 `E_FAIL` 的實測行為）時視為缺省，其餘視窗／情況與其餘錯誤碼一律 fail-closed；回傳 `VT_EMPTY` 且 `IsEmpty == FALSE` 時 `Clone`＋`Collapse(TF_ANCHOR_START)` 重查，重查的 `GetValue` **任何錯誤（含 `E_FAIL` 與 `E_NOTIMPL`）一律無條件 fail-closed**，僅重查仍為 `VT_EMPTY` 才放行；非空 `VARIANT` 轉 `IUnknown`／`ITfInputScope` 或 `GetInputScopes` 失敗（`scopes` 以 RAII `CoTaskMemGuard` 釋放）、`n > 0` 且指標為空、`n > 256` 一律 fail-closed）命中十個敏感 SDK 常數（`IS_EMAIL_USERNAME (4)`、`IS_EMAIL_SMTPEMAILADDRESS (5)`、`IS_LOGINNAME (6)`、`IS_PASSWORD (31)`、`IS_EMAILNAME_OR_ADDRESS (60)`、`IS_PRIVATE (61)`、`IS_NUMERIC_PASSWORD (63)`、`IS_NUMERIC_PIN (64)`、`IS_ALPHANUMERIC_PIN (65)`、`IS_ALPHANUMERIC_PIN_SET (66)`，編譯期與 `windows::Win32::UI::TextServices::IS_*` 斷言等值，不含 `47` `IS_HANJA` 與 `52` `IS_SEARCH_INCREMENTAL`）。命中 16 個終端機清單時僅傳結尾 ≤ 2 連續漢字。
   - **跨 App 隔離與識別雜湊**：左文只於組字起點（無組字、無候選窗、無修飾或僅 Shift 字元鍵）以單次 257 UTF-16 緩衝讀取（`Clone` + `Collapse(TF_ANCHOR_START)` 不讀反白、清理換行／`\0`／`U+FFFC`／控制字元與代理對，最多 64 純量值），送出後立即歸零丟棄；常駐程序端於 `took_over` 無條件 `reset(e)`、對放行客戶端之空左文（第 2 鍵起）保留第 1 鍵前文、於 `out.is_none()` 或組字結束立即清 `NULL` 與重排工作。`Hello.app_id` 只送小寫 exe 基名（Store 聊天通用宿主依 PFN 前綴對應成規範基名 `whatsapp.exe`／`telegram.exe`／`ms-teams.exe`；密碼管理器或未知程序送空），常駐程序於握手時以每次啟動隨機金鑰雜湊成 `app_id_hash` 後即丟棄明文字串，並於引擎熱切換時重設 `g.profile = 0` 與刷新 `rerank_levels_mask`。
6. **R2**：線上訊息就是組字內容。兩端都不得把它寫進任何 log、檔案、錯誤訊息或 `OutputDebugString`；型別不 derive `Debug`；錯誤只有 Win32 碼與結束碼；計時檔只有數字，事件 62、63 只放錯誤碼或原因碼。R2 行為測試（§3.13）在常駐程序也跑一份。常駐程序關掉自己的 WER dump（§5.2）。
7. 常駐程序只用 `LOAD_LIBRARY_SEARCH_SYSTEM32`，正式版不讀環境變數（只有帶 `timing` 的量測版讀 `SHANJIE_HOST_NO_WARM`，§5.2），不開網路。
8. **接受並記錄**：單一引擎共用，任何連得上的客戶端都能讓正在打字那個 App 的組字被丟掉（換擁有者就 reset），也能從 `took_over` 看出別的 App 有沒有在打字。語意校正沒有多開一條看得到別人組字的路：非擁有者的 `Poll` 只得到固定的回應（不碰引擎鎖、內容不含組字、旗標是 0，§5.2），快照只回給「快照的擁有者＝現在的擁有者＝發問者」；任何連線的 `Release` 與目前擁有者連線的 `Reset`、斷線都會清掉還沒確認的快照（畫面停在 n-gram 的字，引擎裡是重排後的字，下一個鍵的回應帶完整組字），非擁有者的 idle 連線斷線或 `Reset` 不會清掉目前擁有者的快照。連線數的限流以 PID 計，Low 完整性的程式可以開多個程序佔滿 64 個實例，這是原本就有的問題。

### 5.6 故障時怎麼做

| 情況 | DLL 看到什麼 | DLL 做什麼 | 使用者看到什麼 |
|---|---|---|---|
| **單鍵 0 位元組 `ERR_TIMEOUT`（組字中或非組字首鍵，5 秒內）** | 讀寫未斷線、0 位元組逾時（`read == 0`） | 進入 `PendingKey` 恢復模式（不斷管線、不呼叫 `end_stale()`、不計入 `TIMEOUTS`、吃掉該鍵並保持 `svc.comp` 與候選窗，idle 首鍵另存 `pending_ctx` 並維持 `core.composing == false`），以 30 ms `PeekNamedPipe`（支援 `comp == None`）或下一鍵自動收割遲到 `Out(N)`；純 `Esc` 可零 I/O 本機脫困（§5.4） | 畫面暫時維持上一鍵或空組字狀態等待最多 5 秒，遲到回應回來自動補畫或開啟新組字、不掉字、不撕底線；按 `Esc` 可立刻取消 |
| **組字開著或 `PendingKey` 期間其餘讀寫錯誤**（寫失敗、`read > 0` 半幀截斷、斷線、5 秒恢復逾時、重連得到 `ERROR_FILE_NOT_FOUND`），或收到 `NotReady`、`Refuse`、格式不對的回應，或 `Busy` 在 500 ms 期限內重試後仍未解除 | 讀寫失敗、5 秒恢復期滿或不能用的回應 | 若有組字則在同一個 edit session 裡結束組字（先清底線、字留著），清空 `pending_key_meta`／`pending_ctx`，**吃掉這一鍵**，關連線（`TIMEOUT_5S`／`read > 0` 計入 `TIMEOUTS`，連續 2 次開 10 秒斷路器；`BROKEN_OR_BAD` 不誤增 `TIMEOUTS`）；之後的鍵照 §5.2 的條件連線或啟動常駐程序（不等） | 打到一半的字留在文件、沒有底線；之後的鍵依常駐程序的狀態直通或恢復 |
| 常駐程序沒在跑（組字區是空的） | `ERROR_FILE_NOT_FOUND`（在 `OnTestKeyDown`） | 符合 §5.2 的條件就啟動（不等），`OnTestKeyDown` 回 FALSE，這一鍵直通 | 前幾個字母以英文出現，之後恢復 |
| 常駐程序載入中 | `NotReady`（在 `OnTestKeyDown` 的 `Hello`） | `OnTestKeyDown` 回 FALSE，直通 | 同上 |
| 引擎忙碌 | `Busy` | `Key`／`Pick`／`Page`／`SetAscii` 保持原連線在同一個 500 ms 期限內短退避重送（5→10→15→20→25 ms，醒來後須剩餘 ≥ 25 ms 才重送）；期限屆滿仍 `Busy` 才依上列結束組字（組字開著）或直通（無組字） | 短暫鎖競爭不掉鍵、不中斷組字；持續超過 500 ms 才退回英文／結束組字 |
| 常駐程序當掉或卡住（組字區是空的，且非 `Key` 0 位元組逾時） | `handshake`／寫入失敗、半幀截斷逾時（`read > 0`）、寫失敗重連仍失敗 | 寫入失敗重送一次（§5.4）；讀取失敗或非 `PendingKey` 逾時：取消並等完成、關連線、這一鍵直通；連續兩次逾時觸發斷路器 | 那一鍵是英文，之後恢復 |
| 版本不同（更新後還載著舊 DLL） | `Refuse { 1 }` | 這個程序從此直通、不再重試（只有這一種會永久直通） | 這個 App 只剩英文，重開 App 恢復 |
| 限流 | `Refuse { 2 }` | 這一鍵直通、關連線，下一鍵再連 | 那一鍵是英文 |
| 常駐程序拒絕這個客戶端 | `Refuse { 3 }` | 直通，60 秒內不再連 | 那個 App 只有英文 |
| 沙箱 App 連不上 | `ERROR_ACCESS_DENIED` | 直通。AppContainer 寫不了計時檔，連不上的這一端沒有紀錄；常駐程序在 AppContainer 客戶端連上時記事件 64 | 那個 App 只有英文 |
| 伺服器核對不過 | 擁有者、工作階段或權杖不符 | 斷線、直通，Medium 客戶端記事件 63 原因 9 | 那個 App 只有英文 |
| `Poll` 在讀到任何位元組之前逾時（40 ms） | 逾時、讀到 0 個位元組 | 連線不關、不計入斷路器；記下 `seq`，遲到的回應之後丟掉；計時器停到下一個帶旗標的 `Key` 回應（§5.4） | 重排的字晚一點出現：下一個鍵之後的 `Poll` 帶回快照；Enter 送出的仍是引擎裡的字 |
| `Poll` 的回應讀到一半逾時、格式不對（含快照帶 `commit`、沒有 `preedit` 或開著候選窗）、型別不對、管線斷了，或寫入失敗 | 讀寫失敗或不能用的回應 | 照第一列：在這個非同步 edit session 裡結束組字（先清底線、字留著）、關連線、計時器停 | 打到一半的字留在文件、沒有底線 |
| 快照寫不進文件（`SetText` 等失敗） | 文件改動失敗 | 同上一列（雙方都丟掉） | 同上 |
| 要 `Poll` 的非同步 edit session 被宿主拒絕，或執行時組字已結束、換了組字、之間有按鍵 | `RequestEditSession` 失敗，或 session 裡的核對不符 | 不問、不寫、不開組字；計時器照跑，下一次觸發再要 | 沒有變化 |

都不顯示任何視窗、對話框或通知。

### 5.7 文字服務的三項修正

- `OnUninitDocumentMgr` 時把那個 document manager 從「已開過鍵盤隔間」的集合拿掉（§3.5）。
- `doc::apply` 中途失敗時，取出的組字在每一條錯誤路徑上都先結束（清底線、`EndComposition`），不留下開著的組字。
- `OnCompositionTerminated`：只有傳進來的組字和這個實例的組字是同一個（比原始指標）時才清掉並通知常駐程序。

### 5.8 計時檔

- DLL 與常駐程序各自照 §3.11 寫（同樣的 Medium 閘門、`CREATE_NEW`、只有數字）；常駐程序的檔名 `host-<pid>.txt`，同一個資料夾。DLL 寫入用 `try_lock`（UI 執行緒不等計時檔），常駐程序等鎖（64 條連線執行緒共用一個檔，略過會丟掉事件 2）。
- 常駐程序記 2（模型載入）、3（每鍵／選字／換頁：收到到核心回傳後送回前，在 `Key`、`Pick`、`Page` 均於 `send` 之前記錄，因此就算逾時斷線仍保留在 `host-<pid>.txt` 裡）、64（一個 AppContainer 客戶端連上，兩欄都是 1）、65（同時連線數創新高時的值，兩欄都是那個數）、80（`EV_HOST_PRIO`，啟動優先權正規化後記一筆，兩欄為 `pack_host_prio` 打包的純數字：`col1` 含處理程序優先權類別、記憶體優先權與成功旗標，`col2` 含 EcoQoS 控制／狀態與錯誤碼，不套「開始 ≤ 結束」，R2 純數字）。DLL 不再寫 2 與 46。
- 常駐程序另記 69（預熱：開始＝第一鍵之前、結束＝`reset` 之後，單位 µs；沒預熱時不寫）、70（預熱的某一鍵被核心拒絕：兩欄都是數字，依序是那一鍵在按鍵串裡的位置（從 0 起）與核心的回傳碼；只有失敗時寫）、71（啟動時的按鍵習慣：兩欄都是數字，不是時間，依序是交給核心的值（0 或 1）與來源碼（0 沒有值、1 有效的值、2 無效的值而當 1）；70、71 都不套「開始 ≤ 結束」）。只有數字、不含任何按鍵或文字（R2）。
- 語意校正的事件。DLL 記：72 一次 `Poll` 的往返，兩欄都是數字、不是時間：第一欄是長度（µs，開始＝送出 `Poll` 之前，結束＝讀完回應或逾時），第二欄是結果碼（0 快照、1 沒有變化、2 還在跑、3 逾時而連線留著、4 其他失敗而連線關閉）；73 重排上畫面（開始＝最近一個帶旗標的 `Key` 回應回來的時刻，結束＝非同步 session 寫完組字區，µs）；74 按鍵時重排未完（每個帶旗標的 `Key` 回應寫一筆，兩欄都是 1）。常駐程序記：75 重排執行緒跑一個工作（開始、結束，µs）；76 啟動時的語意校正開關（同 71：兩欄依序是交給核心的值（0 或 1）與來源碼（0 沒有值、1 有效的值、2 無效的值而當 1））；77 每次按鍵左文狀態（兩欄都是數字、不是時間：第一欄 `0` 無左文／`1` 已套用左文，第二欄 `0` 正常／`1` 權杖閘門阻擋）。72、76、77 不套「開始 ≤ 結束」。
- DLL 記：60 等常駐程序回應（開始＝送出、結束＝收到）；61 `CreateProcessW` 成功的時刻（同一個 QPC 時鐘；冷啟動秒數＝常駐程序事件 2 的結束減這個時刻）；62 逾時或斷線（兩欄都是 Win32 錯誤碼）；63 不符條件而直通（兩欄都是原因碼：1 不准連線、2 不符啟動條件、3 退避中或另一條執行緒正在啟動、4 `CreateProcessW` 失敗（含 Job 不准脫離）、5 啟動後仍找不到、6 `ERROR_PIPE_BUSY`、7 `NotReady`、8 `Busy`、9 伺服器核對不過、10 `Refuse { 1 }`、11 `Refuse { 2 }`（含不認得的原因碼）、12 `Refuse { 3 }`、13 回應型別不對）；78 `Welcome.build_hash` 與 `proto::BUILD_HASH` 不符（每條不符連線記一筆，兩欄皆為 `now_us()`，僅數字、不含雜湊或路徑）；79 文件編輯失敗（`EV_DOC_APPLY_FAILED`，兩欄都是數字、不是時間，不套「開始 ≤ 結束」：第一欄為呼叫點 `1` `KEY_DOWN`／`2` `SET_ASCII`／`3` `CAND_ACTION`／`4` `POLL_REPLACE`／`5` `PENDING_REAP`，第二欄為 `HRESULT` 轉 `u32`，僅數字、不含文字或鍵碼，R2）；81 `PendingKey` 恢復事件（`EV_PENDING_KEY`，兩欄都是數字、不是時間，不套「開始 ≤ 結束」，R2 純數字：第一欄為 `pending_key_ev` 標籤 `1` `ENTER`／`2` `REAP_TIMER`／`3` `REAP_NEXT_KEY`／`4` `STILL_PENDING_EAT`／`5` `ESC_ESCAPE`／`6` `TIMEOUT_5S`／`7` `BROKEN_OR_BAD`／`8` `PICK_DISCARD`／`9` `FOCUS_LATE`，第二欄為 `ENTER` 的 `0`（原已在組字）／`1`（idle 首鍵）、耗時毫秒、`BROKEN_OR_BAD` 的 Win32 錯誤碼或 `PICK_DISCARD` 的 `0` 等待丟棄／`1` 收割後丟棄）。42 的意思是「被擋住」（斷路器、`Refuse { 1 }` 之後、`Refuse { 3 }` 的冷卻，或組字區空時連不上常駐程序，§5.4），52 是同樣的擋住出現在 `OnKeyDown`。

### 5.9 介面的層級

常駐程序不畫任何介面。組字底線仍是 TSF 顯示屬性（§3.10）；故障時也不顯示任何東西。

### 5.10 CI

- `windows` job：建 `shanjie-tip`、`shanjie-host`、`shanjie-settings`（各自先帶 `timing`、再不帶，檢查的是不帶的那一份），`dumpbin /dependents` 與 `dumpbin /imports` 核對三個二進位檔都沒有 C 執行階段的匯入、都沒有 delay-load 匯入、DLL 的匯入表列得到 `d2d1.dll` 與 `dwrite.dll`，`dumpbin /exports` 核對 DLL 沒有 `shanjie_` 開頭的匯出（另核對 `DllGetClassObject` 在），`cargo tree -p shanjie-tip` 沒有 `core`，印出大小；另對 `aarch64-pc-windows-msvc` 預檢 MSVC ARM64 `libcmt.lib` 存在、編譯五個出貨套件（含 `shanjie-maintain`）並以 `dumpbin` 核對 `AA64` machine header、靜態 CRT、零 delay-load、DLL `d2d1`/`dwrite`、`shanjie-maintain.exe` 的 S1 6-DLL 靜態白名單與 ASLR/DEP 旗標，以及 `installer-ca.dll` 6-DLL 靜態白名單及四個匯出（`AskKeep`、`KillHost`、`DeleteSettings`、`DeleteMemory`）；跑七個 crate 的測試（`shanjie-win-proto`、`shanjie-tip`、`shanjie-host`、`shanjie-settings`、`shanjie-setup-ui`、`shanjie-maintain`、`shanjie-setup`，涵蓋線上格式與設定綱要、客戶端的模擬等級與「問」與 `config_gen` 刷新、問重排的規則、對真的伺服器與引擎的兩條連線／限流／PROTO 4／5 拒絕／`T_GET_DIAG` 權限拒絕／HKCU `REG_LINK` 拒絕、常駐程序的語意校正與熱重載／並發切換、設定程式的防 symlink 寫入／`server_ok`／診斷剪貼簿隱私排除、安裝與維護程式的 CLI／提取器／進度解析，以及 DLL／常駐程序／設定程式的 R2 行為測試）。
- `windows-msi` job：矩陣 `arch: [x64, arm64]`，正式版身分的測試（`x64` 執行，含 `shanjie-settings`、`shanjie-setup-ui`、`shanjie-maintain` 與 `windows-setup` 階段的 `shanjie-setup`）、雙架構 MSI 與兩個架構的 `bopomola-<版本>-<架構>-setup.exe` 的建置與核對（setup 的測試只在 `x64` 分片跑；§6.9、§8）。
- Linux `debug` job 跑 `shanjie-win-proto` 的測試（debug），並用 release 跑八個 Windows crate 的測試（`cfg(windows)` 以外的部分），含 `shanjie-tip`、`shanjie-settings`、`shanjie-setup-ui`、`shanjie-maintain` 與 `shanjie-setup` 的可攜測試，以及 `shanjie-host` 的引擎與診斷模組測試（`rerank`、`rerank_tests`、`diag`，對真的核心）；macOS 的 CI 不跑它們（2026-12 以前在 `core (share)`，`docs/spec/release-and-ci.md` §3.2）。

### 5.11 驗證方式

測試 VM 同 §3.13（從乾淨檢查點開始、結束還原）。驗收步驟：

1. CI 全綠。
2. **暖機**（在 (b) 之前）：先在記事本（有套件身分）送一鍵，核對沒有啟動常駐程序；再開「執行」對話框（`explorer.exe`，沒有套件身分）送 `s`，等常駐程序的計時檔出現事件 2、而且只有一支 `shanjie-host`（上限 60 秒），核對對話框裡是直通的 `s`，Esc 關掉。記錄冷啟動秒數（事件 61 到常駐程序事件 2 的結束），核對常駐程序的父程序是 explorer、沒有套件身分、權杖是 Medium。
3. **逐字相同**：§3.13 的 (b)、(c)、(d)、(e)、(e2) 用同樣的鍵與預期字。
4. **模型只載一份**：每個檢查點只有一支常駐程序；DLL 的計時檔都沒有事件 2，每個 `host-*.txt` 剛好一筆事件 2。
5. **記憶體**：記事本與 explorer 各做兩組（微軟注音、善解），取樣點相同、兩組之間開「執行」對話框的次數相同。判準：善解的差減掉微軟注音的差 < 10 MB。常駐程序的私有記憶體照實報。
6. **延遲**：DLL 的每鍵（事件 3）中位數、p95、最大值，p95 < 16 ms；事件 60 的 p95 另報；首鍵分常駐程序已在跑（目標 < 16 ms）與冷啟動兩種報。另報事件 65 的最高值。
7. **故障**：(k1) 記事本組字中結束常駐程序，下一鍵照 §5.6 第一列（組字結束、字留著、這一鍵被吃掉），記事本沒有當掉、沒有啟動常駐程序；在「執行」對話框送一鍵重起常駐程序後，記事本打同一句逐字相同。只記錄、不擋：(k2) 設定 App 的搜尋框（字對不對、事件 64）；(k3) 以系統管理員身分開的記事本（字對不對、常駐程序沒有換、仍是 Medium；常駐程序沒在跑時直通、不啟動）；(k4) 模型載入期間打字（不卡 500 ms、之後不重複出字）；(k5) Low 完整性的測試程序對真的 pipe 呼叫 `CreateNamedPipeW`，應該被拒絕或拿到 `ERROR_PIPE_BUSY`。
8. **R2 掃描**照 §3.13 (g)，計時資料夾（`%LOCALAPPDATA%\shanjie-dev\timing\`）收 `timing-*.txt` 與 `host-*.txt`、事件代碼收 60～79，且該計時子資料夾底下只有計時檔（`%LOCALAPPDATA%\shanjie-dev\` 根目錄另放 `host.lock` 與 `learning\`，見 §6.1）。
9. **取消註冊**照 §3.13 (h)，另外核對重開之後沒有 `shanjie-host` 在跑。
10. 單元測試（CI）：兩條連線，B 用 A 的 `ctx` 送 `Release`、`Reset`，A 的狀態不變；B 用 A 的 `ctx` 送 `Key`，B 只拿到自己那一鍵、拿不到 A 的 `preedit`（單一引擎下這一鍵接手，A 下一鍵看到 `took_over`）；限流（`Refuse { 2 }`）之後下一條連線照常可用；模擬等級是 `SecurityIdentification`；`proto` 的解析規則。
11. **量測結果**（測試 VM，常駐程序版；延遲是 DLL 裡花的時間，不含 App 畫字）：
    - 記憶體（私有位元組，善解組減微軟注音組，取樣點與動作相同）：記事本 +1.17 − (−0.03) = 1.2 MB；explorer −8.9 − (+10.1) MB（explorer 自己的私有記憶體在兩次取樣之間會上下浮動約 10 MB，所以只說明它沒有增加到門檻）。常駐程序本身約 311～314 MB（DLL 內核心時每個打字的 App 各多約 300 MB，§3.13）。
    - 每鍵延遲（DLL 事件 3）：記事本中位數 1.1 ms、p95 4.5 ms、最大 10.7 ms；「執行」對話框 p95 4.0 ms；設定 App 搜尋框 p95 4.1 ms。等常駐程序回應（事件 60）p95 2.9～3.9 ms。常駐程序已在跑時的首鍵 0.7～3.5 ms。
    - 冷啟動（`CreateProcessW` 到模型載完）2.3～2.9 秒；同時連線數最高 2。
    - 記錄、不擋的格：常駐程序還沒起來時與載入期間，「執行」對話框裡直通的鍵照原樣出現；常駐程序在跑時，空白鍵、Shift＋A 也照原樣出現；設定 App 的搜尋框字對（它是封裝 App、不是 AppContainer，沒有事件 64）；Low 完整性的程序對真的 pipe 建實例得到 `ERROR_PIPE_BUSY`；以系統管理員身分開的記事本沒有跑到前景，沒有量到。
12. **語意校正**：
    - 對照用的 CLI（repo 根目錄，Linux 或 Mac 的評測 CLI；以無前文、預設聊天情境、`acg,it` 詞包、常談、標準強度為三句重排基線對照）。開：`shanjie-eval --lm data/lm/bigram.sjlm --profile chat --packs acg,it --colloquial-core data/lm/colloquial.sjlm --tinylm data/lm/tinylm.sjtl --rows <檔> --picks <輸出>`；關：同一串去掉 `--tinylm data/lm/tinylm.sjtl`。VM 用的三句是公開集合裡「開與關選字不同、而且開的對」的列（`rerank_tests::VM_RERANK_SENTENCES`：按鍵、關的字、開的字），`the_vm_sentences_read_as_the_cli_says_with_the_rerank_on_and_off` 用常駐程序自己的引擎在兩種按鍵習慣下逐鍵打出同樣的字。
    - 單元測試（CI；常駐程序的在每個有模型的平台跑，直接呼叫連線執行緒呼叫的 `engine::key`／`poll`／`release`／`drop_connection`）：一次只跑一個工作、新工作取代排隊中的舊工作；換擁有者就丟工作；Enter 最多等 100 ms，等不到送出畫面上的字；工作已跑完、沒人問過就 Enter，送出重排的字而且沒有等；候選窗開著的 Enter 不等；A 的 Enter 等待時 B 的按鍵不是 `Busy`、擁有者換了就不套用；等待期間別的連線的 `Release` 與斷線不會死結；`Poll` 拿不到引擎鎖回「還在跑」，非擁有者（B 用 A 的 `ctx`、A 用別的 `ctx`）在鎖被握著時也拿到固定回應、除了 `seq` 逐位元組相同，之後 A 仍拿到快照；快照在確認前每次都是同一份，確認後旗標是 0；有快照時任何連線的 `Release`、擁有者的 `Reset`／斷線、B 接手之後 A 用原 `ctx` 問不到，非擁有者 B 斷線（`drop_connection`）則保留 A 的快照而 A 仍可取回（A 自己的 `drop_connection` 才清除快照並重設引擎）；跑完沒人問的工作在重新解碼的鍵、B 接手、`Release`、斷線四種情形都釋放，`rerank_free` 次數等於 `rerank_take` 次數（每份恰好一次由 `rerank::tests` 用會記錄釋放的假工作驗，含隨機順序）；不重新解碼的鍵不讓工作過期；`Rerank` 的讀法與 `set_rerank(0)` 不產生工作；預熱留下的工作被釋放。對真的 pipe（Windows）：`the_rerank_comes_back_through_a_poll_and_only_to_its_owner`、`a_proto_5_hello_is_refused_with_reason_1`。
    - 客戶端（`poll::tests`，各平台；用模擬的常駐程序與文件驅動同一份規則）：旗標→計時器→session 裡問→寫入；工作進行中送不重新解碼的鍵，之後仍拿到快照；session 執行前有按鍵就不問，下一次觸發寫入；組字結束或換了組字的 session 不問、不寫、不開組字；600 ms 內持續問、之後停、下一個帶旗標的回應重開，`Poll` 的回應不重新起算；常駐程序已套用而 `Poll` 逾時：計時器停、連線留著，下一個帶旗標的按鍵回應之後寫入；失敗的 `Poll` 結束組字、關連線；快照帶 `commit`、沒有組字或開著窗都不改文件；遲到回應的 `seq` 等於記下的值時丟掉、不多丟；讀到一半就關連線；三個計時事件的時刻與內容。對測試 pipe（Windows，`client::tests`）：逾時而沒讀到位元組時連線留著、不計入斷路器、遲到的回應被丟掉而下一鍵的組字正確、紀錄不跟到新連線；讀到一半逾時關連線；推送型別是格式錯誤。
    - 測試 VM（這一片的 MSI）：三句在記事本與「執行」對話框打完、Enter，讀回的字等於上面「開」的結果（最後一鍵後停 1 秒再 Enter；連打後立刻 Enter 時是「開」或「關」的結果，照記）；`Rerank` 設 0、重新登入後等於「關」的結果。延遲的門檻：非送出鍵的事件 3 在 `Rerank` 1 時 p95 < 16 ms，而且比 `Rerank` 0 多不超過 2 ms（同一台 VM、同一串鍵、按鍵間隔 60 ms、交替兩輪，事件 74 的次數大於 0）；Enter 的最大值 ≤ 130 ms；事件 72 的 p95 ≤ 5 ms、最大值 ≤ 30 ms；事件 73 報 p50、p95、最大值；常駐程序的 CPU 與工作集照報。這一項還沒有量測結果。

13. **即時預測列**：
    - 常駐程序（`rerank_tests`、`settings_reg`、`tests`）：`Prediction` 熱重載（`0 -> 1` 懶啟動 `pred_thread`、`1 -> 0` 清 `PRED` 槽與釋放工作、`ShanjieShared` 重建保留 `Prediction` 與 `set_pred_async(1)`）；三處 `pred_take`（`key`、`pick`、`rerank_apply` 成功後）；`poll` 先 `RR` 後 `PRED`、僅 `PRED` 執行中回 `Running`、`pred_apply` 回 `0`（含 0 候選）照常回傳 `Snapshot`、回 `SHANJIE_NO_CHANGE` 不中止等待；`engine::pick`（`T_PICK`）絕不呼叫 `catch_up()`、非擁有者回 `core_error + took_over, handled=false`、超出範圍 `rc == 2` 不重設組字；`PageUp`/`PageDown` 在直排／橫排預測列（`page_keys_open == false`）不被吃掉。
    - 客戶端（`candlayout::tests`、`keys::tests`、`poll::tests`、`client::tests`、`r2_tests`）：直排／橫排預測列與一般候選窗的幾何排版與 `hit_test`、水滿溢上限、`Poller` 雙旗標啟動與 `EV_RERANK_SHOWN` 分離、世代號保護延遲呈現、`(empty, pred_pending)` 三路顯示與 100 ms 慣性保留、`BrowserFirstSyllable` 瀏覽器首音節抑制、`T_PICK` 失敗不重試、六種顯示模式與 UILess R2 子程序驗證。
14. **完整候選窗、UILess 與目前詞段反白（W8）**：
    - 常駐程序（`settings_reg`、`tests`、`shanjie-win-proto`）：`CandidateVertical` 冷啟動、熱重載（`1 -> 0 -> 1`）與 `ShanjieShared` 背景重建保留 `CandidateVertical` 及 `set_vertical_expand(1)`（`candidate_vertical_cold_hot_reload_and_shared_rebuild_and_vertical_expand`、`reload_driver_propagates_candidate_vertical_toggle`）；直排 3×9 展開（`Tab`／`Shift+Tab`／`→`）；`T_PAGE`（`engine::page`）在四種幾何形態（直排 1×9／3×9、橫排 1×9／5×9）翻頁、雙連線非擁有者隔離、關窗／越界不重設引擎且 `free == take` 平衡（`t_page_four_geometries_isolation_and_no_reset_over_pipe`）；`T_PAGE` 壞 `delta` 編／解碼拒絕與 `out_ok`（`candidate_columns ∈ {0, 3, 9}`）；`active_span_utf16_{start,len}` 隨鍵、游標移動與重排快照傳遞（`active_span_utf16_forwarded_on_keys_and_rerank_snapshot`）。
    - 客戶端（`candlayout::tests`、`cand::tests`、`uielem::tests`、`display::tests`、`doc::tests`、`tip::tests`、`dll::tests`、`r2_tests`）：六種模式（`mode_of`）與四種候選窗幾何、底部列／捲動點／8192 px 上限、`GWLP_USERDATA == 0` 與 `GCL_CBWNDEXTRA == 0`、滑鼠按放配對與跨頁清除、`WM_MOUSEWHEEL` 單則至多 1 次 `Page` 飽和累積、`ITfCandidateListUIElement`（`GetCount`／`GetString`／`GetPageIndex` 兩階段長度查詢與 canary 邊界／`SetPageIndex` 回 `E_NOTIMPL`）、`DISPLAY_ATTR_ACTIVE` 邊界檢核與系統選取色、`CATEGORIES` 含 `TIPCAP_UIELEMENTENABLED` 與不含 `TIPCAP_SECUREMODE`、`launch_settings` 六類未授權權杖拒絕、六種顯示模式與 UILess R2 歸零子程序驗證。

### 5.12 範圍外

- 自動更新、簽章。安裝與解除安裝見 §6；登入時預先啟動用 Run 值，不用排程工作（§6.4）。
- 推送型別的實際使用（號碼保留）。
- x86（32 位元）的 DLL 與常駐程序；每個客戶端一個引擎；可 mmap 的零拷貝模型格式；常駐程序在沒有連線時自己結束。
- 之後新增送往常駐程序的學習查詢資料時，依 §5.5 第 1、5 點與 AppContainer 政策重審。

## 6. 安裝與解除安裝（`windows/installer`、`windows/installer-ca`、`scripts/windows`）

一份 MSI（Windows Installer 套件，WiX 3.14 建置）把 DLL、常駐程序、資料與授權檔裝進 `C:\Program Files\Shanjie\`、註冊文字服務、設定登入時預先啟動常駐程序，解除安裝時問要不要留設定與選字記憶。給使用者看的說明在 `docs/windows/install.md`。

**證據的種類**：都在測試 VM（Windows 11，組建 26100 系列，UAC 預設，系統管理員帳號，主要輸入法微軟注音）量。寫「真的 MSI」「測試 VM 量到」或「新 MSI」的，是這份 MSI 的驗收；只寫「量到」的，是先前用一份假安裝檔量到的：它的結構與這份 MSI 相同（每台機器安裝、同樣的屬性、同樣的升級設定、同樣沒有授權頁與瀏覽頁的介面），只裝假 DLL 與假常駐程序，和這份 MSI 用同一個 WiX 版本建；兩者不同的地方在內文寫明（例如 `/passive` 的前景）。標「推論」的是從量到的行為或程式推出來的，標「待驗收」的還沒量。程式本身與 CI 核對的事（§6.9）不標。

### 6.1 兩種身分

同一個程式碼樹產出兩種身分的建置，名稱不共用，所以兩種可以同時裝：

| 項目 | 開發版身分 | 正式版身分（MSI 裝的） |
|---|---|---|
| 安裝資料夾 | `C:\Program Files\shanjie-dev\`（手動複製） | `C:\Program Files\Shanjie\` |
| CLSID、設定檔 GUID、顯示屬性 GUID | 一組 | 另一組 |
| 設定檔名稱 | 善解輸入法（開發版） | 善解輸入法 |
| pipe 名稱開頭 | `shanjie-dev-` | `shanjie-` |
| 設定的登錄位置 | `HKCU\Software\shanjie-dev` | `HKCU\Software\Shanjie` |
| 使用者本機資料夾（選字記憶 `learning\` 與 `host.lock`，§5.5、§6.7；帶 `timing` 建置亦放計時檔，§3.11） | `%LOCALAPPDATA%\shanjie-dev\` | `%LOCALAPPDATA%\Shanjie\` |

- 名稱表在 `windows/proto/src/ids.rs`（`DEV`、`RELEASE` 兩組常數，兩組永遠都編；這個建置用的是 `IDS`）。cargo feature `release-ids`（`shanjie-win-proto`、`shanjie-tip`、`shanjie-host`、`shanjie-settings`、`shanjie-setup-ui`、`shanjie-maintain`、`shanjie-setup` 各一個，開了其中一個會連動 `shanjie-win-proto` 的）選正式版身分；不開就是開發版身分。`shanjie-tip` 的 `guids.rs`、pipe 名稱（`shanjie_win_proto::pipe_name`）、常駐程序與設定程式讀寫設定的路徑（`startup::settings_subkey`）、設定程式單實例 mutex 與視窗標題（「善解輸入法設定」／「善解輸入法（開發版）設定」）、使用者本機資料夾（`timing_dir`）都從 `IDS` 取，程式裡沒有別的字面值。
- 不屬於身分的：安裝資料夾（每個 exe 從自己的路徑找旁邊的檔，§3.3）與候選窗的視窗類別名（DLL 註冊的類別只屬於那個模組，兩個 DLL 在同一個程序裡不衝突）。
- 標記符號：`release-ids` 開著時，DLL、`shanjie-host.exe`、`shanjie-settings.exe`、`shanjie-maintain.exe` 與 `shanjie-setup.exe` 各多匯出一個 `SjMarkReleaseIds`；`timing` 開著時（`tip`/`host`/`settings`）各多匯出 `SjMarkTiming`；`shanjie-setup` 的非出貨 opt-in feature `test-fail` 開著時多匯出 `SjMarkTestFail`。DLL 用 `#[no_mangle]`；各 exe 預設不匯出任何符號，由各自的 `build.rs` 在 feature 開著時加連結器參數 `/EXPORT:<符號>`。名稱不以 `shanjie_` 開頭（§3.1 的匯出檢查看的是那個開頭）。CI 用 `dumpbin /exports` 看它們（§6.9、§8）。
- 測試：兩組名稱表互不相同（`ids::tests::the_two_identities_share_nothing`）；這個建置的值等於上表的字面值（`this_build_has_the_documented_literals`，`windows-msi` job 以 `--features release-ids` 跑正式版的那一半，`windows` job 跑開發版的一半）；常駐程序讀設定的路徑是名稱表的值（`startup::tests::the_key_scheme_is_read_from_this_builds_settings_key`）；`pipe_name` 的測試也分兩種身分。
- MSI 只裝正式版身分、**不帶 `timing`** 的建置。
- 兩種身分並存、解除安裝其中一個不影響另一個（真的 MSI，測試 VM，2026-11-21，MSI 0.0.261／0.0.262，D1）：開發版身分（`regsvr32` 手動註冊）與 MSI 裝的正式版同時在，兩個設定檔都註冊著；兩支常駐程序同時在跑（映像路徑各在自己的安裝資料夾、都是 Medium、都沒有視窗），Explorer 同時載著兩個 DLL；開發版在「執行」對話框與記事本都打得出「測試」。無介面解除安裝正式版之後，正式版的資料夾、CLSID 與設定檔的註冊、Run 值、常駐程序都不在（那一版的 `CTF\TIP\{CLSID}` 鍵留著，見 §6.3），開發版常駐程序的 PID 不變、照樣打得出字；重開機後正式版仍都不在、開發版的註冊還在。修正後的 MSI 0.0.264（第 5 時段）重量：兩版並存時，從系統的輸入法選單（點工作列的指示器）點名選「善解」與「善解（開發版）」，記事本各自打得出「測試」（截圖顯示當下選的是哪一個）；解除安裝正式版後正式版連 `CTF\TIP\{CLSID}` 都不在，開發版常駐程序的 PID 不變、照樣打得出字；重開機後正式版（含 `CTF\TIP\{CLSID}`）仍都不在、開發版的註冊還在（重開機後沒有再打字）。封裝 App（Windows 11 的記事本）裡 DLL 不啟動常駐程序（§5.2「誰啟動」），兩版都是先在「執行」對話框（Explorer）打字讓常駐程序起來，記事本才打得出字。

### 6.2 MSI 的內容

- 產品名 `Product/@Name`、`Manufacturer`、`CArp` `DisplayName`/`Publisher` 與 `ids.rs` 設定檔名稱皆統一為「善解輸入法」（開發版「善解輸入法（開發版）」）；每台機器安裝（`perMachine`，要 UAC）；提供 x64 與 ARM64（`windows/installer/shanjie.wxs` 不寫死 `<Package Platform>`，由 `candle -arch x64|arm64` 寫入對應架構並保留 `ProgramFiles64Folder`、`System64Folder` 與 64 位元元件屬性；不支援 32 位元 x86）；除了獨立 MSI（供企業／靜默部署）外，x64 與 ARM64 各另提供自製純 Win32 安裝程式 `bopomola-<版本>-x64-setup.exe`、`bopomola-<版本>-arm64-setup.exe`（不用 WiX Burn，見 §8）。
- 語言：一份 MSI，介面與自訂動作的文字只有繁體中文（`Language` 1028、`Codepage` 950，`light -cultures:zh-TW`）。
- 版本號：唯一來源是建置時的環境變數 `SHANJIE_VERSION`（`MAJOR.MINOR.PATCH`，不超過 MSI 的上限 255.255.65535，和 Mac 版的 `build-app.sh` 同一個變數）；沒給或格式不對，`build-msi.ps1` 失敗。CI 給 `0.0.<run_number>`。
- 升級：`UpgradeCode` 固定、`ProductCode` 每次建置都換（`Product Id="*"`）；`MajorUpgrade`，`Schedule="afterInstallInitialize"`、`AllowSameVersionUpgrades="yes"`；降版被拒絕，顯示固定的一句「這台電腦已經裝了較新版本的善解輸入法。」（`DowngradeErrorMessage`）。量到：新版先開始，接著巢狀跑舊版的移除（`REMOVE=ALL`、`UPGRADINGPRODUCTCODE` 有值），再回到新版裝檔與註冊（§6.5）；降版在 UAC 之前就被擋下，訊息框顯示那一句。
  - CI 的核對不檢查 `RemoveExistingProducts` 的位置（`dark` 反組譯會把它併進 `MajorUpgrade`，而且排程寫錯）；程式審查直接讀建好的 MSI 的表核對過：`RemoveExistingProducts` 是 1501，緊接 `InstallInitialize`（1500）。
- **檔案**（`[安裝資料夾]`；逐一列在 `windows/installer/shanjie.wxs`，每個檔一個元件、KeyPath 在安裝資料夾；`scripts/windows/check-msi.ps1` 裡另有一份預期清單，多一個或少一個都失敗，§6.9）：

  | 位置 | 檔案 |
  |---|---|
  | 根 | `shanjie_tip.dll`、`shanjie-host.exe`、`shanjie-settings.exe`、`shanjie-maintain.exe`、`LICENSE`，加上模組化自包含 Windows App SDK（WinUI 3）執行期檔案（`Microsoft.UI.Xaml.dll`、`*.pri` 等，經 `winui-payload.wxs` 之 `<ComponentGroup Id="WinUIPayload">` 併入；MSI 使用 `<MediaTemplate EmbedCab="yes" CompressionLevel="high" />` LZX:21 壓縮） |
  | `zh-TW\`、`zh-Hant\`、`en-US\`、`Microsoft.UI.Xaml\` | WinUI 3 語系資源與主題檔案（僅白名單這四個子目錄樹，其餘語系一律於建置期剔除並由 `check-msi.ps1` 拒收） |
  | `data\` | `models.tsv` |
  | `data\lexicon\` | `mcbpmf-data.txt`、`overlay-add.tsv`、`sandhi-add.tsv`、`names-add.tsv`、`lexicon-core.sjlx`、`predidx-core.sjpi`、`demote.tsv`、`variant-order.tsv`、`std-exempt.tsv`、`rerank-protect.tsv`、`word-boost.tsv`、`digits.tsv`、`english.tsv`、`mixed-words.tsv` |
  | `data\packs\` | `acg-add.tsv`、`acg-sources.tsv`、`acg.json`、`quotes-add.tsv`、`quotes.json`、`it-add.tsv`、`it-sources.tsv`、`it.json`、`meme-add.tsv`、`meme-sources.tsv`、`meme.json`、`beauty-add.tsv`、`beauty-sources.tsv`、`beauty.json` |
  | `data\lm\` | `data/models.tsv` 列的全部 7 個：`bigram.sjlm`、`classes.sjc`、`kn.sjkn`、`trigram.sjt3`、`trigram-chat.sjt3`、`tinylm.sjtl`、`colloquial.sjlm` |
  | `LICENSES\` | `McBopomofo-MIT.txt`、`data.md`、`name-suggestion-index-BSD-3-Clause.txt`、`colloquial-attribution.tsv`、`MOE-dict-revised-terms.txt`、`MOE-dict-concised-terms.txt`、`CC-BY-SA-4.0-attribution.txt` |

  - 和 Mac 版 `scripts/build-app.sh` 的差別：五個詞包、`data\models.tsv` 與 `english.tsv`（「英文或注音」比較用的計數表，連同 `digits.tsv` 與 `mixed-words.tsv` 由核心自動載入）完整與 Mac 版一致；沒有 Sparkle 的授權檔；`LICENSE` 在根而不在 `LICENSES\`。模型和 Mac 版一樣是全部 7 個：常駐程序載入 `bigram.sjlm` 時連旁邊的辨類、承接與兩個 trigram 表一起載，少了 `classes.sjc` 會載入失敗，少了其他的那一項會默默關掉，解碼結果就和量過的不同（§3.4）。
  - 模型與 `colloquial-attribution.tsv` 的 SHA-256 要符合 `data/*.sha256`（`check-msi.ps1` 核對）。
  - `lexicon-core.sjlx`（主詞庫的預編譯檔，`docs/spec/lexicon-binary.md`）不進版控：`build-msi.ps1 binaries` 另外用 repo 自己的 target 資料夾編評測 CLI `shanjie-eval`，從 `data\lexicon` 建到 `<dir>\bin\lexicon-core.sjlx`（資料，不簽章），`shanjie.wxs` 從那裡裝到 `data\lexicon\`；`check-msi.ps1` 用同一個評測 CLI 從 `data\lexicon` 重建一次，SHA-256 不同就失敗。常駐程序的核心有這個檔就唯讀映射它（Windows 在映射期間不讓人刪除或覆蓋它，升級前先停常駐程序，和模型檔相同）。
  - `predidx-core.sjpi`（主詞庫的預測索引，`docs/spec/prediction-index-binary.md`）同樣不進版控：`build-msi.ps1 binaries` 先核對 `data\lm\bigram.sjlm` 等於 `data\bigram.sjlm.sha256`（缺檔或不符就停），再把 `data\lexicon` 連同剛建好的 `.sjlx` 複製成一個暫存資料夾，用 `shanjie-eval predidx build` 建到 `<dir>\bin\predidx-core.sjpi`（資料，不簽章），`shanjie.wxs` 裝到和 `.sjlx` 相同的 `data\lexicon\`；`check-msi.ps1` 用同一個評測 CLI 從 repo 重建一次，SHA-256 不同就失敗，署名檔的第一段也要列出它。映射期間的規則同 `.sjlx`。
  - `CC-BY-SA-4.0-attribution.txt` 是建置時產生的（`build-msi.ps1`）：內容是 `scripts/build-app.sh` 寫同名檔的那一段，完整保留五個詞包（含 `packs/meme-*` 第一段的三個檔名與 `packs/meme-add.tsv:` 署名段落）與 `english.tsv`，在「Details: data.md.」那一行後面多一段，點名 `shanjie_tip.dll`、`shanjie-host.exe`、`shanjie-maintain.exe` 與 `installer-ca.dll` 靜態連結進來的 Rust 套件（`windows`、`windows-core`、`windows-sys` 與它們用到的其他 `windows-*` 套件、標準函式庫，MIT 或 Apache-2.0），並註明 `shanjie-settings.exe` 以 C++/WinRT 與 Windows App SDK（WinUI 3 模組化自包含）建置且靜態連結 Rust 設定後端，最後接 name-suggestion-index 的聲明全文；文字裡出現 Sparkle 就失敗。`check-msi.ps1` 解析第一段（到「are licensed」為止）的檔名，必須剛好是這 23 個（`build-app.sh` 那一段列的全部檔名），並檢查內文含 `packs/meme-add.tsv:` 署名段落（含 Fandom 迷因 Wiki、PTT 鄉民百科與 Wikipedia 署名）。`LICENSES/data.md` 兩個平台共用。
- **安裝位置不能改、只有系統管理員能寫**：安裝資料夾的目錄 Id 含小寫字母（私有屬性，命令列改不到），介面沒有「瀏覽」；帶安裝資料夾的目錄 Id、`TARGETDIR`、`ProgramFiles64Folder` 這類屬性也不改位置（真的 MSI，測試 VM 驗收符合，I1）。資料夾繼承 Program Files 的 ACL，安裝程式不改 ACL；只有系統管理員能寫（真的 MSI，測試 VM 驗收符合，I1）。已知限制：資料夾在安裝前就存在時，安裝程式不重設它的 ACL；只有系統管理員能預先建它。
- **介面**：WiX 內建的歡迎、確認、進度、完成與維護歡迎頁，加兩頁自己的：「修復或移除」（只有「修復」「移除」，沒有「變更」：沒有功能可選）與「要保留什麼」（兩個勾：「保留設定」與「保留選字記憶」，§6.7）。不引用 `WixUI_Common`（它帶進來的自訂動作與 DLL 不能出現在套件裡），頁面用到的圖示是 WixUIExtension 內建的（WiX 的頁面自己會帶進來）；橫幅與歡迎／完成頁的點陣圖是善解自己的：`windows/installer/assets/banner.bmp`（493×58）與 `dialog.bmp`（493×312），由 `scripts/windows/gen-msi-bitmaps.py` 用和 `shanjie.ico` 同一個印章「解」與朱紅配色產生，產生器與兩個 BMP 都進版控、重跑逐位元組相同。`shanjie.wxs` 以兩個 `WixVariable`（`WixUIBannerBmp`、`WixUIDialogBmp`）覆寫 WixUIExtension 的預設圖，x64、ARM64 兩種 MSI 相同；不自己定義 `WixUI_Bmp_Banner`、`WixUI_Bmp_Dialog` 兩個 Binary（會和 WiX 的重複，連結失敗 LGHT0091）。`check-msi.ps1` 核對 Binary 表的這兩列和版控的兩個檔逐位元組相同（§6.9）。沒有授權頁、選資料夾頁、功能樹、`MsiRMFilesInUse`（重新啟動管理員關著，用不到）。有 WiX 的 `FilesInUse` 頁（§6.5）。
  - 連結時僅針對每機開始功能表捷徑精準傳入 `-sice:ICE43 -sice:ICE57`（原因：WiX 3.14 `darice.cub` 不分 per-machine／per-user 一律將 `ProgramMenuFolder` 歸類為使用者目錄，使得 `InstallScope="perMachine"` 且零 HKCU 登錄列之非通告捷徑觸發 `LGHT0204: ICE43` 與 `ICE57`）；`-Arch arm64` 另僅傳入 `-sice:ICE80`（WiX 3.14 `darice.cub` 早於 ARM64 套件規範，對 `-arch arm64` 下的 `Win64="yes"` 元件與 `ProgramFiles64Folder` 觸發 `ICE80`，由 `check-msi.ps1 -Arch arm64` 獨立驗證 `PID_TEMPLATE`（`Arm64;1028`）、`Win64="yes"` 與 PE `AA64` 機器碼）。出貨建置絕不使用 `-sval` 或擴大 `-sice:` 清單，並由 `check-msi.ps1` 的封閉世界白名單完整承接覆蓋面（§6.9）。其餘所有 ICE 驗證照跑，僅允許同版號升級的 `ICE61` 警告；`build-msi.ps1` 在未帶 `-SkipValidation` 時，若 `light` 輸出任何非 `ICE61` 的 `ICE\d+` 警告（含 `ICE63`/`ICE64`/`ICE69`/`ICE91`）即失敗。
  - 完成頁的固定文字「善解輸入法已經裝好。已經開著的 App 切一次輸入法就能用。」只在 `NOT Installed`（全新安裝與升級）時顯示；同一頁在移除與修復結束時不顯示這句（WiX 的 `OptionalText` 控制項，`check-msi.ps1` 核對條件）。量到：註冊前就開著的記事本，在常駐程序已經跑著時，切到善解就打得出字；記事本是封裝 App，自己不會啟動常駐程序（§5.2）。完成頁文字與修復完成頁：待驗收（I1、U4）。
- **不讓 MSI 自我修復、不留使用者可寫的入口**：沒有通告（advertised）捷徑；全套件僅於 `CSettings` 的 `<File Id="FSettings">` 下建立唯一一個每機非通告開始功能表捷徑（`%ProgramData%\Microsoft\Windows\Start Menu\Programs\善解輸入法設定.lnk`，`Id="StartMenuSettings"`、`Directory="ProgramMenuFolder"`、`Target="[#FSettings]"`、`WorkingDirectory="InstallDir"`、無參數、無自訂圖示、隨解除安裝自動移除，`ProgramMenuFolder` 無 `Name` 覆寫亦無子目錄或子元件）；沒有 Class、Extension、SelfReg、`CopyFile`/`IniFile`/`RemoveIniFile`/`Environment`/`ServiceInstall`/`ServiceControl`/`LockPermission`/`Permission`/`ShortcutProperty`/`Icon`/`ProgId`/`MIME`/`Verb`/`TypeLib`/`AppId`/`PublishComponent`/`ReserveCost`/`Registry` 等禁用項目；每個元件皆明確 `Win64="yes"` 且位於 `InstallDir` 子樹下，KeyPath 在安裝資料夾或 HKLM（僅 `CRun` 與 64 位元 `CArp` 兩個元件寫入 HKLM 登錄值，其中 `CArp` 寫入 8 列 ARP 項目）；沒有 HKCU 的 Registry 項目；沒有安裝資料夾以外的 `RemoveFile`、`RemoveFolder`、`CreateFolder`。
- **屬性與啟動條件**：`ALLUSERS=1`、不定義 `MSIINSTALLPERUSER`、`<Package>` 的 `Platform` 依建置目標為 `x64` 或 `arm64` 且 `InstallPrivileges="elevated"`；`MSIRESTARTMANAGERCONTROL=Disable`、`REBOOT=ReallySuppress`（§6.5）、`ARPSYSTEMCOMPONENT=1`（隱藏 MSI 內建 ARP 項目改由 `CArp` 登記 `shanjie-maintain.exe`，§8）；`KEEPSETTINGS`、`KEEPMEMORY` 公開且 Secure、Property 表沒有值（§6.7）；`SecureCustomProperties` 只有這兩個與升級用的屬性（明確排除 `ALLUSERS`、`MSIINSTALLPERUSER`、`ProgramMenuFolder`、`InstallDir`）。啟動條件 `Installed OR (ALLUSERS="1" AND MSIINSTALLPERUSER<>1)`：同時擋下命令列傳入 `ALLUSERS=""`／`ALLUSERS=2`／`ALLUSERS=0` 或 `MSIINSTALLPERUSER=1`（防止將 `ProgramMenuFolder` 導向使用者可寫的 `%APPDATA%` 或產生混合安裝），已安裝的產品永遠能修復或移除，訊息是「善解輸入法只能裝給這台電腦的所有使用者，不能只裝給目前的使用者。」帶 `ALLUSERS=""` 回 1603 拒裝：待驗收記錄（I1）。

### 6.3 註冊與輸入法清單

- 註冊：系統身分的延後動作，用 System32 的 `regsvr32 /s "<DLL>"` 對裝好的 DLL 呼叫 `DllRegisterServer`（§3.2）；解除安裝用 `regsvr32 /s /u`。不直接寫 TSF 的登錄；`regsvr32` 是視窗子系統程式，一律帶 `/s`。
- **不替使用者加進輸入法清單**，不呼叫 `InstallLayoutOrTip`。量到（開發版 DLL 以系統管理員身分 `regsvr32`，設定檔註冊成預設啟用）：

  | 時點 | `IsEnabledLanguageProfile` | `GetProfile` 的旗標 | `EnumEnabledLayoutOrTip` 那一列的旗標 | 切換清單 |
  |---|---|---|---|---|
  | 只註冊 | 1 | 0x2 | 0x0 | 有 |
  | `InstallLayoutOrTip` 加入後 | 1 | 0x3 | 0x0 | 有 |
  | `InstallLayoutOrTip` 拿掉後 | 0 | 0x3 | 0x2 | 沒有 |

  只註冊、還沒加入之前，善解已經在這位使用者的切換清單裡，Win+Space 切得過去。MSI 以系統身分註冊時結果相同（真的 MSI，測試 VM 驗收符合：裝完切換清單有善解，重新登入後直接打得出字；I1、I3）。其他使用者也一樣（真的 MSI，測試 VM，2026-11-21，MSI 0.0.261／0.0.262，U7）：裝好之後才第一次登入的第二個帳號（一般使用者），按一次 Win+Space 就切到善解（工作列從微軟注音的「英 ㄅ」變成「繁體」），在「執行」對話框打得出「測試」；完整介面升級之後再登入，同樣切得過去、打得出字。安裝程式不碰任何使用者的清單。解除安裝後正式版的 CLSID、InprocServer32 與 zh-TW 設定檔鍵不在，重開機後也不在（同一時段，D1）；`HKLM\SOFTWARE\Microsoft\CTF\TIP\{CLSID}` 與兩個子鍵卻留著（那時的取消註冊沒呼叫 `Unregister`，§3.2）；修正後的 MSI 0.0.264 在第 5 時段量到解除安裝與重開機後這個鍵也不在（U6）；切換清單本身沒有直接讀到：驗收工具讀的兩個值（`Get-WinUserLanguageList` 的清單裡有沒有這個設定檔、`IsEnabledLanguageProfile`）在沒裝的乾淨機器、裝好之後、連從沒註冊過的設定檔都是同一組答案（不在清單、enabled=1），分不出裝了沒有，所以清單以 Win+Space 切得過去、打得出字為準。沒有繁體中文語言的帳號沒量；清單裡沒看到善解時，使用者要自己加（說明在 `docs/windows/install.md`）。

### 6.4 登入時預先啟動，與裝完不用登出

- **Run 值**：`HKLM\Software\Microsoft\Windows\CurrentVersion\Run` 的值 `Shanjie`，內容 `"C:\Program Files\Shanjie\shanjie-host.exe" --resident --logon`（MSI 的 Registry 表，KeyPath 在 HKLM）。量到：重開機後由 Explorer 以登入者、Medium 啟動，父程序 Explorer，約在開機後 13 秒。安裝後 Windows 自己跳一則通知「現在已設定 probe-host 以在您登入時執行…」，顯示的是 exe 的檔名；真的 MSI 顯示的是 `shanjie-host`（推論，待驗收）。
- **`--logon`**（§5.2）：先問這位使用者的輸入法清單有沒有善解，沒有就直接結束，不載模型、不建 pipe。註冊之後這個值是 1，用 `InstallLayoutOrTip` 把善解從清單拿掉後是 0（量到，§6.3）；真的 MSI 在測試 VM 驗收符合（I3）：把善解從清單拿掉後再登入，沒有常駐程序留著。所以意思是「使用者自己拿掉了就不留」；沒拿掉的每位使用者，每次登入都有一支常駐程序（私有記憶體約 300 MB，§5.11）。
- **完成頁啟動**：完成頁的「完成」鈕啟動常駐程序，裝完不用登出。
  - 動作 `StartHost`：執行檔型（type 34）自訂動作，`Directory` 是安裝資料夾，命令列 `"[#FHost]" --resident --logon`，`Return="asyncNoWait"`，不排進任何序列；只由 `ExitDialog` 的 `Finish` 鈕的 `DoAction` 觸發，條件 `NOT Installed`（全新安裝與升級成立；修復與維護模式不成立；失敗與取消走別的頁）。
  - 量到：完成頁觸發的 DLL 型動作直接啟動程序，雙擊安裝與完整介面升級時是登入者、Medium。執行檔型動作在同一條路上也是這樣（真的 MSI，測試 VM 驗收符合，I2：登入者、Medium、父程序 msiexec、工作目錄是安裝資料夾、沒有視窗；安裝前就開著的記事本與新開的記事本都打得出字）。
  - 從已提升的命令列跑完整介面時，啟動出來的程序是 High，常駐程序的自我檢查（§5.2）讓它結束：推論，待驗收（I4）。量到的是立即動作與模擬動作直接啟動，在已提升的 `/qn`、`/passive`（工作階段 0）下是 High、工作階段 0。
  - 基本介面與無介面的安裝（`/qb`、`/passive`、`/qn`、部署工具）沒有完成頁，不啟動：下次登入由 Run 值啟動；在那之前，一般的桌面程式第一次打字時會啟動它（§5.2）。
  - 不做「請桌面的 Explorer 代為啟動」：量到那樣啟動出來的程序在每條路上都是登入者、Medium，但它讓提升權限的程序使用一般權限程序回傳的 COM 物件。
- UAC 關掉（`EnableLUA=0`）的機器上每個程序都是 High，常駐程序的自我檢查會讓它結束，善解在那樣的機器上不能用（推論，已知限制）。

### 6.5 檔案被占用，與升級

DLL 幾乎一定被 explorer 等程序載著。設定：Property 表 `MSIRESTARTMANAGERCONTROL=Disable`、`REBOOT=ReallySuppress`；Dialog 表有 WiX 的 `FilesInUse`、沒有 `MsiRMFilesInUse`。

**有視窗的 App 載著 DLL 時，Windows 會跳出它內建的「檔案使用中」視窗**（真的 MSI，測試 VM 量到：從設定頁解除安裝、記事本打過字）：標題是產品名（量到時是「善解」，現在是「善解輸入法」），內文「繼續安裝之前應先關閉下列應用程式:」，清單列出那個 App（例如「*測試 - 記事本」），按鈕「取消」「重試」「略過」。原因：`MSIRESTARTMANAGERCONTROL=Disable` 讓 Windows Installer 改用它內建的檢查（verbose log：`RESTART MANAGER: Disabled by MSIRESTARTMANAGERCONTROL property; Windows Installer will use the built-in FilesInUse functionality.`），它列出用到善解、找得到視窗的程序。按「略過」照常繼續：不關任何程式，被占用的檔案照下面的方式處理。這個視窗是預期的行為，安裝說明教使用者按「略過」。

- 基本介面（`/qb`、`/passive`、設定頁的解除安裝）用 Windows 自己畫的那個框；完整介面（雙擊安裝或升級、維護精靈）改用套件裡名為 `FilesInUse` 的頁，所以套件放了 WiX 的那一頁（標題「檔案使用中」，按鈕「結束」「忽略」「重試」；按「忽略」照常繼續）。量到（測試 VM，新 MSI）：雙擊升級與維護精靈的移除都出現這一頁，升級時兩次，log 沒有 2803。量到（測試 VM）：套件沒有這一頁時，完整介面在同樣情況下跳兩次「錯誤碼為 2803」（log：`Dialog View did not find a record for the dialog`），按確定後照常完成。
- 升級也會跳：`/qb` 升級時跳兩次（裝新版一次、移除舊版一次），略過兩次後照常完成（結束碼 0）。沒有視窗的程序（例如 explorer）載著 DLL 時不跳。
- 修復也會跳（完整介面修復走的是基本介面的進度框，跳的是 Windows 自己的框）。

量到（假安裝檔；占用檔案的是沒有視窗的 `rundll32`，所以上面那個視窗沒有出現；載著 DLL 的程序在每一列都還在、PID 不變）：

| 動作 | 對話框 | 結果 | 結束碼 |
|---|---|---|---|
| 解除安裝：基本介面 | 沒有 | 安裝資料夾當場不見 | — |
| 解除安裝：`/x /qn` | 沒有 | 同上；機器沒有自己重開 | **0**（不是 3010） |
| 解除安裝：完整介面「修改 → 移除」 | 沒有；完成頁沒有重開機提示 | 同上 | — |
| 升級：`/i 新版 /qn` | 沒有 | 只有一筆新版本；**磁碟上的 DLL 當場就是新版** | 0 |
| 升級：完整介面 | 沒有 | 同上 | — |

- 被占用的檔被搬到 `C:\Config.Msi\*.rbf`，重開機時（`PendingFileRenameOperations`）刪的是那個搬走的檔，不是安裝路徑。所以：安裝資料夾當場清空；新開的 App 載到新版；解除安裝後不重開機就重裝沒有問題（量到：重裝再重開機後，檔案、註冊、Run 值都在）。
- **無介面解除安裝在檔案被占用時結束碼是 0，不是 3010**（量到：上表）。
- 有視窗的 App（記事本）占用檔案時也一樣（真的 MSI，測試 VM，2026-11-21，MSI 0.0.261／0.0.262，U7）：記事本載著 DLL 時雙擊升級，「檔案使用中」頁出現兩次，各按「忽略」；升級後「程式和功能」只有一筆新版，磁碟上的 DLL 與 exe 當場是新版那一組的雜湊，記事本的 PID 不變、沒存檔的字還在，機器沒有重開，設定的測試值還在，沒有出現保留設定的問話。降版：UAC 之前就跳出「這台電腦已經裝了較新版本的善解。」，新版還在。基本介面的升級見上（跳兩次 Windows 自己的框）。
- 已經載著舊 DLL 的 App 用舊的，直到它重開。線上協定版本有變的那一版，這些 App 會收到 `Refuse { 1 }`、只有英文，到重開 App 為止（§5.3、§5.6）。
- 升級時不取消註冊（新版用同一組 GUID 與路徑重新註冊）：量到巢狀的舊版移除裡取消註冊沒跑、新版有註冊。修復或升級失敗還原時也不取消註冊（`RegisterRollback` 的條件）。
- 升級時舊版常駐程序由 `KillHost` 結束（§6.7）；還載著 DLL 的 App 可能在它之後又把常駐程序啟動起來，那一支活到登出，exe 照「檔案被占用」處理。量到的兩次都沒有發生（測試 VM，2026-11-21，MSI 0.0.261／0.0.262）：記事本載著 DLL 時完整介面升級，按「完成」之前沒有常駐程序，按了之後是完成頁啟動的那一支新的（Medium，父程序是安裝的 msiexec）；Explorer 載著 DLL 時無介面解除安裝，之後沒有正式版的常駐程序。

### 6.6 自訂動作

出貨的 MSI 裡就是這些，一列不多一列不少（`check-msi.ps1` 逐列比對，§6.9）：

| Id | 種類 | 排在 | 條件 | 失敗時 |
|---|---|---|---|---|
| `AskKeep` | DLL `installer-ca`，立即 | `InstallValidate` 之後 | `REMOVE="ALL" AND NOT UPGRADINGPRODUCTCODE AND (UILevel=3 OR UILevel=4) AND KEEPSETTINGS="" AND KEEPMEMORY=""` | 中止（只有使用者按取消時；自己出錯不算失敗，§6.8） |
| `SetKEEPSETTINGS` | 設定屬性（值 `1`） | `AskKeep` 之後 | `KEEPSETTINGS<>"0"` | — |
| `SetKEEPMEMORY` | 設定屬性（值 `1`） | `SetKEEPSETTINGS` 之後 | `KEEPMEMORY<>"0"` | — |
| `UnregisterRollback` | `regsvr32 /s "[#DLL]"`，rollback，系統 | `Unregister` 之前 | 同 `Unregister` | 忽略 |
| `Unregister` | `regsvr32 /s /u "[#DLL]"`，延後，系統 | `RemoveFiles` 之前 | `REMOVE="ALL" AND NOT UPGRADINGPRODUCTCODE` | 忽略（取消註冊失敗不該讓產品移除不掉） |
| `SetKillHost` | 設定屬性（值 `[#常駐程序]`，給 `KillHost` 當參數） | `KillHost` 之前 | 同 `KillHost` | — |
| `KillHost` | DLL，延後，系統 | `Unregister` 之後、`RemoveFiles` 之前 | `REMOVE="ALL" OR REINSTALL<>""`（升級移除舊版時、修復時也做） | 忽略 |
| `RegisterRollback` | `regsvr32 /s /u "[#DLL]"`，rollback，系統 | `Register` 之前 | `NOT Installed AND NOT WIX_UPGRADE_DETECTED` | 忽略 |
| `Register` | `regsvr32 /s "[#DLL]"`，延後，系統 | `InstallFiles` 之後 | `NOT REMOVE="ALL"`（安裝、修復、升級裝新版時） | **中止並 rollback**（註冊失敗而安裝照樣成功，就是裝了卻沒有輸入法） |
| `DeleteSettings` | DLL，延後，模擬、`TerminalServerAware` | `DeleteMemory` 之前 | `REMOVE="ALL" AND NOT UPGRADINGPRODUCTCODE AND KEEPSETTINGS="0"` | 忽略 |
| `DeleteMemory` | DLL，延後，模擬、`TerminalServerAware` | `DeleteSettings` 之後、`InstallFinalize` 之前（最後一個延後動作） | `REMOVE="ALL" AND NOT UPGRADINGPRODUCTCODE AND KEEPMEMORY="0"` | 忽略 |
| `StartHost` | 執行檔型（type 34），不等待 | 不在序列裡；只由完成頁的「完成」鈕觸發（§6.4） | `NOT Installed` | 忽略（不等待） |

- 序列裡這幾段各自連續：`InstallValidate`、`AskKeep`、`SetKEEPSETTINGS`、`SetKEEPMEMORY`；`UnregisterRollback`、`Unregister`、`SetKillHost`、`KillHost`、`RemoveFiles`；`InstallFiles`、`RegisterRollback`、`Register`；`DeleteSettings`、`DeleteMemory`、`InstallFinalize`（`check-msi.ps1` 核對）。
- **都排在 `InstallValidate` 之後**：量到走「修改 → 移除」時，`InstallValidate` 之前 `REMOVE` 是功能名（`Main`），之後才是 `ALL`。
- `regsvr32` 的路徑是 `"[System64Folder]regsvr32.exe"`；`[#檔案 Id]` 在移除時解得出路徑（量到：移除時 `DllUnregisterServer` 有被呼叫）。
- `KillHost` 沒有 rollback：解除安裝失敗還原後，一般桌面程式下一鍵會重新啟動常駐程序；有套件身分的 App 要等重新登入。已知限制。
- `DeleteSettings` 與 `DeleteMemory` 都沒有 rollback：`DeleteMemory` 接在 `DeleteSettings` 之後，是最後一個延後動作；不用 commit 型動作（系統政策關掉 rollback 時 commit 動作不會跑）。
- **通則**：
  - 任何自訂動作都不執行主控台程式。
  - 系統身分的動作不讀、不寫、不刪使用者可寫的位置。
  - 除了 `StartHost`（由完成頁的一個按鈕觸發）之外，自訂動作只排在 `InstallExecuteSequence`；`InstallUISequence` 沒有自訂動作。
  - 延後動作的參數只有安裝好的檔案路徑；不帶其他路徑或鍵名。
  - 「模擬」的動作實際是誰，看誰啟動安裝（量到：雙擊安裝、`/qb`、`/passive`、修復是使用者、Medium；設定頁「解除安裝」與已提升的命令列是使用者、High；系統身分的排程工作是 SYSTEM；模擬動作沒有執行緒權杖，跑在以使用者權杖啟動的自訂動作宿主裡，`RegOpenCurrentUser` 寫到互動使用者的 hive）。所以 `DeleteSettings` 與 `DeleteMemory` 發現自己的權杖是 SYSTEM、LocalService 或 NetworkService 時什麼都不做。
  - 自訂動作 DLL 在執行序列從 `C:\Windows\Installer\MSI*.tmp` 載入（量到），在介面序列從 `%TEMP%` 載入（量到）。真的 MSI（測試 VM，2026-11-21，MSI 0.0.261／0.0.262，S1）：未提升的 `/x /passive` 問話出現時，載著自訂動作 DLL 的是使用者身分、High 的 msiexec，DLL 在 `C:\Windows\Installer\MSI*.tmp`，那個程序沒有載入 `shanjie_tip.dll`；log 記 `AskKeep: front already`，勾著不動解除安裝，結束碼 0、設定保留。

### 6.7 解除安裝的兩個選項

- 屬性 `KEEPSETTINGS`、`KEEPMEMORY`（公開、Secure），值只認 `0` 與 `1`。Property 表不寫預設值：沒定義＝命令列沒給。問完（或沒問）之後，`SetKEEPSETTINGS`、`SetKEEPMEMORY` 把不是 `0` 的設成 `1`（量到：`abc` → 1、`0` → 0、沒給 → 1；Property 表不放預設值時，「沒給」和「給了 1」分得出來）。
- 完整介面的頁面按「下一步」時明確寫入 `0` 或 `1`；MSI 的勾選框沒勾是「沒定義」，所以兩個勾選框分別綁 `KEEPBOX` 與 `KEEPMEMBOX`（預設皆為 `"1"`），按下一步時明確寫入 `KEEPSETTINGS` 與 `KEEPMEMORY`（`"1"` 或 `"0"`）。
- 兩個勾分別為「保留設定」（`KEEPSETTINGS`）與「保留選字記憶」（`KEEPMEMORY`），預設皆勾著。
- **問的地方，共兩處**：
  1. 完整介面的「修改 → 移除」：維護精靈多一頁「要保留什麼」，放勾選框；`AskKeep` 不跑（`UILevel` 5）。
  2. 基本或精簡介面的解除安裝：`AskKeep` 問一次，按「取消」就中止解除安裝。
- **每條路問不問**：

  | 路 | 問不問 | 依據 |
  |---|---|---|
  | 設定頁的「解除安裝」；未提升的 `/x /qb` | 問（`UILevel` 3） | 量到 |
  | 程式和功能的「解除安裝」 | 問（`UILevel` 3；用戶端是 explorer） | 真的 MSI 量到（先「您確定要從電腦解除安裝」，再 UAC） |
  | 不帶介面參數的 `msiexec /x` | 問（`UILevel` 3；先 Windows Installer 的「您確定要解除安裝這個產品嗎？」，再 UAC） | 真的 MSI 量到 |
  | 未提升的 `/x /passive` | 問（`UILevel` 也是 3，和 `/qb` 分不出來）；要無人值守用 `/qn` | 量到（真的 MSI 也是） |
  | 已提升的 `/x /qn`；沒有互動桌面的 `/passive`、`/qb`（例如系統身分的排程工作） | 不問（`UILevel` 2），都保留 | 量到 |
  | 命令列給了 `KEEPSETTINGS` 或 `KEEPMEMORY` | 不問，照給的值 | 真的 MSI 量到（`/passive KEEPSETTINGS=1` 保留、`/qb KEEPSETTINGS=0` 刪掉、`/qn KEEPSETTINGS=abc` 保留） |
  | 完整介面帶 `REMOVE=ALL`（`msiexec /i <msi> REMOVE=ALL`） | 推論：不問、保留（`UILevel` 5 不跑 `AskKeep`，顯示的是 WiX 的 `ResumeDlg` 而不是維護精靈） | 沒量 |
  | 升級時移除舊版 | 不問，都保留 | 量到（`UPGRADINGPRODUCTCODE` 有值） |
  | 「修改 → 移除」 | 在多的那一頁問 | 量到（取消勾 → `KEEPSETTINGS=0` 帶到延後動作） |
  | 精簡介面（`/qr`，`UILevel` 4） | 條件有涵蓋 | 沒量、這一版也不驗；`AskKeep` 出錯時照都保留處理 |

  winget 用哪一種沒量（推論：winget 對 MSI 的預設是 `/passive`，那樣 `winget uninstall` 會停在問話視窗等人按）。完整介面的「要保留什麼」頁的兩個勾預設勾著，會蓋掉命令列給的 `KEEPSETTINGS` 與 `KEEPMEMORY`（推論，沒量）。
- **「保留設定」的效果**：值是 `0` 時，`DeleteSettings` 刪掉執行解除安裝的那個使用者的 `HKCU\Software\Shanjie`（包含所有設定值與 `AppProfiles`／`Update` 子機碼，§5.2、§7）；值是 `1` 時留著。其他使用者的設定碰不到，留著。一般帳號請另一個管理員帳號過 UAC 時（真的 MSI，測試 VM，2026-11-21，MSI 0.0.261／0.0.262，O1）：一般帳號執行 `/x /qb KEEPSETTINGS=0`、在 UAC 輸入管理員的密碼，結束碼 0，被刪的是**那個一般帳號**的 `HKCU\Software\Shanjie`，管理員帳號的還在。量的時候管理員帳號沒有登入桌面。
- **不論哪個選項，解除安裝一律清掉**：檔案與資料夾（含 `shanjie-maintain.exe`）、每機開始功能表捷徑（`%ProgramData%\Microsoft\Windows\Start Menu\Programs\善解輸入法設定.lnk`）、TSF 註冊（含 `CTF\TIP\{CLSID}`，第 5 時段量到，§3.2）、Run 值、64 位元「已安裝的應用程式」登錄項目（`CArp`）、正在跑的正式版常駐程序（`KillHost`）。
- **「保留選字記憶」的效果**：值是 `0` 時，`DeleteMemory` 清除執行解除安裝之使用者的 `%LOCALAPPDATA%\Shanjie\learning`（固定三檔 `learning.tsv`、`learning.tsv.tmp`、`learning.tsv.corrupt`）與 `%LOCALAPPDATA%\Shanjie\host.lock`，並在目錄為空時移除 `learning` 與 `Shanjie`；值是 `1` 時留著。不影響其他使用者，也不影響 Windows 備份或陰影複製中的歷史副本。
- **不刪**：常駐程序在 HKCU 留下的 WER 排除項（以檔名 `shanjie-host.exe` 登記，§5.2），以及使用者自行放在 `%LOCALAPPDATA%\Shanjie\` 內非白名單的檔案。
- **`KillHost`**（常駐程序沒有結束指令，會活到登出）：結束映像完整路徑（`QueryFullProcessImageNameW`，ASCII 字母不分大小寫）等於參數那個路徑的每一個程序，所有工作階段都算；不用檔名比對，因為開發版身分的常駐程序也叫 `shanjie-host.exe`。查路徑與結束用同一個 handle（`PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE`）。查映像路徑的緩衝是 1024 個 UTF-16 單位，更長的路徑查不到、不結束。修復時也跑：修復會把執行中的 `shanjie-host.exe` 搬到 `C:\Config.Msi` 再放新檔，之後那支程序的映像路徑變成搬過去的名字，解除安裝時就比對不到。量到（測試 VM，修復時只在移除時跑的那一版）：常駐程序在跑時修復（結束碼 3010）再解除安裝，`KillHost` 記 `ended 0`，產品移除了、常駐程序還在（只放英文直通），安裝資料夾留到重開機後剩一個空資料夾。

### 6.8 `installer-ca`（自訂動作的 DLL）

Rust、`cdylib`、靜態 CRT，四個匯出函式（`windows/installer-ca`）：

| 匯出 | 做什麼 | 參數 |
|---|---|---|
| `AskKeep` | 問話（雙勾原生對話框），寫 `KEEPSETTINGS` 與 `KEEPMEMORY` | 沒有（讀寫 MSI 屬性） |
| `KillHost` | 結束正式版的常駐程序 | 常駐程序的完整路徑（`CustomActionData`，必須是 `X:\…\shanjie-host.exe`，否則什麼都不結束） |
| `DeleteSettings` | 刪 `HKCU\Software\Shanjie` | 沒有 |
| `DeleteMemory` | 刪使用者的 `%LOCALAPPDATA%\Shanjie\learning`（白名單三檔）與 `host.lock` | 沒有 |

- 每個匯出函式都包 `catch_unwind`，panic hook 在第一次進入時裝（什麼都不印；DLL 沒有 `DllMain`）。`KillHost`、`DeleteSettings`、`DeleteMemory` 出錯時記進 MSI 的 log、回成功，不讓解除安裝因為它們失敗。log 只有固定的 ASCII 字與數字，絕不記錄路徑、使用者名或 SID。
- **本機驗證**：這個 crate 是 workspace 成員，在 macOS 與 Linux 上編成空的（和 `shanjie-host` 同一個做法），純規則（`DLGTEMPLATE` 對齊與控制項、對話框回答四組合、`ProfileImagePath` 展開與拒絕、路徑比較、設定機碼與記憶目錄層）的測試在 CI 的 Linux `debug` job 跑（本機 macOS 的 `make test-rust` 也跑）；`windows-msi` job 另跑 Windows 的那一份。
- **`AskKeep`**：
  - 以純 Rust 建構 4-byte 對齊之記憶體內 `DLGTEMPLATE` 搭配 `DialogBoxIndirectParamW`（`user32.dll`，不需 `comctl32.dll` 執行時載入）：標題「善解輸入法」、靜態說明文字、兩個預設勾選之 `BS_AUTOCHECKBOX`（「保留設定」、「保留選字記憶」）、兩顆按鈕（「解除安裝」、「取消」），無輸入框、無超連結、不呼叫 `ShellExecute`。
  - 狀態存於 `thread_local!`（以 `HWND` 比對、不放原始指標進視窗資料），`DlgProc` 外包 `catch_unwind`；呼叫前啟用 DLL 內嵌的 ComCtl v6 manifest（資源 2）啟用內容使原生控制項套用現代外觀，建立時以 `ImmAssociateContextEx(hwnd, NULL, IACE_CHILDREN)` 關閉輸入法，並保留計時器觸發之 `CLIENTPROCESSID`＋500 ms `WM_NULL` 探測＋`AttachThreadInput` 前景機制。任何失敗或 panic 一律 fail-closed 保留兩者（不改寫屬性，由 `SetKEEPSETTINGS`／`SetKEEPMEMORY` 正規化為 `1`）。
  - 權杖是 SYSTEM、LocalService、NetworkService，在工作階段 0，或視窗站不是互動的：不顯示，都保留。只有使用者按「取消」／Esc／關閉鈕才回 `ERROR_INSTALL_USEREXIT`。
- **`DeleteSettings`**：用 `RegOpenCurrentUser` 開使用者的 hive，路徑是名稱表的常數（`Software\Shanjie`）；不跟隨登錄連結：每一層都用 `REG_OPTION_OPEN_LINK` 開出 handle，是連結就只刪連結本身；往下列舉與刪除（`NtDeleteKey`）都經過同一個 handle，不先查名稱再刪；不用 `RegDeleteTree`。往下最多 32 層、每層最多 4096 個子機碼，超過的留著、log 記「not all deleted」（程式只寫一層）。行程權杖或（若有）執行緒權杖是 SYSTEM、LocalService、NetworkService，或查不到權杖時，什麼都不做（量到：SYSTEM 身分的排程工作裡，模擬動作就是 SYSTEM，§6.6）。連結的行為（真的 MSI，測試 VM 驗收符合，L1）：`HKCU\Software\Shanjie` 本身是連結、或連結放在子機碼時，以 `KEEPSETTINGS=0` 解除安裝後被指向的機碼與值都還在。
- **`DeleteMemory`**：維持 6-DLL 靜態匯入白名單，不連結 `shell32.dll` 或 `ole32.dll`。拒絕 SYSTEM／LocalService／NetworkService 或不可讀權杖並取 `TokenUser` SID；以 `RegGetValueW(..., RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND)` 讀取 `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList\<user_sid>\ProfileImagePath`，僅對開頭 `%SystemDrive%` 用 `GetSystemWindowsDirectoryW` 前兩字元展開（拒絕其他 `%`、`..`、`.`、`/`、NUL、UNC 或裸磁碟機根目錄）。以 `ntdll::NtOpenFile` 逐層開啟 `\??\<profile_root>` → `AppData` → `Local` → `Shanjie` → `learning`（皆帶 `FILE_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT`；`Shanjie` 與 `learning` 另帶 `DELETE` 且不含 `FILE_SHARE_DELETE` 釘住），每層（含 profile root）驗證 `FILE_TYPE_DISK`、`DIRECTORY`、`!REPARSE_POINT`，`Shanjie` 與 `learning` 嚴格驗證 `Owner SID == TokenUser`（不接受 SYSTEM 或 Administrators）。於釘住目錄 handle 下對固定四檔（`learning.tsv`、`learning.tsv.tmp`、`learning.tsv.corrupt`、`host.lock`）以 `NtOpenFile(..., FILE_NON_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT)` 驗 `FILE_TYPE_DISK`、`!DIRECTORY`、`!REPARSE_POINT`、`nNumberOfLinks == 1` 與嚴格 `Owner == TokenUser` 後以 `FileDispositionInfoEx`（退回 `FileDispositionInfo`）刪除，再透過釘住 handle 嘗試移除空的 `learning` 與 `Shanjie`。
- **載入 DLL 的規則**：沒有 delay-load；不呼叫 `SetDefaultDllDirectories`（它改的是自訂動作宿主整個程序的狀態）。靜態匯入只能是 `msi`、`kernel32`、`user32`、`advapi32`、`imm32`、`ntdll` 與 API set（`check-msi.ps1` 寫死這份名單）。

### 6.9 建置與 CI 的核對

- 建置在一支腳本 `scripts/windows/build-msi.ps1`（CI 與發版 workflow 都呼叫；它與 `check-msi.ps1`、`check-setup.ps1` 皆存成單一 UTF-8 加 BOM、LF 換行、用 pwsh 7 跑），分三個階段，中間留給簽章：
  - `binaries -Out <資料夾> [-Arch x64|arm64] [-Timing]`：讀取 `SHANJIE_VERSION`（並依 `shanjie.wxs` 設定預設 `SHANJIE_PRODUCT_NAME`），以 `release-ids` 編譯四個 Rust 產物套件（`shanjie-tip`、`shanjie-host`、`shanjie-maintain`、`shanjie-installer-ca`）與 `shanjie-settings --lib` 靜態函式庫（`-Arch arm64` 時傳入 `--target aarch64-pc-windows-msvc`；`-Timing` 多開 `timing`，只用來看標記符號，不做套件），放在自己的 `--target-dir`，再呼叫 `windows/settings-ui/build-winui.ps1` 建置 C++/WinRT WinUI 3 設定前端（`-OutExeDir <資料夾>\bin`、`-OutPayloadDir <資料夾>\winui`、`-Version`、`-ReleaseIds` 與 `-Timing`），使 `<資料夾>\bin` 仍恰含五個簽章 PE（`shanjie_tip.dll`、`shanjie-host.exe`、`shanjie-settings.exe`、`shanjie-maintain.exe`、`installer-ca.dll`），`<資料夾>\winui` 存放模組化自包含 WinUI 3 payload（含非空 `Microsoft.UI.Xaml.dll` 與 `shanjie-settings.pri`）。`SHANJIE_BUILD_ID`（呼叫端設）是 `shanjie-win-proto` 的 `BUILD_HASH`（§5.3）的來源，所以另一個值會產出位元組不同的 DLL 與 exe。另外用 repo 自己的 target 資料夾維持主機原生 x64 編評測 CLI（`shanjie-eval`，不進套件），從 `data\lexicon` 建 `<資料夾>\bin\lexicon-core.sjlx`（純資料檔，和 `SHANJIE_BUILD_ID` 及目標架構無關，兩次建出的位元組相同）；`msi` 階段缺它就失敗。
  - `msi -Bin <資料夾> [-WinuiPayload <資料夾>] -Out <檔> [-Arch x64|arm64] [-Variant A|T]`：印出並斷言 WiX 的版本（runner 內建的 WiX 3，至少 3.14.1），`-WinuiPayload` 預設為 `<Bin>\..\winui`（存在時）並驗證內含非空 `Microsoft.UI.Xaml.dll`；寫出產生檔（署名檔與具決定性的 `winui-payload.wxs` 片段：`DirectoryRef Id="InstallDir"`、每檔 1 元件 `Win64="yes"` + `File/@KeyPath="yes"` 與 `<ComponentGroup Id="WinUIPayload">`），將 `shanjie.wxs` 與 `winui-payload.wxs` 一併交給 `candle -arch $Arch` 與 `light`（`shanjie.wxs` 啟用 `<MediaTemplate EmbedCab="yes" CompressionLevel="high" />` LZX:21 壓縮；傳入 `-sice:ICE43 -sice:ICE57`；`-Arch arm64` 另傳入 `-sice:ICE80`；絕不使用 `-sval`，未帶 `-SkipValidation` 時拒絕任何非 `ICE61` 的 `ICE\d+` 警告，包含 `ICE63`）。
  - `setup -Msi <檔.msi> -Out <檔.exe> [-Arch x64|arm64] [-TestFail]`：先讀輸入 MSI 的 Summary Information `PID_TEMPLATE` 的平台（`x64`／`Arm64`），和 `-Arch` 不符就在 cargo 之前失敗；再驗證輸入 MSI 大小（`1..=268435456`）與 OLE2 魔數後，以 `SHANJIE_EMBED_MSI` 指向該 MSI 並以 `--features release-ids` 建置 `shanjie-setup`（`-Arch arm64` 加 `--target aarch64-pc-windows-msvc`；`-TestFail` 僅供 VM Variant-T 回滾測試，嚴禁出貨），輸出 `bopomola-<版號>-<架構>-setup.exe`（§8）。
- CI 的 `windows-msi` job（`windows-2025`，`needs: changes`，`run=false` 時略過，`strategy.matrix.arch: [x64, arm64]`，`fail-fast: false`，各分片逾時 60 分鐘，用 pwsh；先裝規定版本的 Rust，於 `arm64` 分片預檢 MSVC ARM64 `libcmt.lib` 並安裝 `aarch64-pc-windows-msvc` target）依序：下載並核對模型；於 `x64` 分片以 `release-ids` 跑 `shanjie-win-proto`、`shanjie-host`、`shanjie-tip`、`shanjie-settings`、`shanjie-setup-ui`、`shanjie-maintain` 的測試與 `shanjie-installer-ca` 的測試；建 A 與 C 的 DLL 與 exe（C 另一個 `--target-dir`、另一個 `SHANJIE_BUILD_ID` 與版本）；**簽章步驟（空的、有名字：只印「not signed in CI」；`release.yml` 目前沒有簽章 job）**；建三份 MSI（並斷言 A 與 C 的 `shanjie_tip.dll`、`shanjie-host.exe`、`shanjie-settings.exe`、`shanjie-maintain.exe` 位元組不同）；**簽章步驟（簽 MSI）**；核對 A；以最多 4 個 `pwsh -NoProfile` 子程序（`_run-one.ps1`，傳入 `-Arch`）並行核對十九份改壞的複本，再核對錯架構負向複本（`wrong-arch-platform`，於 `arm64` 分片另測混入 x64 `shanjie_tip.dll` 的 `wrong-arch-binary`）與 T；帶 `timing` 的建置；依架構執行 `update-test` 正向與負向 MSI 檢查；於 `x64` 分片執行 `windows-setup` 步驟（fail-closed `build.rs` 負向測試、`build-msi.ps1 setup`、`check-setup.ps1`、`shanjie-setup --features release-ids` 測試、5 項 `check-setup.ps1` 負向變造測試、2 項 `-Arch` 負向測試（`check-setup.ps1 -Arch arm64` 對 x64 的 setup 要失敗於 `[Headers]` 與 `[EmbeddedMsi]`；`build-msi.ps1 setup -Arch arm64` 對 x64 的 MSI 要在 cargo 之前失敗）與 `.exe.sha256`）；於 `arm64` 分片以 `build-msi.ps1 setup -Arch arm64` 建 ARM64 的 setup，跑 `check-setup.ps1 -Arch arm64` 並寫 `.exe.sha256`（runner 是 x64，ARM64 的 setup 只建置與靜態核對、不跑測試）；A 的 SHA-256；上傳 artifact（`windows-msi-x64` 含三份 MSI、`bopomola-<版號>-x64-setup.exe` 與各自 `.sha256`；`windows-msi-arm64` 含三份 MSI、`bopomola-<版號>-arm64-setup.exe` 與各自 `.sha256`；另上傳 `windows-msi-check-x64`／`windows-msi-check-arm64`，皆保留 7 天）。憑證只放發版 workflow 的受保護環境，不進 `pull_request` 的 CI。
  - **A**：要出貨的那一份，版號 `0.0.<run_number>`，檔名 `bopomola-<版號>-<arch>.msi`。
  - **T**：只給 VM 驗收用，版號同 A，多一個延後動作 `TestFail`（`WIXFAILWHENDEFERRED=1` 時啟動一個不存在的檔案而失敗，排在 `DeleteSettings` 之前），檔名 `…-<arch>-test-fail.msi`。
  - **C**：只給 VM 驗收用，版號 `0.0.<run_number+1>`，DLL 與 exe 另建一次，位元組與 A 不同（job 印出兩組 SHA-256 並斷言不同），檔名 `…-<arch>-test-upgrade.msi`。
  - artifact `windows-msi-x64`／`windows-msi-arm64`：各自的三份 MSI 與 A 的 SHA-256 檔，另各含 `bopomola-<版號>-<架構>-setup.exe` 與其 `.sha256`。
- **`check-msi.ps1 -Arch x64|arm64`**（對象是建好的 A，預設 `x64`）：用 WiX 的 `dark.exe` 反組譯成 `.wxs` 並解出檔案（`-x`），讀那份 XML，再用 `dumpbin` 看解出來的檔，並透過 `WindowsInstaller.Installer` COM（`InvokeMember` `GetProperty`）直接讀取 MSI Summary Information Stream 的 `PID_TEMPLATE`（`Property(7)`）；每一列讀到的都印出來，任何一條不符就失敗，失敗的行以 `FAIL [<區域>]` 開頭。（註：表單列舉在 pwsh 7 直接呼叫帶參數屬性會丟 `DISP_E_TYPEMISMATCH`、Windows PowerShell 5.1 讀回空字串，所以表單仍讀反組譯結果；又因 WiX 3.14 `dark.exe` 反組譯 ARM64 MSI 會省略 `<Package>` 的 `Platforms`/`Platform` 屬性，架構核對以 `PID_TEMPLATE` 為準。）核對的是：
  - Binary 表的 `WixUI_Bmp_Banner`、`WixUI_Bmp_Dialog` 兩列（`dark -x` 解出）的 SHA-256 必須等於 `windows/installer/assets/banner.bmp`、`dialog.bmp`，不符失敗於 `FAIL [Binary]`；Binary 表仍只能有 `InstallerCa` 一個程式（MZ）。
  - 檔案清單嚴格核對 §6.2 核心清單（含 `shanjie-settings.exe`、`shanjie-maintain.exe`、全部 14 個詞包檔、`data\models.tsv` 與 `data\lexicon\english.tsv`）與模組化 WinUI 3 payload：WinUI 3 檔案僅允許位於 `InstallDir` 根或白名單子目錄（`zh-TW\`、`zh-Hant\`、`en-US\`、`Microsoft.UI.Xaml\`），必須包含非空 `Microsoft.UI.Xaml.dll`、`shanjie-settings.pri` 與 `zh-TW\` 資源檔，並嚴格拒收非模組化膨脹／偵錯檔（`onnxruntime.dll`、`DirectML.dll`、`*Widgets*`、`*AppSdk.AI*`、`*WindowsAppSDK.AI*`、`*.pdb`、`*.lib`、`*.exp`、`*.ilk`、`*.pri.xml`、`*.recipe`、`*.lastcodeanalysissucceeded`）；模型與 `colloquial-attribution.tsv` 的雜湊符合 `data/*.sha256`；`data\models.tsv` 與 repo 逐位元組相同且每列雜湊符合 `data\*.sha256`；署名檔第一段的檔名剛好是 `build-app.sh` 那一段列的全部 23 個檔名，且內文保留 `packs/meme-add.tsv:` 署名段落（含 Fandom 迷因 Wiki／PTT 鄉民百科／Wikipedia 署名）。
  - MSI `Product/@Name` 必須等於 `'善解輸入法'`；DLL、`shanjie-host.exe`、`shanjie-settings.exe`、`shanjie-maintain.exe` 與 `Binary/InstallerCa` 以 `dumpbin /headers` 核對 PE machine header 皆符合 `$Arch`（`x64` 為 `8664`、`arm64` 為 `AA64`，不符失敗於 `FAIL [Arch]`）；四個已安裝 PE 沒有 C 執行階段的匯入，且五個自建 PE（含 `installer-ca.dll`）經 `dumpbin /dependents` 與 `/imports` 皆無 delay-load 匯入；`shanjie_tip.dll`、`shanjie-host.exe`、`shanjie-maintain.exe` 與 `installer-ca.dll` 嚴禁任何網路 DLL（`winhttp.dll`、`wininet.dll`、`ws2_32.dll`、`wsock32.dll`、`dnsapi.dll`、`urlmon.dll`、`iphlpapi.dll`、`mswsock.dll`、`cryptnet.dll`、`httpapi.dll`、`webservices.dll`、`secur32.dll`、`schannel.dll`、`wintrust.dll`、`api-ms-win-*winhttp*`、`api-ms-win-net-*`），僅 `shanjie-settings.exe` 可匯入 `winhttp.dll`；`shanjie_tip.dll` 與 `shanjie-host.exe` 另嚴禁 `comctl32.dll` 與 `ShellExecute*`（`ShellExecute[AW]`／`ShellExecuteEx[AW]`）匯入；`shanjie-maintain.exe` 另受 S1 6-DLL 靜態匯入白名單（`kernel32`、`user32`、`gdi32`、`advapi32`、`ntdll`、`comctl32` 與非 CRT／非網路 `api-ms-win-core-*`）及 `/DYNAMICBASE`、`/HIGHENTROPYVA`、`/NXCOMPAT` 旗標約束；三個 exe 都是視窗子系統（`dumpbin /headers`）；`SjMarkTiming`、`SjMarkUpdateTest` 與 `SjMarkTestFail` 在五個 PE 皆不存在、`SjMarkReleaseIds` 在四個已安裝二進位檔都存在；五個 PE 的 `FileVersionInfo`（`ProductName`、`ProductVersion`、`FileVersion` 及數值 `FileMajor.Minor.Build`、`ProductMajor.Minor.Build`）皆與 MSI `Product/@Name`（`'善解輸入法'`）、`Product/@Version` 一致（Rust 端由零 `rc.exe` 依賴的純 Rust UTF-16LE `.res` 產生器 `windows/proto/src/winres.rs` 嵌入，`shanjie-settings.exe` 由 `windows/settings-ui/app.rc` 嵌入）；`ShanjieResourceReader` 以 Win32 `LoadLibraryExW(LOAD_LIBRARY_AS_DATAFILE)` 與 `FindResourceW(RT_MANIFEST = 24, ID = 1)` 讀出 `shanjie-settings.exe` 與 `shanjie-maintain.exe` 的內嵌 manifest XML，驗證 `requestedExecutionLevel level="asInvoker" uiAccess="false"` 與 ComCtl v6（`6.0.0.0`）相依，並對 `shanjie-maintain.exe` 另驗 `PerMonitorV2`、Win10/11 `supportedOS` 及禁止含 `RT_RCDATA` ID 101。
  - `installer-ca.dll` 是 Binary 表裡唯一的 DLL；PE machine header 符合 `$Arch`；靜態匯入在 §6.8 的名單內、沒有 delay-load 與網路 DLL；四個匯出（`AskKeep`、`KillHost`、`DeleteSettings`、`DeleteMemory`）都在；沒有 `SjMarkTiming`、`SjMarkUpdateTest` 與 `SjMarkTestFail`。
  - 自訂動作：Id、種類、命令列或匯出名、執行方式（立即、延後、rollback、模擬、`TerminalServerAware`、不等待）、失敗時、排的位置與條件，逐列等於 §6.6 的表；沒有表以外的自訂動作；從對話框觸發的動作剛好一個（`ExitDialog`、`Finish`、`DoAction`、`StartHost`、條件 `NOT Installed`）；`InstallUISequence` 等其他序列沒有自訂動作。
  - Package 與 Directory 封閉白名單：MSI Summary Information Stream `PID_TEMPLATE`（`Property(7)`）的平台前綴必須符合 `$Arch`（`x64` 對 `x64`、`arm64` 對 `Arm64`，不符失敗於 `FAIL [Arch]`）且語系為 `1028`（不符失敗於 `FAIL [Package]`），反組譯 XML 的 `Package` 若有 `Platforms`/`Platform` 亦須等於 `$Arch`（不符失敗於 `FAIL [Arch]`）；`InstallPrivileges` 缺省（WiX 3.14 `dark.exe` 省略預設 `elevated`）或為 `elevated`（拒收 `limited`）、`InstallScope` 非 `perUser`；核心 `Directory` 僅允許 `TARGETDIR`（`SourceDir`）、`ProgramFiles64Folder`、`ProgramMenuFolder`（為 `TARGETDIR` 直接子項、無 `Name` 覆寫、零子 `Directory`、零子 `Component`）、`InstallDir`（`Shanjie`，Id 含小寫）及其下 `DataDir`/`LexiconDir`/`PacksDir`/`LmDir`/`LicensesDir`；其餘 `Directory` 僅允許位於 `InstallDir` 下且相對路徑符合 `zh-TW`、`zh-Hant`、`en-US`、`Microsoft.UI.Xaml`（及其子目錄），其餘語系目錄（如 `ja-JP`、`de-DE`、`fr-FR`）一律拒收。對話框有 `FilesInUse`；沒有授權頁、瀏覽、功能樹、`MsiRMFilesInUse`、`MaintenanceTypeDlg`，沒有 `SelectionTree` 等控制項；完成頁那句只在 `NOT Installed` 時顯示。
  - 全 Component 範疇與 KeyPath 稽核：每個 `Component` 皆位於 `InstallDir` 子樹下、明確具 `Win64="yes"`、元件本身不設 `KeyPath="yes"`、`CRun`／`CArp` 以外無 `RegistryValue`/`RegistryKey`、`CSettings` 以外無 `Shortcut`、非 `CRun`/`CArp` 元件恰含 1 個 `<File KeyPath="yes">`（`CRun`/`CArp` 的列數與內容由 `[Registry]` 檢查、`CSettings` 的捷徑由 `[Shortcut]` 檢查，不跨區重疊報錯）。
  - 唯一 Shortcut 窮舉屬性白名單：全套件恰有 1 個 `Shortcut`，父節點為 `Component[@Id='CSettings']`（或其下 `File[@Id='FSettings']`），僅允許屬性 `{Id, Directory, Name, ShortName, Target, WorkingDirectory, Advertise}`，核對 `Id="StartMenuSettings"`、`Directory="ProgramMenuFolder"`、`Name="善解輸入法設定"`、8.3 `ShortName`、`Target="[#FSettings]"`、`WorkingDirectory="InstallDir"`、`Advertise` 缺省或 `"no"`（WiX 3.14 只要有 `Shortcut` 表即於 `AdvertiseExecuteSequence` 保留標準動作 `CreateShortcuts`，非通告性由 `Advertise` 與 `Target` 核對，`AdvertiseExecuteSequence` 則禁止任何自訂動作）。
  - 禁用表清單為 0：沒有 `Class`、`Extension`、`RemoveFile`、`RemoveFolder`、`CreateFolder`、`CopyFile`、`IniFile`、`RemoveIniFile`、`Environment`、`ServiceInstall`、`ServiceControl`、`LockPermission`、`Permission`、`ShortcutProperty`、`Icon`、`ProgId`、`MIME`、`Verb`、`TypeLib`、`AppId`、`PublishComponent`、`ReserveCost`、`Registry`、`RemoveRegistry*`；Registry 恰有 9 列（HKLM 的 `Run\Shanjie` 與 64 位元 `CArp` 的 8 列 ARP 值），型別與內容逐列相符。
  - Property 與 LaunchCondition：`ALLUSERS=1`、無 `MSIINSTALLPERUSER`、`MSIRESTARTMANAGERCONTROL=Disable`、`REBOOT=ReallySuppress`、`ARPSYSTEMCOMPONENT=1`；兩個 KEEP 屬性沒有值；`SecureCustomProperties` 只有兩個 KEEP 屬性與升級用的屬性（明確排除 `ALLUSERS`/`MSIINSTALLPERUSER`/`ProgramMenuFolder`/`InstallDir`）；啟動條件恰為 `Installed OR (ALLUSERS="1" AND MSIINSTALLPERUSER<>1)`。
- **核對腳本自己會不會失敗**：同一個 job 以 4 程序池並行建置並核對十九份改壞的 A（改 `.wxs` 再用 `light -sval` 建）：既有七份（多一列 HKCU 的 Registry；把 `DeleteSettings` 改成不模擬；把 `DeleteMemory` 改成不模擬；拿掉 `StartHost` 的條件；把 `StartHost` 排進 `InstallUISequence`；把 `Register` 改成失敗時忽略；拿掉 `CSettings` 元件對應 `FAIL [Files]` 與 `FAIL [Shortcut]`）、六份安全負向複本（`missing-shortcut` 移除捷徑 → `FAIL [Shortcut]`；`shortcut-arguments` 加 `Arguments="--bad"` → `FAIL [Shortcut]`；`shortcut-advertised` 改 `Advertise="yes"` → `FAIL [Shortcut]`；`program-menu-override` 於 `ProgramMenuFolder` 加 `Name="Shanjie"` → `FAIL [Directory]`；`missing-allusers` 移除 `InstallScope="perMachine"` → `FAIL [Property]` 與 `FAIL [Package]`；`weak-launch-condition` 退回 `Installed OR MSIINSTALLPERUSER<>1` → `FAIL [LaunchCondition]`）、三份維護與 ARP 負向複本（`missing-maintain` 移除 `CMaintain` → `FAIL [Files]`；`unquoted-arp-uninstall` 移除 `UninstallString` 雙引號 → `FAIL [Registry]`；`missing-arpsystemcomponent` 移除 `ARPSYSTEMCOMPONENT` → `FAIL [Property]`）兩份網路 DLL 禁用負向複本（`host-imports-winhttp`、`tip-imports-winhttp` → `FAIL [Binaries]`）以及一份點陣圖負向複本（`other-banner-bitmap` 把橫幅的 `WixVariable` 指到 `dialog.bmp` → `FAIL [Binary]`）；再依架構核對錯架構負向複本（`wrong-arch-platform` → `FAIL [Arch]`；`arm64` 分片另測混入 x64 `shanjie_tip.dll` 的 `wrong-arch-binary` → `FAIL [Arch]`），另加一份帶 `update-test` 標記的負向 MSI 檢查（`FAIL [Binaries]`）。腳本對上述每份都要失敗，失敗訊息要點到埋進去的那一處，且不能有預期區域以外的新失敗。對 T 也要失敗（多一個自訂動作）。這一步在核對 A 失敗時也會跑，讓一個 run 看得到兩邊。
- 同一個 job 另建一次帶 `timing` 的版本（另一個 `--target-dir`），用 `dumpbin /exports` 確認 DLL、`shanjie-host.exe` 與 `shanjie-settings.exe` 都有 `SjMarkTiming`，所以 A 裡沒有它是有意義的。
- job 名稱不影響發版關卡（`check-ci-gate.sh` 只看整個 run 的結論）。`ci.yml` 的 `windows-msi` 產物（`bopomola-0.0.<run>-<arch>.msi`、`bopomola-0.0.<run>-<arch>-setup.exe`）僅留作 CI artifact、不放上 GitHub Release 也不放網站，簽章與憑證不在 CI；正式發版（`v*` tag）由 `release.yml` 的 `build-windows` → `publish` 將未簽章安裝檔（`bopomola-<版本>-x64.msi`、`bopomola-<版本>-x64-setup.exe`、`bopomola-<版本>-arm64.msi`、`bopomola-<版本>-arm64-setup.exe` 與各自 `.sha256`，共 8 檔；自製 setup.exe 兩個架構都有）與 macOS 已簽章壓縮檔一併附加至 GitHub Release。

### 6.10 怎麼打英文

善解是目前輸入法時怎麼打英文：Win+Space 換到別的輸入法；Ctrl+Space 交由 Windows 自己的快速鍵切換；Caps Lock 開著時大寫字母直通；啟用中英混打時（預設開）可直接以 `Shift+A..Z` 接行內英文段（顯示「空白：英文斷開」提示，數字與英文亦自動比對 `english.tsv`／`digits.tsv`／`mixed-words.tsv`）；也可按工作列模式圖示左鍵依每份文件暫時切到英數（並浮現「英」／「注」提示，§3.14）。（Windows 本身以 Shift 切換輸入法語言，善解刻意不做單按 Shift 切換，§4.6。）

### 6.11 已知限制

- UAC 關掉（`EnableLUA=0`）的機器不能用（§6.4）。
- 開著 Smart App Control 或 WDAC 的機器可能擋下未簽章的檔：沒量。
- 已完成 Windows 11 25H2（組建 26200.8037）x64 與 Windows 10 22H2（組建 19045.3803）x64 端對端 VM 驗收。先期 Round-2（`bopomola-0.0.765-x64-setup.exe` 含 C++/WinRT WinUI 3 設定程式：Win11 `154/161 OK`、Win10 `154/161 OK`）已涵蓋安裝精靈、記事本／「執行」對話框打字、三條設定程式開啟路徑（工作列右鍵選單、開始功能表捷徑、COM `ITfFnConfigure::Show`）與開啟 Windows 系統語言設定頁（並於 Win10 前景實拍確認「設定 → 時間與語言 → 語言 → 繁體中文 (台灣) → 選項 → 新增鍵盤」與「設定 → 應用程式 → 應用程式與功能」）、C++/WinRT WinUI 3 設定頁熱重載、W12 工作列右鍵選單即時切換、`Ctrl+Space` 中英切換實測、中英混打與數字層、98/98 標點矩陣、保留設定解除安裝→重開機→重裝保留確認→不保留徹底移除→重開機確認，以及移除後 R2 隱私掃描 `files=0 leaks=0 errors=0 crashes=0` 與 `log.txt`/`server.log` 零非 ASCII。其後完成之最新 x64 雙機驗收如下：
  1. `win-e2e-r5`（`bopomola-0.0.796-x64-setup.exe`，`a4d173ed`，Priority 4 真實使用者路徑）：Win11 25H2 `156/162 OK`、Win10 22H2 `157/165 OK`，雙機皆 `98/98` 標點矩陣全過、**0 生注音**、保留設定與徹底移除流程通過、徹底移除後 R2 隱私掃描 `files=0 leaks=0 errors=0 crashes=0` 與 `log.txt`/`server.log` 零非 ASCII；所有非 OK／SKIP 列皆為既知模型詞庫預期字面差異（`np7b`、`p3-pred-on`、`p3-menu-pred-on`、`p3-pack-off`、`p3-rr-cons`）、移除前 `host.lock` 獨佔與 Win10 系統選項跳過（`g-win10-lang-options`），零功能性回歸。
  2. 合併 WIN-FIX-C 與 WIN-FIX-D 後之 `main`（`bopomola-0.0.803-x64.msi`，`5d8c7a8d`）雙機補充驗收：
     - 卡主機雙機 5 情境（卡 >5 秒按 Esc 本機跳出、卡住點候選字丟棄過期點擊、卡 >5 秒逾時退回 `end_stale()`、持續慢主機 0.6–4.9 秒 0 ASCII 且不跳斷路器、組字結束後首鍵慢速進入 `PendingKey` 收割且 0 ASCII）Win11／Win10 皆全數通過，且記事本／「執行」對話框回歸（`np1`–`np7a` 7/7、`run1`–`run6` 6/6）雙機皆 0 生注音；
     - 候選窗／預測列左緣於 Win11 25H2 與微軟注音 1:1 並排對照 3 情境（打字中、句中移游標 4 例、28 字長組字逼近記事本右框與螢幕工作區右緣夾限），在該版（`5d8c7a8d`，WIN-FIX-E 之前）未達工作區右緣夾限時皆符合「窗左緣對齊各自的作用字 0 px」（當時善解核心尚依舊規則取游標前詞段、微軟取游標位置字元），達螢幕工作區右緣夾限時同為完整夾回工作區、零裁切；並於 Win10 22H2 傳統記事本完成回歸。（其後 WIN-FIX-E 已將 `key_scheme == 1` 下 `↓` 候選範圍、選字後游標移動與預測列 `candlayout::anchor_span` 左緣統一對齊游標所在字，詳見 §3.15、§4.6 與 `docs/spec/keys-and-composition.md` §4.1.1 規則 `15d`。）
  ARM64 在 Windows 11 Arm 23H2 VM 驗過發版乾跑的 `bopomola-0.0.0-arm64.msi`：`msiexec /i` 安裝、輸入法清單出現「善解輸入法」、記事本打出「測試」並叫出候選窗、`msiexec /x` 解除安裝成功且輸入法清單與 `Program Files` 都沒有殘留；ARM64 的自製 `bopomola-<版本>-arm64-setup.exe` 與 x64 的 `setup.exe` 在 ARM64 上的架構防呆（§8）還沒在 VM 量過（待驗收）；ARM64 的升級與 Windows 10 ARM 沒量（各出貨套件已完成 Windows 10 22H2 API 靜態相容審查，無 Windows 11 專用靜態匯入；`DWMWA_USE_IMMERSIVE_DARK_MODE` 於設定程式與 `setup-ui` 皆優先試屬性 20、失敗回退 19 並容錯忽略；`SetThreadDpiAwarenessContext(PerMonitorV2)`、`GetDpiForWindow`、`KF_FLAG_NO_PACKAGE_REDIRECTION`、`GetCurrentPackageFullName` 與 `PROC_THREAD_ATTRIBUTE_DESKTOP_APP_POLICY` 皆屬 Windows 10 1703–1709 起支援之 API，且皆具容錯保護）。沒有繁體中文語言的帳號沒量；別的管理員帳號過 UAC 時（量到，O1，§6.7）：完成頁啟動的常駐程序屬於執行安裝的那個一般帳號（Medium、它的工作階段），解除安裝刪的也是它的 `HKCU`；那時管理員帳號沒有登入桌面，兩個帳號同時登入的情況沒量。
- 資料夾在安裝前就存在時，安裝程式不重設它的 ACL（§6.2）。
- 已經載著舊 DLL 的 App 用舊的，直到重開 App；線上協定版本有變時只有英文（§6.5）。
- `KillHost` 沒有 rollback；升級、修復與解除安裝時所有工作階段（含其他登入者）的正式版常駐程序都被結束；還載著 DLL 的 App 可能再把它啟動起來（§6.5、§6.6）。修復時 `KillHost` 到 `InstallFiles` 之間、解除安裝時 `KillHost` 到 `RemoveFiles` 之間，有 App 收到一個鍵就可能從舊的 exe 再啟動常駐程序；接著 exe 被搬到 `C:\Config.Msi`，那一支之後的解除安裝比對不到，活到登出（推論，空檔多長沒量）。
- `DeleteSettings`、`DeleteMemory` 只刪執行解除安裝的那個使用者的設定／選字記憶；`KillHost`、`DeleteSettings`、`DeleteMemory` 出錯時解除安裝照常完成，只記進 MSI 的 log（§6.8）。
- 常駐程序在 HKCU 留下的 WER 排除項，解除安裝後留著（§6.7）。
- MSI 未簽章：使用者會看到 SmartScreen 的攔阻與 UAC 的「發行者: 未知」（UAC 的畫面量到）。SmartScreen 的畫面沒量。

## 7. 設定程式（`windows/settings` + `windows/settings-ui`，`shanjie-settings.exe`）

C++/WinRT + Windows App SDK（WinUI 3 模組化自包含）視窗子系統執行檔（`windows/settings-ui`），靜態連結 Rust 後端函式庫 `shanjie_settings.lib`（`windows/settings`，`staticlib` + `rlib`），靜態 CRT、零 delay-load，位於與 `shanjie_tip.dll`、`shanjie-host.exe` 相同的安裝資料夾，並隨附模組化 WinUI 3 執行期檔案與語系資源（`zh-TW`、`zh-Hant`、`en-US`、`Microsoft.UI.Xaml`）。MSI 於每機開始功能表建立唯一一份非通告捷徑（`%ProgramData%\Microsoft\Windows\Start Menu\Programs\善解輸入法設定.lnk`，無參數、無 HKCU、解除安裝自動移除，§6.2），亦可由標準 TSF `ITfFnConfigure::Show` 或直接啟動（Windows 11 現代「設定」`SettingsHandlers_Language.dll` 實測不呼叫第三方 `ITfFnConfigure`，見 §3.5）。

- **啟動與程序安全**（`windows/settings/src/ffi.rs`、`windows/settings-ui/src/app.cpp`）：
  - 內嵌 `RT_MANIFEST` ID 1（`windows/settings-ui/app.manifest` 並由建置管線自動合併 Windows App SDK 模組化 RegFree WinRT `<asmv3:file>`／`<activatableClass>`）：`requestedExecutionLevel level="asInvoker" uiAccess="false"`、ComCtl v6（`6.0.0.0`）、Windows 10/11 `<supportedOS>`、`PerMonitorV2` DPI 感知與 `longPathAware`。
  - `wWinMain` 先呼叫 Rust FFI `sj_settings_preflight_and_headless()`：立刻安裝不印 payload 的 panic hook（R2），接著自我檢查（`self_check`）：必須為非工作階段 0、非 SYSTEM／服務帳號、非 AppContainer、非提升權限、非受限權杖、完整性剛好 Medium、無套件身分，否則靜默結束。
  - 無介面子命令（`--check-update`、`--clear-learning`、`--open-update`）呼叫 `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)` 防止 DLL 劫持；GUI 模式（WinUI 3）呼叫 `SetDllDirectoryW(L"")` 移除目前工作目錄並保留 WinUI 3／MRM 模組化自包含資源載入（`shanjie-settings.pri`）。僅透過單實例 mutex `Local\<IDS.pipe_prefix>settings-<SID>-<session>` 避免重複開啟（已有實例時將既有視窗帶到前景並結束）。
- **介面與六個分頁**（`windows/settings-ui/src/main_window.cpp`）：
  - 視窗標題依身分為「善解輸入法設定」或「善解輸入法（開發版）設定」，使用正式 App 圖示（`IDI_APPICON`，標題列與工作列一致）、WinUI 3 `MicaBackdrop`、`NavigationView` 左側圖示導覽配右側捲動卡片頁，自動跟隨系統淺色／深色主題與 Per-Monitor DPI；明確設定 `Language="zh-TW"` 與 `Segoe UI Variable Display/Text, Microsoft JhengHei UI` 字型回退避免粗體退回新細明體。
  - 六個分頁（UI Automation 維持 `AutomationId` `"100"`、`"nav_0"`..`"nav_5"`、`"201"`..`"706"` 供測試與自動化使用）：
    1. **一般**：按鍵習慣（Mac／微軟注音，Windows 預設微軟注音）、鍵盤排列（標準／倚天）、標點排列（按鍵習慣為微軟注音時反灰停用並顯示「微軟注音（原廠）」；切回 Mac 時啟用蘋果／小麥）、半形標點與分三組的 27 位元項目清單（程式與指令 14 項、括號與引號 9 項、中文句讀鍵位 4 項；附「恢復預設」鈕還原 `0x006099FF`，倚天時灰化 bit 22 `=` 與 bit 26 `'` 並顯示倚天說明行）、聊天／書面切換方式（依 App 自動／一律聊天／一律書面）與個別設定的 App 清單（可從目前同使用者可見視窗程序清單選擇或手動輸入小寫 ASCII 檔名加入，上限 256 筆，可切換聊天／書面與移除，不使用 `IFileOpenDialog`）；
    2. **選字**：即時預測（瀏覽器首字、可省略韻母附範例說明與不存檔之試打框）、中英混打與子選項（倚天時灰化，保留勾選值）、中英自動空白、降權敏感詞（關閉時灰化語意校正與強度）、語意校正開關與強度（保守／標準／積極，依常駐程序 `ClientConfig.rerank_levels_mask` 決定啟用）、五個詞包勾選（其中「動漫與遊戲詞」下方以灰字顯示「資料更新至 YYYY-MM-DD（維基百科）」，由 `shanjie-settings.exe` 的 `GetModuleFileNameW` 定位 `<install_dir>\data\packs\acg.json`、限讀 ≤ 64 KiB 並嚴格驗證 `latest_source_revision` 為 ISO-8601 UTC 時間戳記；即使未勾選亦顯示，讀不到、超限或格式異常則隱藏）、模糊輸入（6 項，倚天時灰化 bit 4 鄰鍵打錯，保留勾選值）與變調／口語讀音；不提供單按 Shift 切語言選項；
    3. **外觀**：候選窗方向（橫排／直排）；
    4. **選字記憶**：透過 `T_GET_CONFIG` 即時顯示學習狀態（正常／`unavailable`／`cannot_save`／未連線）與本機非漫遊、Windows 備份／陰影複製邊界說明；「清除選字記憶…」按鈕經原生 `ContentDialog` 二次確認後送 `T_CLEAR_LEARNING`，若管線回 `ERROR_FILE_NOT_FOUND`（本工作階段無常駐程序）則執行獨立純 Win32 加鎖離線清除（`clear_offline.rs`：目錄不存在直接回成功不建檔、存在時釘住驗證並搶占 `host.lock`，遇鎖或 reparse point 一律 fail-closed），並以對話框回報真實成敗；
    5. **診斷**：記憶體內診斷紀錄開關（`DiagLog`）與「複製診斷紀錄…」按鈕（開啟不可選取之 `ContentDialog` 預覽視窗，複製前經 `diag_ui::copy_diag_checked` 重新核對 `DiagLog`、`clear_gen` 並以排除剪貼簿歷程／雲端同步格式寫入剪貼簿）；
    6. **關於**：產品名、版本號（`shanjie_win_proto::APP_VERSION_STR`）、自動檢查更新與系統通知開關、更新狀態、「立即檢查更新」與「前往下載 X.Y.Z」按鈕、`data\models.tsv` 語言模型表、安裝資料夾 `LICENSES` 授權位置說明與官網按鈕（固定常數 HTTPS 網址）。
- **自動檢查更新、純 Rust Ed25519 驗簽與系統通知**（`ed25519.rs`、`updater.rs`、`models.rs`、`windows/host/src/update_sched.rs`）：
  - 所有網路與通知程式碼隔離在 `shanjie-settings.exe`；`shanjie_tip.dll` 與 `shanjie-host.exe` 維持零網路 DLL 匯入。
  - 常駐程序僅在正式版且非量測版且版號非 `0.0.*` 時，於啟動 60 秒後與每小時檢查 `HKCU\<IDS.settings_key>\Update`（防 symlink）與記憶體內 ≥ 1 小時單調冷卻；滿 24 小時且前次子程序已結束時，以 `bInheritHandles = FALSE`、`CreateEnvironmentBlock(hToken, FALSE)` 與 `CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT` 啟動 `<install_dir>\shanjie-settings.exe --check-update`。
  - `--check-update` 使用獨立 mutex `Local\<IDS.pipe_prefix>updater-<SID>-<session>`（不阻塞或喚起設定視窗、不連常駐程序 pipe）；以強化 WinHTTP（TLS 1.2 + 1.3，遇 Win10 `ERROR_INVALID_PARAMETER` 回退僅 TLS 1.2；啟用 `WINHTTP_ENABLE_SSL_REVOCATION`、停重導向／cookie、高自動登入安全、逾時 `(5000, 5000, 5000, 10000)` ms、僅接受 HTTP 200、上限 16 KiB、零 `SECURITY_FLAG_IGNORE_*`）下載編譯期常數清單 `windows-update.txt`。
  - 以零外部相依的純 Rust RFC 8032 `verify_strict`（`ed25519.rs`，verify-only 公開介面、5×51-bit 域運算、完整統一擴展座標、拒絕 `S >= L`／非規範點／全 8 個低階扭點、無餘因子驗簽、純 Rust SHA-512）先對 `ed25519=` 最後一行之前的原始位元組驗簽，驗證通過且首行等於 `format=shanjie-windows-update-v1` 後才解析正文。
  - 更新狀態寫入 `HKCU\<IDS.settings_key>\Update`（僅存數字版號與狀態，絕不存 URL，且 `UpdateCheckedByVersion` 與現行版本不符時清除舊狀態）；背景檢查發現新版且雙開關開啟時以原生 `Shell_NotifyIconW`（`NIF_INFO`）顯示固定本地文字通知（25 秒逾時或點擊後必 `NIM_DELETE`）；點擊通知或「前往下載 X.Y.Z」一律以常數模板拼出 `https://github.com/Nanako0129/BopoMola/releases/tag/v{M}.{m}.{p}` 交由 `ShellExecuteW` 開啟瀏覽器，絕不下載或執行未簽章 MSI。
  - 編譯期 opt-in feature `update-test`（預設關閉、不被 `release-ids` 帶起）供 VM 實測通知與點擊，同時匯出 `SjMarkUpdateTest` 並由 `check-msi.ps1` 與 CI 正負雙測嚴禁出貨。
  - **清單的發佈端**（`.github/workflows/release.yml`，v1.0.0 起每次推 `v*` tag）：
    - 格式：純 ASCII、只用 LF。產生器固定依序寫三行正文 `format=shanjie-windows-update-v1`、`version=<M.m.p>`、`sha256_x64=<小寫 64 位十六進位>`，再接一行 `ed25519=<88 字元標準 Base64>`；簽章涵蓋三行正文的原始位元組（含最後一個 LF）。不寫 `sha256_arm64`（清單目前只帶 x64 setup.exe 的雜湊；ARM64 的 setup.exe 雖然也出貨，用戶端不下載安裝檔，`sha256_arm64` 是選填、先不填）。
    - `version` 是 `build` 的版本，必須等於 tag 去掉 `v`、也等於 `build-windows` 的版本，三者不一致就讓發版失敗。
    - `sha256_x64` 是同一次發版附在 Release 上的 `bopomola-<版本>-x64-setup.exe` 的 SHA-256。**它只是資訊**：用戶端從不下載安裝檔，只打開 Release 頁，所以這個欄位不是安裝檔的完整性保證。
    - 簽章：`sign-windows-feed`（macOS、進 `release` Environment、`contents: read`、`needs: [build, build-windows]`）不 checkout、不跑 repo 的程式；setup.exe 只算雜湊（並和它的 `.sha256` 逐位元組比對），不執行、不簽 artifact 裡的任何檔，正文不含 artifact 給的任何字串。正文由 workflow 裡的 `feed_body` 片段寫出（版本與雜湊各自先過正規式，整份再完全比對 `^format=shanjie-windows-update-v1\nversion=\d+\.\d+\.\d+\nsha256_x64=[0-9a-f]{64}\n$`，不符就沒有輸出）。只有一個 step 拿得到 `SPARKLE_PRIVATE_KEY`（另有一個只檢查非空的 step）：在新開的 `mktemp -d` 資料夾裡先用內嵌的 CryptoKit 從私鑰推出公鑰、必須等於 `PROD_PUBKEY_B64`，簽前再比對一次正規式，然後用 Sparkle 2.10.0 tarball（SHA-256 與 `sign` 相同）的 `sign_update --ed-key-file - -p` 簽這個 `.txt`；私鑰只從 stdin 進，不落地、不進 argv、不印出。簽完以 CryptoKit 用公鑰驗一次，輸出清單與它的 SHA-256。
    - 用戶端驗證：`verify-windows-feed`（ubuntu、沒有 secret、不進 Environment、`needs: [build, sign-windows-feed]`）用 checkout 的 `windows/settings` 跑 `updater::tests::release_feed_manifest_verifies_with_the_production_key`（平常 ignored，以 `--ignored --exact` 單獨跑、輸出須為 1 passed），以 `PROD_PUBKEY_B64` 驗清單並比對版本、`sha256_x64`（重算 setup.exe）與三行正文；同一個 job 跑 `windows/settings/check-feed-body.sh`，從 `release.yml` 抽出 `feed_body` 片段餵惡意值（`PK\x03\x04`、`<?xml` 開頭、多一行、換行注入、接近但不合格的版本與雜湊），每一個都必須失敗且不留檔。
    - 寫進 main：`publish`（`needs` 加上這兩個 job）在 `gh release create` 之前先確認 artifact 資料夾恰好只有 `windows-update.txt`、它的 SHA-256 等於 `sign-windows-feed` 的輸出、版本是這一版、`sha256_x64` 等於要上傳的 setup.exe；main 上的 `windows-update.txt` blob 必須等於 tag commit 上的（兩邊都沒有也算）或等於這次的新清單（重跑），否則不發佈任何東西。Release 建好、`appcast.xml` 寫完之後，再核對 `sha256_x64` 等於 Release 上的 `.sha256`，以 contents API 帶 main 目前的 blob `sha=` 只寫 `windows-update.txt` 一個路徑（中間被改過由 GitHub 拒絕，不覆蓋）；main 已經是同一份就略過；版本必須嚴格大於 main 現有清單的版本（main 沒有清單時直接寫），否則不寫、印 `::warning::`。
    - 乾跑（`workflow_dispatch`）用正式金鑰簽一份版本為字面值 `0.0.0` 的清單（簽前斷言），只留成一天的 artifact `windows-feed`，不寫 main。`is_newer` 是嚴格大於，`0.0.0` 不會讓任何已安裝版本跳通知；最壞是有人拿它重放，讓使用者看到「已是最新」：已接受的風險。
    - 網域分離是**單向**的：Windows 用戶端只收第一行是 `format=shanjie-windows-update-v1` 的正文，所以拒絕 Sparkle 簽的 zip 與 appcast；反方向沒有格式上的保證，macOS 端靠的是「這把金鑰在 Windows 這邊只簽第一行固定的這種正文」（`sign-windows-feed` 簽前的正規式斷言）。
    - 清單沒有效期，舊的清單可以被重放（攻擊者無法偽造新版本，只能讓使用者停在較舊的「有新版」或「已是最新」狀態）：已接受的風險，範圍外。
    - 共用金鑰的輪換見 `docs/spec/install-and-update.md` §7.6：換金鑰之後，已安裝的 Windows 版會一直顯示檢查失敗，直到使用者手動裝上帶新公鑰的版本。
- **Windows 發版打包**（`.github/workflows/release.yml`）：
  - 現行未簽章發版路徑（`build-windows` → `sign-windows-feed` → `verify-windows-feed` → `publish`；中間兩個 job 簽與驗 `windows-update.txt`，見 §7「清單的發佈端」）：`build-windows`（無 secrets、不進入 `environment: release`、`permissions: contents: read`、`persist-credentials: false`）以 `scripts/windows/build-msi.ps1` 建置未簽章安裝檔：x64 的 `bopomola-<版本>-x64.msi`、`bopomola-<版本>-x64-setup.exe` 依序經 `check-msi.ps1` 與 `check-setup.ps1` 核對；接著預檢 runner 上的 MSVC ARM64 `libcmt.lib`、安裝 `aarch64-pc-windows-msvc` target，建 `bopomola-<版本>-arm64.msi`（`-Arch arm64`、Variant A，經 `check-msi.ps1 -Arch arm64` 核對，其中也拒絕 `SjMark*` 匯出）與 `bopomola-<版本>-arm64-setup.exe`（`build-msi.ps1 setup -Arch arm64`，經 `check-setup.ps1 -Arch arm64` 核對）。核對通過後各寫出純 ASCII、無 BOM、LF-only 的 `.sha256` 檔（共 8 檔，腳本要求恰好這 8 個名字），上傳為 `windows-release` artifact 供 `publish` 獨立驗證後與 macOS 已簽章壓縮檔原子性地一併附加至 GitHub Release（乾跑的 `0.0.0` artifact 同樣帶 ARM64 的 MSI 與 setup.exe）。同時保留 `windows-unsigned-binaries`（5 支 x64 PE 含 `shanjie-maintain.exe`、經簽前閘門嚴拒 `SjMarkTiming`／`SjMarkUpdateTest`／`SjMarkTestFail`）與全部 8 項 outputs 供日後加回的簽章管線銜接。
  - 簽章管線：`release.yml` 目前沒有 SignPath job，待簽章下來後再加回；在那之前未簽章的安裝檔照舊由 `build-windows` → `publish` 發佈。
- **防 symlink 的 HKCU 讀寫**（`reg.rs`）：
  - 透過 `RegOpenCurrentUser` + 逐層 `REG_OPTION_OPEN_LINK` 開啟／建立機碼，每次開啟與建立後檢查 `SymbolicLinkValue` 型別不得為 `REG_LINK`（含 TOCTOU 複檢）；偵測到連結立刻中止讀寫並退回安全狀態。
- **與常駐程序通訊**（`pipe.rs`）：
  - 連 named pipe 一律帶 `SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION`，連線後執行與 DLL 相同的完整 `server_ok` 驗證（pipe 擁有者 SID、工作階段、伺服器程序權杖為同使用者非沙箱非受限 Medium、映像路徑為同資料夾 `shanjie-host.exe`）。
- **診斷預覽與剪貼簿隱私**（`windows/settings-ui/src/main_window.cpp`、`windows/settings/src/ffi.rs`、`windows/settings/src/diag_ui.rs`）：
  - 預覽視窗採用 WinUI 3 `ContentDialog` 內嵌不可選取之唯讀文字區塊（`IsTextSelectionEnabled(false)`），避免其他程式透過標準編輯控制項訊息擷取文字。
  - 按下複製時經 `sj_settings_copy_diag_checked` → `diag_ui::copy_diag_checked` 重新向常駐程序查詢一次 `T_GET_DIAG`，若快照為空（`empty == true`）或 `clear_gen` 不符（使用者剛切換 `DiagLog` 清空紀錄或常駐程序已重啟）一律中止複製；寫入剪貼簿時同時附加三種 Windows 剪貼簿隱私排除格式（`ExcludeClipboardContentFromMonitorProcessing`、`CanIncludeInClipboardHistory`、`CanUploadToCloudClipboard`，值皆為 `DWORD 0`），任一格式設定失敗立即清空剪貼簿並回報失敗。

## 8. 自製原生 Win32 安裝程式與維護程式（`windows/setup-ui`、`windows/maintain`、`windows/setup`）

三 crate 隔離設計消除 Stage 1 循環相依（`windows/setup-ui` 為共用純 Win32 UI 與 MSI 外部 UI 驅動函式庫；`windows/maintain` 產出無內嵌 MSI 之 `shanjie-maintain.exe` 於 Stage 1 建置並裝進 MSI；`windows/setup` 產出內嵌已簽章 MSI 之 `bopomola-<版本>-x64-setup.exe` 與 `bopomola-<版本>-arm64-setup.exe` 於 Stage 5 建置，兩個架構各內嵌同一次建的同架構 MSI）：

- **視覺與介面層級**：屬原生優先規則第 2 級例外，對照 macOS `ShanjieInstaller` 實拍畫面——`560 × 430` 邏輯 DIP（Per-Monitor V2 DPI 縮放，展開 `> 詳細資訊` 時頂邊固定自動增高）、`56 × 56` DIP 程式繪製朱紅圓角雙框「解」字印章（`#B83A2E` 淺色／`#D4553F` 深色）、3 步進度列（`歡迎` · `安裝` · `完成`）、`24 pt` 粗襯線大標、`13 pt`／`11 pt` 無襯線內文、`11 pt` `Consolas` 唯讀錯誤代碼框、深淺色標題列（`DWMWA_USE_IMMERSIVE_DARK_MODE` 優先屬性 20、失敗回退 19）與系統強調色主按鈕（回退 `#0067C0`）。
- **權限模型與 ARP（E1 + ARP Way 1）**：兩支執行檔皆以 `asInvoker`（`RT_MANIFEST` ID 1，`uiAccess="false"`，ComCtl v6 `6.0.0.0`，`PerMonitorV2`）執行於互動使用者 Medium IL，透過 `MsiSetInternalUI(INSTALLUILEVEL_NONE | INSTALLUILEVEL_UACONLY)` 與 `MsiSetExternalUIRecord` 由 Windows Installer 觸發原生 UAC。MSI 設 `ARPSYSTEMCOMPONENT=1` 並以 64 位元 `<Component Id="CArp">` 交易擁有 `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\Shanjie`（雙引號包覆指向 `[InstallDir]shanjie-maintain.exe` 之 `UninstallString`、`ModifyPath`、`QuietUninstallString`），且全線統一 `ProductName = "善解輸入法"`。
- **修復分流**：`bopomola-setup.exe` 同版修復經強化提取器解出內嵌 MSI 並以 `MsiInstallProductW(..., "REINSTALL=ALL REINSTALLMODE=vomus")` 從內嵌 CAB 還原缺失檔案；`shanjie-maintain.exe` 呼叫 `MsiConfigureProductExW(product_code, 0, INSTALLSTATE_DEFAULT, "REINSTALL=ALL REINSTALLMODE=omus")`，遇本機快取來源缺失（`1612`）顯示引導重跑安裝程式。
- **架構**：解出的暫存 MSI 檔名是 `bopomola-<版本>-<arch>.msi`（`x64` 或 `arm64`），由純函式 `msi_temp_filename(版本, 架構)` 組出，架構在建置時由 `cfg(target_arch)` 決定（Windows 上其他 `target_arch` 一律 `compile_error!`），不在執行期猜；檔名照舊只含數字與常數。x64 的安裝程式有一道架構防呆，ARM64 的不編入：`windows/setup-ui` 的 `run_common` 在 S1 強化、S5 命令列解析與 `--uninstall --quiet` 分支之後、S10 單一實例互斥鎖之前，對安裝程式（不含 `shanjie-maintain.exe`，所以使用者在 ARM64 上直接裝了 x64 的 MSI 時，「設定 → 應用程式」的解除安裝與修改照舊可用）動態取得 `IsWow64Process2`（`GetModuleHandleW("kernel32.dll")` 加 `GetProcAddress`，DLL 層級的匯入不變，MessageBoxW 本來就在匯入表），只看 `pNativeMachine == 0xAA64`（`should_block`，取不到函式或呼叫失敗當 `None`、照常繼續；不用 `GetNativeSystemInfo`、`IsWow64Process` 或環境變數當備援，模擬執行時它們回報 AMD64、環境變數可被上層程序改）。被擋下時顯示一個無擁有者視窗的訊息框（`MB_OK | MB_ICONINFORMATION`，文字只由常數與編譯期版本組成，點名 `bopomola-<版本>-arm64-setup.exe`），按確定後以 `1633`（`ERROR_INSTALL_PLATFORM_UNSUPPORTED`）結束，不解出、不安裝。無效的命令列照舊回 `87`、不開視窗。`check-setup.ps1 -Arch x64|arm64` 要求對應的 PE 機器碼（`8664`／`AA64`）與內嵌 MSI 的平台相符。
- **安全強化與閘門（`check-setup.ps1`、`check-msi.ps1`）**：
  - 靜態 CRT、`/DYNAMICBASE`、`/HIGHENTROPYVA`、`/NXCOMPAT`、GUI 子系統、嚴格靜態匯入白名單（僅限 `kernel32`、`user32`、`gdi32`、`advapi32`、`ntdll`、`comctl32` 與非 CRT／非網路 `api-ms-win-core-*`）；啟動開頭即安裝靜默 panic hook（R2）、`SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)` 與 `SetCurrentDirectoryW(<System32>)`，之後才以 `LoadLibraryExW(..., LOAD_LIBRARY_SEARCH_SYSTEM32)` 動態載入 `imm32.dll`（`ImmDisableIME(u32::MAX)`）、`msi.dll`、`dwmapi.dll`、`uxtheme.dll`、`bcrypt.dll`（及僅限 Medium 非提升狀態開啟硬編碼 `ms-settings:regionlanguage` 之 `shell32.dll`）。
  - 內嵌 MSI（`RT_RCDATA` ID 101）以 `BCryptGenRandom` 128-bit 目錄名、原子受保護 DACL、無 `FILE_SHARE_DELETE` 釘住目錄 handle，先完成 `!REPARSE_POINT` 與擁有者驗證後才建構 `ExtractedMsi`（驗證失敗僅關閉 handle，絕不對未驗證目錄呼叫 `DeleteFileW`/`RemoveDirectoryW`），再以 `CREATE_NEW | FILE_FLAG_OPEN_REPARSE_POINT` 邊寫邊算 SHA-256 比對編譯期 `EMBEDDED_MSI_SHA256`，並以 RAII `Drop` 全路徑清除（僅在檔案實際建立後才呼叫 `DeleteFileW`）。
  - 已安裝產品偵測以有界列舉（上限 64 筆）呼叫 `MsiEnumRelatedProductsW(UPGRADE_CODE, ...)`，每筆皆以動態載入的 `MsiGetProductInfoExW(..., NULL, MSIINSTALLCONTEXT_MACHINE, "VersionString", ...)` 嚴格過濾為每機（per-machine）安裝並略過 per-user 產品；呼叫 `MsiConfigureProductExW`（含互動修復／解除安裝與 `--uninstall --quiet`）前再次以 `MsiGetProductInfoExW(..., MSIINSTALLCONTEXT_MACHINE, ...)` 複檢，不符則 fail-closed 回傳 `1605`（`ERROR_UNKNOWN_PRODUCT`）。封閉 CLI 白名單僅收 `[]`、`["--uninstall"]`、`["--modify"]`、`["--repair"]`、`["--uninstall", "--quiet"]`；`--uninstall --quiet` 嚴格無頭且固定 `KEEPSETTINGS=1 KEEPMEMORY=1`；所有 MSI 屬性皆編譯期字面；`MsiSetExternalUIRecord`（以 `Box::into_raw` 裸指標保存上下文並於 `Drop` 先反註冊再回收）與 `WndProc` 全包 `catch_unwind`，`INSTALLMESSAGE_FILESINUSE` 先過濾自身程序後再提示，UI 錯誤框僅出固定中文與數字代碼（零路徑／使用者名稱）。
  - `shanjie-setup` 的 opt-in 測試特性 `test-fail` 匯出 `SjMarkTestFail` 並附加 `WIXFAILWHENDEFERRED=1`，僅供 VM Variant-T 回滾驗證，`check-setup.ps1`、`check-msi.ps1` 與 `release.yml` 一律致命拒絕。
