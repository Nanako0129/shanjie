# WIN-FIX-C 契約：非組字首鍵 PendingKey 復原與斷路器邊界

> 主機仍存活但回覆變慢時，任何注音輸入法按鍵（含組字結束後開始新組字的第一個鍵）都必須由 `PendingKey` 吃下並等待遲到回覆，絕不交給斷路器以原始 ASCII 直通進應用程式。

## 目錄

- [1. 意圖與要做到什麼](#1-意圖與要做到什麼)
- [2. 問題現象與根因證據](#2-問題現象與根因證據)
- [3. 狀態機與模組改動設計](#3-狀態機與模組改動設計)
- [4. 斷路器邊界、跳開後處理與微軟注音對照](#4-斷路器邊界跳開後處理與微軟注音對照)
- [5. 怎麼看到它有效](#5-怎麼看到它有效)
- [6. 驗收條件](#6-驗收條件)
- [7. 停止條件、回退與風險邊界](#7-停止條件回退與風險邊界)
- [8. 範圍與範圍外](#8-範圍與範圍外)

---

## 1. 意圖與要做到什麼

在 `WIN-FIX-B`（PR `#246`，merge commit `a4d173ed`）之後，Windows TSF TIP 已能在**組字進行中**（`composing == true`）吸收主機 0.5–5.0 秒的慢回覆而不撕組字。然而在 `win-e2e-r5` 的卡主機情境 (d) 實測中，組字剛剛結束（`Enter` 送出中文字後，`composing == false`）的瞬間若主機持續變慢，開始新組字的第一個注音鍵不會進入 `PendingKey`，反而會關閉管線、累計逾時並觸發 10 秒斷路器，導致後續注音鍵以原始 ASCII（例如 `u3`）直通進應用程式。

`WIN-FIX-C` 沿用 `WIN-FIX-B` 的 `PendingKey` 精神，將「0 位元組 `ERR_TIMEOUT (1460)` 進入 `PendingKey`、保持管線開啟、不累計斷路器逾時」的行為擴展至**非組字狀態（idle）啟動新組字的首鍵**，並確保斷路器只保留給主機真正不在或徹底無回應的情境（管線斷裂、主機崩潰、5 秒視窗完全無回覆）。

---

## 2. 問題現象與根因證據

在 `a4d173ed` 的雙機卡主機 (d) 實測（脈衝暫停 `shanjie-host.exe` 900 ms／恢復 80 ms，持續 29 輪）中，已量測到以下行為：

| 平台 | 組字中慢鍵 UI 延遲（`EV_KEY(3)`） | 組字中是否跳斷路器 | 組字結束後首鍵現象 | 結果文字 |
|---|---|---|---|---|
| Win11（`d1-timing-9644.txt`） | 5 鍵進 `PendingKey`：`622–1070 ms`（另 3 鍵 `231–314 ms`） | 否（`42=0`、`52=0`、`63=0`） | 該趟未在空組字首鍵撞到逾時 | `測試你` |
| Win10（`d1-timing-9948.txt`） | 3 鍵進 `PendingKey`：`771–1138 ms`（L437–473） | 否（組字中 `42=0`） | L485–486 `Enter` 送出「測試」後，下一鍵 `s` 在 `composing == false` 撞上 1460（L489），關管線並設 `TIMEOUTS=1`；次鍵 `u` 重連 `handshake` 再撞 1460（L490），`TIMEOUTS=2` 跳開 10 秒斷路器（L491–493 `EV_TEST_UNUSABLE(42)` ×3） | `測試u3` |

程式碼層面共有三處限制聯手造成此缺口（基準 `origin/main` `a4d173ed`）：

| 模組與位置 | 現況行為 | 導致的缺口 |
|---|---|---|
| `windows/tip/src/client.rs:995` | `key_attempt_conn` 僅在 `composing && code == ERR_TIMEOUT_CODE && read == 0` 時進入 `PendingKey` | 非組字首鍵 0 位元組逾時時落入 `else` 分支，呼叫 `port.on_failed(1460)`、關閉存活中的具名管線並回傳 `Reply::Pass`，使下一鍵重連 `handshake` 再逾時即跳斷路器 |
| `windows/tip/src/poll.rs:251,348-351,362-367` | `Req.comp` 為非可選 `usize`，`tick_pending_key` 在 `comp == None` 時直接清除 `PendingKey` 並回傳 `None` | 非組字首鍵尚未開啟 `ITfComposition`（`comp == None`），30 ms 計時器無法排入 `ASYNC_WRITE` 收割遲到回覆或執行 5 秒逾時收尾 |
| `windows/tip/src/tip.rs:543,570,1490-1511,1536-1562,2061-2100,2546-2556` | `TextService` 僅透過 `self.comp` 持有 `ITfContext`；`poll_tick`、`pending_key_session`、`handle_cand_action` 在 `comp == None` 時不送出收割 session；`test_key_down` 未把 `client::has_pending_key()` 視為組字中 | 30 ms 計時器無法開新組字；首鍵尚在 `PendingKey` 等待期間，後續一聲空白鍵、`Backspace`、`Enter` 等僅於組字中攔截的按鍵會在 `OnTestKeyDown` 漏給 App，或重複呼叫 `client::ready()` |

---

## 3. 狀態機與模組改動設計

```mermaid
flowchart TD
    A["OnTestKeyDown: 檢查 blocked / keyboard_open / may_eat"] -->|"has_pending_key() == true"| B["視為 composing=true 吃下 K+1（不呼叫 ready）"]
    A -->|"idle 且 may_eat == true"| C["client::ready() 確認或背景啟動主機"]
    C -->|"就緒"| D["OnKeyDown -> client::key()"]
    C -->|"主機真不在或斷路器開啟"| Z["EV_TEST_UNUSABLE(42) -> 直通 App"]
    D -->|"500 ms 內收到 Out"| E["doc::apply() 正常開啟或更新組字"]
    D -->|"Step::Read code=1460 且 read=0（不論 composing 真假）"| F["進入 PendingKey（保持管線、不計 TIMEOUTS、存 pending_ctx、啟動 30 ms Poller）"]
    F -->|"30 ms Timer 偵測 Ready"| G["ASYNC_WRITE 使用 comp.ctx 或 pending_ctx 收割 Out -> doc::apply() 開啟新組字並重設 TIMEOUTS=0"]
    F -->|"K+1 到達"| H["reap_pending_key(500 ms) 收割 K；若已到則重算 composing 後送出 K+1，否則吃掉 K+1 (STILL_PENDING_EAT)"]
    F -->|"Esc 到達"| I["零 I/O 本機逃生 (ESC_ESCAPE=5)，關閉管線、清組字與 pending_ctx、不計 TIMEOUTS"]
    F -->|"滿 5 秒無回覆 (TIMEOUT_5S=6)"| J["關閉管線、end_stale（若 comp 存在）、清 pending_ctx、累計 TIMEOUTS (+1)"]
    F -->|"管線斷裂／主機崩潰 (BROKEN_OR_BAD=7)"| K["關閉管線、end_stale（若 comp 存在）、清 pending_ctx、不累加 TIMEOUTS"]
    F -->|"焦點離開／Deactivate／OnCompositionTerminated"| L["以 comp.ctx 或 pending_ctx 送出 Release { ctx } + transfer_pending_to_late (FOCUS_LATE=9)、清 pending_ctx 並停止 Poller"]
```

### 3.1 各模組契約要求

| 模組 | 變更項目 | 不變量與安全邊界 |
|---|---|---|
| `windows/tip/src/client.rs` | `key_attempt_conn` 移除 `composing` 閘門，凡 `Step::Read { code: ERR_TIMEOUT_CODE, read: 0, .. }` 一律進入 `PendingKey` 且設定 `core.composing = composing`（不對 idle 首鍵誤設 `true`）；`EV_PENDING_KEY(ENTER=1)` 的 `col2` 改為 `0`（原已在組字）或 `1`（idle 首鍵）；`idle_tick` 保持 `!l.core.composing && l.core.pending_key.is_none()` 才關閉管線；`finish_out` 依實際 `Out.preedit` 更新 `core.composing` 並歸零 `TIMEOUTS` | `PendingKey` 進入路徑僅寫診斷 `EV_IO_FAILED(62, 1460)`，絕不呼叫 `on_failed`（不加 `TIMEOUTS`）；`read > 0` 半包逾時、`Step::Write` 逾時、`TIMEOUT_5S`（5 秒無回覆）才呼叫 `on_failed(1460)`；`BROKEN_OR_BAD` 關閉管線且不把非逾時錯誤計為逾時 |
| `windows/tip/src/poll.rs` | `Req.comp` 改為 `Option<usize>`；`tick_pending_key(now_ms, comp: Option<usize>)` 與 `begin_pending_key_session(req, comp: Option<usize>)` 支援 `comp == None`，不再因 `comp == None` 清除 `PendingKey` | 一般 `Rerank`／`Pred` 輪詢（`tick`）維持要求 `Some(comp)` 不變；`generation` 單調遞增防過期 async session 的性質維持不變 |
| `windows/tip/src/tip.rs` | 新增 `pending_ctx: RefCell<Option<ITfContext>>` 與 `pending_key_meta` 成對管理：(a) `clear_pending_key_meta()` 同時清空 `pending_key_meta` 與 `pending_ctx`；(b) `RealPendingKeyPort::take_pending_meta` 同時清空 `pending_ctx`，`RealPendingKeyPort::set_pending_meta` 同時寫入 `Some(self.ctx.clone())`；(c) `WinFocusPort::clear_pending_meta` 委派 `clear_pending_key_meta()`；(d) `key_down` 與 `handle_cand_action` 的 `Reply::Pending` 分支同步寫入 `pending_ctx`。`poll_tick` 先解析 `ctx = comp.ctx.or(pending_ctx)` 再呼叫 `tick_pending_key`（若 `ctx == None` 則清 `pending_key_meta`/`pending_ctx`、呼叫 `transfer_pending_to_late()` 與 `poll_ended()`，避免 `Poller.asked` 永久卡死）；`pending_key_session` 與 `handle_cand_action` 皆以 `comp.ctx` 優先、否則取 `pending_ctx`。焦點轉移路徑（`end_own_composition` 涵蓋 `OnSetFocus`／`OnKillThreadFocus`／`Deactivate`，以及 `OnSetThreadFocus` 於 `comp == None` 時）先取出 `pending_ctx`，計算 `release_ctx = open.map(ctx_id).or(pending_ctx.map(ctx_id))` 傳入 `process_focus_transfer` 送出 `ClientMsg::Release { ctx }` 並轉 `late`（`OnSetThreadFocus` 若有 `pending_ctx` 亦呼叫 `poll_ended()`）。`test_key_down` 計算 `composing` 時納入 `client::has_pending_key()` | `pending_ctx` 於所有正常收割、5 秒逾時、管線斷裂、`Esc` 逃生、焦點轉移、`OnCompositionTerminated`、`Deactivate` 與 `Drop` 全路徑必歸 `None`，不得外洩 COM 參考；焦點離開 idle `PendingKey` 時必送 `ClientMsg::Release { ctx }`，避免主機殘留幽靈組字；`OnTestKeyDown` 於 `has_pending_key() == true` 時吃下 `Space`（一聲）、`Backspace`、`Enter` 與方向鍵，避免首鍵未收割前亂序漏字；因進入 `PendingKey` 時 `OnKeyDown` 已回傳 `pfEaten = TRUE`，延遲收割 `Out(K)` 時以 `claimed = true`（已吃鍵，例如在 `PendingKeyMeta` 記錄 `composing_before = true` 或收割路徑對 `passthrough_commit_char` 傳 `true`）呼叫 `passthrough_commit_char`，確保 idle 首鍵若回 `!out.core_error && !out.handled && out.preedit.is_empty() && out.candidate_selected < 0` 時仍以 `insert_passthrough_ascii` 補印可列印 ASCII 而不靜默吞鍵 |
| `windows/tip/src/timing.rs` 與 `docs/spec/windows-tip.md` | 更新 `EV_PENDING_KEY` `ENTER(1)` 的 `col2` 說明（`0`＝組字中、`1`＝非組字首鍵）；同步更新 `docs/spec/windows-tip.md` §5.4、§5.6、§5.8 | R2 隱私規則維持不變：任何 timing 事件與日誌只記錄純數字，絕不寫入按鍵字元、注音或候選字 |

> **注意：** 若主機已處於慢速狀態且管線尚未建立（例如新開視窗冷連線），`OnTestKeyDown` 內的 `client::ready()` 會走 `connect()` → `handshake()`（500 ms 上限）。本片不在 `OnTestKeyDown` 同步訊息處理裡把 `handshake` 逾時拉長到 5 秒（避免卡死視窗事件迴圈）；一旦連線已建立（包含所有連續輸入與組字結束後的下一句），管線保持開啟，不重走 `handshake()`。

---

## 4. 斷路器邊界、跳開後處理與微軟注音對照

### 4.1 斷路器何時跳、跳了之後怎麼處理

| 故障類型 | 行為與錯誤碼 | 是否跳開 10 秒斷路器 | 跳開／退場後的處理 |
|---|---|---|---|
| 主機存活但回覆慢（0.5–4.9 秒，管線開啟） | `Step::Read` `ERR_TIMEOUT(1460)` 且 `read == 0`（不論組字中或 idle 首鍵） | **否**（進入 `PendingKey`，不累計 `TIMEOUTS`） | 保持管線開啟、吃鍵並由 30 ms 計時器或 `K+1` 收割遲到回覆；UI 每鍵延遲約為實際主機回覆時間（實測約 0.6–1.1 秒），0 個原始 ASCII 外洩 |
| 單次 5 秒視窗完全無回覆（`TIMEOUT_5S`） | `PendingKey` 達 5,000 ms 截止仍無回覆（tag `6`） | 累計 `TIMEOUTS`（`0 -> 1`），**單次不跳** | 關閉管線、若有組字則呼叫 `end_stale()` 結束（idle 狀態則無需結束組字）、清除 `pending_key_meta`／`pending_ctx`、吃掉當下按鍵不撕生注音；若主機隨即恢復（如卡主機案例 c），下一鍵立即重連恢復中文輸入 |
| 連續 2 次 5 秒無回覆（累計 ≥ 10 秒無回應，或連續 2 次 `handshake`/`Write`/半包逾時） | `TIMEOUTS` 達 `2` | **是**（開啟 `BREAKER_UNTIL = now + 10 s`） | 10 秒內 `OnTestKeyDown` 立刻回傳 `FALSE`（記錄 `EV_TEST_UNUSABLE(42)`），不發起任何阻塞 I/O，按鍵直接交給應用程式；10 秒冷卻期滿後，下一鍵自動重新嘗試連線，主機恢復即自動復原中文輸入 |
| 管線斷裂／主機崩潰／主機不存在 | `ERROR_BROKEN_PIPE(109)`、`ERROR_PIPE_NOT_CONNECTED(233)`、`ERROR_FILE_NOT_FOUND(2)` | 不以逾時斷路器鎖死 10 秒；改走 `BACKOFF`（10 秒背景重啟節流，`client.rs:183,1629`） | 若在組字或 `PendingKey` 中斷裂（`BROKEN_OR_BAD=7`）：關閉管線、結束殘留組字、吃掉當鍵避免撕生注音。下一鍵在 idle 狀態呼叫 `client::ready()` 時，若偵測管線不存在則背景拉起新 `shanjie-host.exe` 並於 `BACKOFF`（10 秒）節流期間以 `EV_TEST_UNUSABLE(42)` 直通，直到新主機就緒 |
| 伺服器明確拒收（`Refuse { 1 }` 協定不合／`Refuse { 3 }` 客戶端上限） | `PERMANENT = true` 或 `COOLDOWN_UNTIL = now + 60 s` | **是**（永久或 60 秒） | 立刻在 `OnTestKeyDown` 回傳 `FALSE` 直通，避免無意義重連風暴 |

### 4.2 與微軟注音的對照及設計理由

> **注意：** 微軟注音（`ChtIme`）屬 Windows 系統內建 TSF 服務，其內部服務卡死與程序崩潰行為以下係依 Windows TSF 架構與公開文件推論，未對系統程序施加 `NtSuspendProcess` 實測，不在此宣稱未量測的數字。

| 面向 | 微軟注音（Windows 內建 TSF 架構） | 善解輸入法（`WIN-FIX-C` 外部常駐程序架構） | 設計理由 |
|---|---|---|---|
| 後端忙碌或系統高負載變慢 | TSF 服務在行程內／系統服務中處理按鍵，變慢時仍將按鍵留在輸入法管線中消化，不會把未轉換的注音英文鍵（如 `u3`）當成原始 ASCII 吐進文件 | 只要 `shanjie-host.exe` 仍活著且 5 秒內回覆，不論組字中或剛送出後的新字首鍵，一律由 `PendingKey` 收下並等待遲到回覆，0 個原始 ASCII 漏進文件 | 在主機存活但變慢的真實情境（Defender 掃描、記憶體壓力、低優先權排程）下，與微軟注音達成一致的使用者體驗：慢一點但字不錯亂、不爆生注音／英數亂碼 |
| 後端真正失效（崩潰、無回應超過容忍上限） | 當 TSF 文字服務無法啟用或行程異常退出時，Windows 退回基本鍵盤配置讓按鍵直達應用程式，不讓應用程式永久失去鍵盤輸入能力 | 連續 2 次 5 秒無回覆（或主機程序已死重啟中）才開放直通（10 秒斷路器或 10 秒 `BACKOFF` 重啟節流），期間不阻塞 UI 執行緒且冷卻後自動重連 | 外部行程架構若在主機真死時無限吃鍵，會把使用者鎖死在編輯器、終端機與系統視窗中無法存檔或排除故障；fail-open 僅限於確認主機失聯，兼顧防亂碼與系統可用性 |

---

## 5. 怎麼看到它有效

由開發者與獨立 `pilotfish-verifier` 在 188 的 Win11 與 Win10 兩台 VM 執行卡主機測試與回歸腳本，直接觀察記事本與執行方塊的剪貼簿讀回結果、螢幕截圖與 `d1-timing-*.txt` 事件列：在主機持續脈衝慢速（每鍵回覆 0.6–4.9 秒）期間，先輸入完一句「測試」並按 `Enter` 結束組字，接著立刻輸入下一個字「你」（`s u 3 enter`），記事本讀回完整「測試你」、0 個原始 ASCII（不再出現 `測試u3`），`d1-timing-*.txt` 記錄 idle 首鍵的 `EV_PENDING_KEY(81)` `ENTER(1, col2=1)` → `REAP_TIMER(2)`／`REAP_NEXT_KEY(3)`，且全程 `EV_TEST_UNUSABLE(42) = 0`、`EV_KD_UNUSABLE(52) = 0`。

---

## 6. 驗收條件

本片須同時滿足以下全部條件，方可視為完成：

| 編號 | 驗收項目 | 通過標準 | 驗證方式 |
|---|---|---|---|
| AC-1 | 單元測試（Mac／188／CI） | `client.rs`、`poll.rs`、`tip.rs` 新增並通過測試涵蓋：(1) idle 首鍵 0 位元組 `1460` 進 `PendingKey`（`ENTER` `col2=1`、`core.composing == false`）且不增 `TIMEOUTS`；(2) `Poller` 於 `comp == None` 正常觸發 30 ms 收割並開啟新組字；(3) idle `PendingKey` 期間 `Space`/`Backspace`/`Enter` 與一般注音鍵於 `OnTestKeyDown` 被吃下並於 `OnKeyDown` 接續收割；(4) idle `PendingKey` 延遲收割回傳 `!out.handled && out.preedit.is_empty()` 時以 `claimed = true` 走 `insert_passthrough_ascii` 補印可列印 ASCII（不靜默吞鍵）；(5) idle `PendingKey` 期間 `Esc` 零 I/O 逃生、5 秒逾時（單次不跳斷路器、連續 2 次 5 秒逾時跳 10 秒斷路器）、焦點切換呼叫 `process_focus_transfer(Some(ctx_id))` 同時送出 `release_host(ctx_id)` 與 `transfer_pending_to_late` 並清空 `pending_ctx`；(6) `BROKEN_OR_BAD` 關管線不誤增 `TIMEOUTS` | `cargo +stable test`（`shanjie-tip` 完整測試與 188 Windows build/test） |
| AC-2 | 188 雙機重跑卡主機 (d) | Win11 與 Win10 兩台 VM 重跑卡主機 (d)（0.6–4.9 秒／鍵持續慢速）：讀回文字 **0 個原始按鍵（ASCII）**、`EV_TEST_UNUSABLE(42) = 0`、`EV_KD_UNUSABLE(52) = 0`、`EV_PASS(63) = 0`，照實記錄每鍵 UI 延遲（約 0.6–1.1 秒）與 timing 行號＋截圖 | 188 雙機實測（待 188 VM 歸還後執行） |
| AC-3 | 188 雙機新增情境：組字結束後主機持續慢立刻打下一個字 | Win11 與 Win10 兩台 VM 在主機脈衝慢速下，連續完成「組字 → `Enter` 送出（組字清空）→ 立刻打下一個詞（含首鍵為注音鍵且撞上 >500 ms 逾時）」至少 2 輪：讀回文字 **0 個原始按鍵（ASCII）**，timing 見 `EV_PENDING_KEY(81)` `ENTER(1, 1)` 後接 `REAP_TIMER(2)` 或 `REAP_NEXT_KEY(3)` 且 `42=0`、`52=0`，附 timing 行號與截圖 | 188 雙機實測（擴充或伴隨卡主機腳本，腳本先過 fresh verifier） |
| AC-4 | 188 雙機卡主機 (a)–(c) 回歸 | Win11 與 Win10 兩台 VM 的 (a) `ESC_ESCAPE(5)`、(b) `PICK_DISCARD(8)` + `REAP_TIMER(2)`、(c) `TIMEOUT_5S(6)`（計數 1 且恢復後打「測試」正常）全部 **PASS**，附 timing 行號與截圖 | 188 雙機實測 |
| AC-5 | 188 雙機 `r5` 記事本與執行方塊不錄影回歸 | Win11 與 Win10 兩台 VM 在 Priority 4 下重跑 `r5` 記事本（`np1`–`np7a`）與執行方塊（`run1`–`run6`）不錄影回歸，**0 生注音** | 188 雙機實測 |
| AC-6 | 雙 fresh `pilotfish-verifier` 與 CI | 1 名 fresh `pilotfish-verifier` 程式審查 `CONFIRMED`（0 未處置問題）＋1 名 fresh `pilotfish-verifier` 結果驗收 `CONFIRMED`＋GitHub Actions Windows CI 全綠；合併後於 188 照 AC-2～AC-5 實跑並交件 | 雙 verifier＋CI＋188 實跑 |

---

## 7. 停止條件、回退與風險邊界

| 項目 | 規格 |
|---|---|
| 停止條件 | (1) 任何改動需觸及凍結路徑（`core/`、`cli/`、`data/`、`macos/`、`Cargo.*`）；(2) 實測出現任何 COM 參考洩漏、Win10/Win11 記事本或執行方塊焦點卡死、或 `OnTestKeyDown` 吃鍵導致非輸入法狀態（如英文模式／Caps Lock／已跳斷路器）漏失或誤吃按鍵；(3) 任一卡主機案例 (a)–(d) 或新增情境在任一台 VM 未通過；(4) 188 VM 在收到指揮「188 還給 agy」前一律禁止觸碰 |
| 回退方式 | 獨立分支與獨立 PR（`fix/win-tip-idle-pending-key`），以單一 merge commit 進 `main`，必要時可單純 `git revert -m 1 <merge_sha>` 完整回退至 `WIN-FIX-B`（`a4d173ed`）行為，無資料遷移或登錄檔格式變更 |
| 預算與範圍控管 | 僅限單一 Windows PR；所有 188 測試腳本須先經 fresh `pilotfish-verifier` 審過再執行，VM 結束須驗證 `RECOVER-RESULT vm=Off checkpoints=clean-base marker=absent` |

---

## 8. 範圍與範圍外

| 歸類 | 內容 |
|---|---|
| **範圍內** | `windows/tip/src/{client.rs,poll.rs,tip.rs,timing.rs}`（及既有模組內單元測試）、`docs/spec/windows-tip.md`、`docs/contracts/win-fix-c.md`，以及本機不進版控之卡主機測試腳本 |
| **範圍外** | `core/`、`cli/`、`data/`、`macos/`、`Cargo.toml`／`Cargo.lock`（發版凍結路徑，禁止改動）；`WIN-FIX-D`（候選窗對齊游標，另開獨立 worktree 與 PR 平行進行）；更改 500 ms `REPLY_MS` 或 5,000 ms `PENDING_KEY_TIMEOUT_MS` 常數；在 `OnTestKeyDown` 同步阻塞等待冷啟動 `handshake()`；修改 `shanjie-host.exe` 優先權或鎖架構（已由 `WIN-FIX-A` 完成）；PR `#223`（留待 WIN-FIX-C／D 合併與 188 驗收完成後再統一 rebase 更新） |
