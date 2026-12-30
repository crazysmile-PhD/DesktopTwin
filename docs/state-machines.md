# DesktopTwin 狀態機與回歸測試

本頁沿用 [v0.6.0 的稽核基準](https://github.com/crazysmile-PhD/DesktopTwin/tree/28d144b09c51f8bb5b649d7a64e0ffbaea9c0522) 編號，列出 53 個隱含流程與 8 個原本已有部分列舉的流程。編號描述一組有記憶的行為。多個流程可以共用同一個型別，也可以在同一時間分別處於不同狀態。

## 按編號驗證

在已裝好 Rust 與 Windows 建置工具的 Windows 環境，以 PowerShell 7 於儲存庫根目錄執行。預設略過需要原生視窗或額外環境的測試。

```powershell
./build/test-state-machines.ps1 -Id F01,A11,B02
./build/test-state-machines.ps1 -Release
cargo test --locked --all-features
```

在可執行原生視窗測試的獨立 Windows 測試桌面，可加入 `-IncludeNative`。這會執行選定案例中的隱藏視窗、ActiveX、程序內滑鼠註冊、本機輔助程序測試，以及工作排程器的唯讀查詢。腳本不會自動切換或建立測試桌面。

```powershell
./build/test-state-machines.ps1 -Id F01,A11,B02 -Release -IncludeNative
./build/test-state-machines.ps1 -Release -IncludeNative
```

[測試腳本](../build/test-state-machines.ps1) 先向編譯後的測試程式取得案例清單，再逐一核對[編號對照檔](../build/state-machine-tests.json)，按完整名稱去重後執行。同一項測試可以驗證數個編號。表中的「測試」連結指向該編號的完整測試名稱。若更新名稱，請同步調整對照檔。

## 先看 F01、A11、B02

### F01　相對輸入的失敗處理

主視窗的 `RelativeInput` 表示停用、持有助手或失敗。通道在第一個有效回覆前為 `Starting`，收到後才為 `Ready`。正常關閉經過 `Stopping` 到 `Stopped`。意外停止、錯誤分身的回覆及佇列溢位會進入 `Failed`。停止確認和遲到回覆都不能清除此結果。

每次啟動助手會取得 `InputId { epoch, serial }`。主視窗只處理目前的 ID。即使同一次 RDP 連線內關閉後立刻重新啟用，舊失敗也不能清掉新助手。`sessionInput.failure` 會顯示目前原因。詳見[本機控制介面](local-control.md)。

### A11　重新設定計時器

原生的 [KillTimer](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-killtimer) 會停止計時器，但已進入訊息佇列的 `WM_TIMER` 仍可能送達。連線、儲存、輸入、工具列、登出、位置與啟動提示七個用途各自持有一個排程。

| 事件 | 進入前 | 結果 |
|---|---|---|
| 安排或重設 | 任意 | 撤銷前一筆，取得新代號並進入 `Armed`。Windows 拒絕建立計時器時，轉入 `Fallback` 並保留原期限。 |
| 備援期限到達 | `Fallback` | 主迴圈把事件送到同一個信箱，轉為 `Queued`。重設或取消仍會使舊事件失效。 |
| 收到相符的 `WM_TIMER` | `Armed` | 停止原生計時器並轉為 `Queued`，透過同一個信箱交給主迴圈。 |
| 主迴圈消費相符代號 | `Queued` | 先移除該筆排程，再執行一次對應操作。 |
| 取消或關閉視窗 | 任意 | 解除登記。舊原生訊息、已投遞事件及重複訊息均無效。 |

### B02　控制與觀看的交界

「已受理」指主執行緒核對工作階段、權限和重複請求後，建立 `SingleLaunch` 並記下 `Dispatch::Single`。附加端在這一刻確認控制許可。授權只屬於該筆啟動，不能用來送鍵盤、滑鼠或另一筆啟動。詳見[背景端合約](agent.md)。

| 切換時的工作 | 切回觀看 | 斷線或分身更換 |
|---|---|---|
| 尚未受理的啟動、新輸入 | 拒絕寫入，停止捕捉 | 拒絕 |
| 已受理的單筆啟動 | 原工作繼續。共用助手會停止接收新操作，等已受理的視窗回報完成才退出 | 撤回原連線的工作，舊結果不得寫入新連線 |
| 需要提權的回覆 | 只顯示待確認，不會自動提權或重送 | 丟棄過期結果 |
| 清單批次 | 停止後續派送，保留已開啟的程式 | 取消尚未派送的項目 |
| 舊控制期間的桌面通知 | 忽略。再次切回控制仍然無效 | 忽略 |

[原生宿主整合測試](../src/app.rs#L2072) 使用實際視窗程序與計時器。它初始化 ActiveX，以測試資料提供登入、助手及程序回執。測試沒有建立 RDP 連線、提權、送出真實輸入或變更系統功能。原生測試不能取代實機 RDP、實體滑鼠、跨工作階段授權和系統還原驗收。

### H02　長路徑的原子寫入

同一份設定可以位於很深的資料夾。建立目錄之後，先用 [Rust 的 canonicalize](https://doc.rust-lang.org/std/fs/fn.canonicalize.html) 取得 Windows 延伸路徑，再建立同目錄的暫存檔。傳給 [MoveFileExW](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-movefileexw) 的來源與目的檔名都直接編碼為 UTF-16，保留替換及寫入確認旗標。測試涵蓋首次建立、取代、受保護版本和替換失敗時的清理。

## 逐項索引

型別連結指向實作位置。測試連結對應 `-Id` 可用的案例組合。

### A　連線、重試與關閉

| 編號 | 流程與型別 | 轉換規則 | 測試 |
|---|---|---|---|
| `A01` | 程序角色與單一實例<br>[`Role`](../src/lifecycle.rs#L6) [`Entry`](../src/lifecycle.rs#L11) [`Process`](../src/lifecycle.rs#L62) | GUI 區分提權、啟動與喚回舊視窗。背景程序可並存。確認退出後不再消費新操作。 | [2 項](../build/state-machine-tests.json#L2-L5) |
| `A02` | 第一次連線與系統功能<br>[`Consent`](../src/lifecycle.rs#L38) [`Feature`](../src/lifecycle.rs#L45) | 分開判斷使用者同意與系統功能。單次允許不改寫下次啟動的偏好。 | [1 項](../build/state-machine-tests.json#L6-L8) |
| `A03` | 連線所有權與分身身分<br>[`Link`](../src/control.rs#L17) [`Control`](../src/control.rs#L12) | 互斥鎖和分身 ID 一起移交，取鎖前後與登入時都核對 ID。原分身消失或被替換時不得沿用所有權。 | [2 項](../build/state-machine-tests.json#L9-L12) |
| `A04` | 連線世代與非同步取消<br>[`Generation`](../src/lifecycle.rs#L303) [`Activity`](../src/lifecycle.rs#L308) | 失效會撤回該次連線的工作，重連建立新的取消訊號。舊事件不能提交到新連線。 | [3 項](../build/state-machine-tests.json#L13-L17) |
| `A05` | RDP 控制項的使用與替換<br>[`RdpSlot`](../src/lifecycle.rs#L241) [`Advance`](../src/lifecycle.rs#L246) | 新控制項第一次可直接用。舊控制項必須先確認斷線，讀取錯誤不算已斷線。 | [2 項](../build/state-machine-tests.json#L18-L21) |
| `A06` | 重試預算與退避<br>[`Attempts`](../src/lifecycle.rs#L269) [`Retry`](../src/lifecycle.rs#L264) [`Due`](../src/lifecycle.rs#L153) | 同一次斷線只能消耗一次重試次數。提早送達的計時器按剩餘時間重排。 | [2 項](../build/state-machine-tests.json#L22-L25) |
| `A09` | 分身登出與停用<br>[`Close`](../src/lifecycle.rs#L96) [`CloseKind`](../src/lifecycle.rs#L91) [`Logoff`](../src/lifecycle.rs#L161) [`Phase`](../src/lifecycle.rs#L142) | 停用和退出有各自結果。逾時保留原分身限制，晚到的結果不能覆蓋後續連線。 | [4 項](../build/state-machine-tests.json#L26-L31) |
| `A11` | 訊息分派與計時器重設<br>[`Schedule`](../src/timers.rs#L28) [`State`](../src/timers.rs#L19) [`Binding`](../src/timers.rs#L118) | 每次設定計時器都用新識別碼。視窗收訊和主迴圈取信各檢查一次，取消和重設都會使舊訊息無效。 | [5 項](../build/state-machine-tests.json#L32-L38) |

### B　附加與控制管道

| 編號 | 流程與型別 | 轉換規則 | 測試 |
|---|---|---|---|
| `B01` | 附加既有分身<br>[`Link`](../src/control.rs#L17) | 附加端必須先核對快照與分身。斷線後轉為失聯，原實例不能自動接管或改綁其他分身。 | [4 項](../build/state-machine-tests.json#L39-L44) |
| `B02` | 觀看模式與輸入許可<br>[`Access`](../src/control.rs#L33) [`AttachedLaunch`](../src/control.rs#L59) [`Dispatch`](../src/control.rs#L244) [`SingleLaunch`](../src/app.rs#L50) | 切回觀看會撤銷新寫入與後續批次派送。已受理的單筆啟動仍綁定原分身，可完成並更新狀態。 | [7 項](../build/state-machine-tests.json#L45-L53) |
| `B03` | 狀態快照與退出權杖<br>[`Snapshot`](../src/control/agent.rs#L6) [`ExitIntent`](../src/common.rs#L414) | 退出權杖綁定上次報告的分身。確認時同時比對權杖、當前分身和登出意圖。 | [2 項](../build/state-machine-tests.json#L54-L57) |
| `B04` | 退出的兩階段確認<br>[`ExitHandshake`](../src/bridge.rs#L209) [`Snapshot`](../src/control/agent.rs#L6) | 回覆受理後必須收到位元組 1 才提交退出，主執行緒會再核對意圖。 | [3 項](../build/state-machine-tests.json#L58-L62) |
| `B06` | 附加與背景操作的接收助手<br>[`Receiver`](../src/control/agent.rs#L54) [`Slot`](../src/control/agent.rs#L56) | 工作執行緒發現分身已失聯便撤回該次連線。只重用同一分身內存活的接收端。傳輸失敗清除舊連線，下一次才重建。 | [2 項](../build/state-machine-tests.json#L63-L66) |

### C　助手與程序交接

| 編號 | 流程與型別 | 轉換規則 | 測試 |
|---|---|---|---|
| `C01` | 臨時工作、助手接入與刪除<br>[`Registration`](../src/bridge/task.rs#L5) [`Task`](../src/bridge/task.rs#L52) | 核對助手身分、模式與權限。刪除後必須明確查無該工作才能交出助手。查詢錯誤不算確認。 | [3 項](../build/state-machine-tests.json#L67-L71) |
| `C02` | 退出時等候助手清理<br>[`Tasks`](../src/bridge/task.rs#L112) [`InFlight`](../src/bridge/task.rs#L118) [`Cleanup`](../src/bridge/task.rs#L120) | 每個清理工作離開作用域後減少計數。退出時只等到全部完成或抵達期限。 | [1 項](../build/state-machine-tests.json#L72-L74) |
| `C03` | 普通助手的準備、借出與替代<br>[`WorkerState`](../src/bridge.rs#L424) [`WorkerSlot`](../src/bridge.rs#L430) [`Loan`](../src/bridge.rs#L503) | 準備、可用、借出和失敗彼此分開。只有確知助手不可用才走替代流程，不重送未確認的啟動。 | [3 項](../build/state-machine-tests.json#L75-L79) |
| `C04` | 普通助手的通知通道<br>[`Notifications`](../src/bridge.rs#L518) [`DesktopSource`](../src/common.rs#L397) | 通知和命令各自管理。通知失敗不影響已可用的助手，舊控制期間的通知會被拒絕。 | [3 項](../build/state-machine-tests.json#L80-L84) |
| `C05` | 啟動命令、回執與交接<br>[`Issued`](../src/bridge/receipt.rs#L5) [`Receipt`](../src/bridge/receipt.rs#L42) | 區分建立程序、重用視窗、提權與拒絕。先驗證 PID、分身與建立時間，才確認交接。 | [4 項](../build/state-machine-tests.json#L85-L90) |
| `C06` | 視窗監看管道<br>[`WatchStream`](../src/launch_watch.rs#L182) [`Watch`](../src/launch_watch.rs#L228) | 只接收預期助手的狀態。結束須有明確旗標，取消不回報錯誤，異常最多回報一次未知。 | [3 項](../build/state-machine-tests.json#L91-L95) |

### D　單筆啟動與視窗

| 編號 | 流程與型別 | 轉換規則 | 測試 |
|---|---|---|---|
| `D01` | 新分身的一次自動啟動<br>[`AutoStart`](../src/lifecycle.rs#L68) | 新建 GUI 分身的自動啟動機會只消耗一次。重設、既有分身及背景端不會誤觸。 | [1 項](../build/state-machine-tests.json#L96-L98) |
| `D02` | 單筆啟動與同檔去重<br>[`Admission`](../src/launch_watch.rs#L132) [`LastLaunch`](../src/launch_watch.rs#L37) [`LaunchState`](../src/common/launch.rs#L4) | 先判斷是否忙碌、同檔等待或可以重試。回執核對連線和序號，後續更新再核對 PID。 | [4 項](../build/state-machine-tests.json#L99-L104) |
| `D03` | 一次管理員確認與拒絕<br>[`Approval`](../src/launch_watch.rs#L161) | 拒絕、取消或分身已變都不會提交提權。在觀看模式收到 740 只會記錄待確認。 | [2 項](../build/state-machine-tests.json#L105-L108) |
| `D04` | 舊視窗重用與恢復<br>[`Recovery`](../src/launch_window.rs#L245) [`RecoveryAction`](../src/launch_window.rs#L236) | 重用視窗時核對程序身分，還原、移回畫面與啟用各自只發一次要求。 | [2 項](../build/state-machine-tests.json#L109-L112) |
| `D05` | 一般視窗出現與穩定觀察<br>[`Visibility`](../src/launch_watch/observation.rs#L20) [`Report`](../src/launch_watch/observation.rs#L5) | 短暫失去可見性會重算穩定時間，不延長整體觀察期限。區分啟動慢、失去回應和結束。 | [2 項](../build/state-machine-tests.json#L113-L116) |
| `D07` | 焦點請求與暫時切換按鈕<br>[`Ticket`](../src/launch_watch.rs#L287) [`Offer`](../src/launch_watch/observation.rs#L120) | 只讓有效的最新請求取得焦點。使用者切走或超過時限後，不再搶回焦點或重建切換按鈕。 | [2 項](../build/state-machine-tests.json#L117-L120) |
| `D08` | HoYoPlay 主視窗判定<br>[`Core`](../src/launch_watch/observation.rs#L73) | HoYoPlay 核心程序的 PID 與建立時間必須相符，並在期限內持續可見。啟動器退出不代表主視窗出現。 | [3 項](../build/state-machine-tests.json#L121-L125) |
| `D09` | HoYoPlay 單次授權<br>[`Proposal`](../src/hoyoplay.rs#L72) [`Decision`](../src/hoyoplay.rs#L78) [`Evidence`](../src/hoyoplay.rs#L101) | 一次確認綁定分身、Explorer 建立時間和安裝資訊，任一改變都必須重新核對。 | [1 項](../build/state-machine-tests.json#L126-L128) |
| `D10` | 啟動提示與結果留存<br>[`Badge`](../src/launch_watch.rs#L140) [`LastLaunch`](../src/launch_watch.rs#L37) [`Timer`](../src/timers.rs#L8) | 提示期限和啟動結果分開。計時器可更新或隱藏提示，不抹除最後結果。 | [2 項](../build/state-machine-tests.json#L129-L132) |

### E　清單與桌面事件

| 編號 | 流程與型別 | 轉換規則 | 測試 |
|---|---|---|---|
| `E01` | 啟動清單的初始化語意<br>[`LaunchList`](../src/settings.rs#L101) | 未設定才可帶入既有目標。明確清空、全未勾選與損壞清單不會重新填入舊目標。 | [2 項](../build/state-machine-tests.json#L133-L136) |
| `E02` | 清單編輯、儲存與執行<br>[`Editing`](../src/launch_list.rs#L50) [`Choice`](../src/launch_list.rs#L11) | 編輯只提交一次。取消放棄副本，儲存失敗阻止執行，多選錯誤不留下部分變更。 | [3 項](../build/state-machine-tests.json#L137-L141) |
| `E03` | 批次排隊、去重及取消<br>[`Queue`](../src/batch.rs#L91) [`Step`](../src/batch.rs#L97) [`Batch`](../src/batch.rs#L121) [`Dispatch`](../src/control.rs#L244) | 依勾選順序逐項去重及派送。取消只處理尚未派送的項目，舊批次回執不能解除新請求。 | [3 項](../build/state-machine-tests.json#L142-L146) |
| `E04` | 每列進度與整批完成<br>[`ListProgress`](../src/common.rs#L403) [`Row`](../src/batch.rs#L13) | 每列獨立進展。收到程序回執仍可能等待視窗，觀察結束後不再接受更新。 | [3 項](../build/state-machine-tests.json#L147-L151) |
| `E05` | 桌面雙擊與成對抬鍵<br>[`Gesture`](../src/shell_click.rs#L57) [`Clicks`](../src/shell_click.rs#L64) | 同區域和同一檢視才成立雙擊。發出項目與攔截配對抬鍵各消耗一次。 | [2 項](../build/state-machine-tests.json#L152-L155) |
| `E06` | 檔案總管錯誤對話框去重<br>[`Dialog`](../src/quick_open.rs#L203) [`Dialogs`](../src/quick_open.rs#L209) | 只在成功辨識時記錄提示。對話框結束或視窗代碼重用後可以再次通知。 | [2 項](../build/state-machine-tests.json#L156-L159) |

### F　相對滑鼠與輸入

| 編號 | 流程與型別 | 轉換規則 | 測試 |
|---|---|---|---|
| `F01` | 相對輸入助手的存續<br>[`RelativeInput`](../src/input.rs#L327) [`Channel`](../src/input.rs#L231) [`InputId`](../src/common.rs#L387) | 同一條連線內每次重啟助手都換序號。失敗會清理資源並保留原因，舊助手不能停用替代助手。 | [6 項](../build/state-machine-tests.json#L160-L167) |
| `F02` | 前景、輪詢與滑鼠捕捉<br>[`Capture`](../src/input/capture.rs#L41) | 只有前景、控制模式、通道就緒且游標條件符合時才捕捉。失焦或停用會釋放捕捉。 | [2 項](../build/state-machine-tests.json#L168-L171) |
| `F03` | Ctrl＋Alt 手動釋放與重新捕捉<br>[`Gate`](../src/input/capture.rs#L6) | Ctrl＋Alt 手動釋放會跨過暫停輪詢。必須完成有效點擊才能重新捕捉。 | [2 項](../build/state-machine-tests.json#L172-L175) |
| `F04` | Raw Input 登記與座標基準<br>[`RawDevice`](../src/input/capture.rs#L106) [`Axis`](../src/input/capture.rs#L87) | 捕捉期間持有原始輸入註冊，離開時恢復原註冊。切換相對與絕對座標時重建基準。 | [2 項](../build/state-machine-tests.json#L176-L179) |
| `F05` | 輸入租約、撤銷與心跳<br>[`Lease`](../src/input/transport.rs#L6) [`Pump`](../src/input/transport.rs#L81) [`Step`](../src/input/transport.rs#L87) | 租約到期或撤銷後必須先解除舊狀態。重新取得租約也不能跳過重設封包。 | [5 項](../build/state-machine-tests.json#L180-L186) |
| `F06` | 輸入佇列背壓與停止<br>[`Enqueue`](../src/input/transport.rs#L34) [`Queue`](../src/input.rs#L249) [`Channel`](../src/input.rs#L231) | 只合併相鄰的有效位移。佇列溢位立即停止捕捉，停止確認不會清除失敗原因。 | [3 項](../build/state-machine-tests.json#L187-L191) |
| `F07` | 接收端啟用、釋放與終止<br>[`Receiver`](../src/input.rs#L124) [`Packet`](../src/input.rs#L13) | 接收端未啟用時不注入輸入。讀取完成時若已過期，釋放舊按鍵並停止接收。啟用、解除、逾時和結束各有明確的允許操作。 | [3 項](../build/state-machine-tests.json#L192-L196) |
| `F08` | 逐鍵與逐按鈕所有權<br>[`KeyChange`](../src/input.rs#L60) [`Held`](../src/input.rs#L59) | 注入成功才記錄按下或放開。重複按下及未持有的抬鍵會忽略，釋放失敗保留重試資訊。 | [3 項](../build/state-machine-tests.json#L197-L201) |

### G　視窗與工具列

| 編號 | 流程與型別 | 轉換規則 | 測試 |
|---|---|---|---|
| `G01` | 主視窗可見性與系統匣<br>[`Visibility`](../src/window.rs#L10) [`Request`](../src/window.rs#L41) | 區分隱藏、最小化、前景和背景。視窗不可用或角色是背景端時不保存位置。 | [1 項](../build/state-machine-tests.json#L202-L204) |
| `G02` | 一般、小窗、全螢幕與置頂<br>[`Frame`](../src/window.rs#L61) [`Windowed`](../src/window.rs#L48) | 普通與小窗分開保存位置。全螢幕記住先前邊界，退出才復原並套用視窗偏好。 | [1 項](../build/state-machine-tests.json#L205-L207) |
| `G03` | 全螢幕工具列自動顯隱<br>[`Toolbar`](../src/window.rs#L132) [`BarUpdate`](../src/window.rs#L137) | 靠近邊緣或固定時顯示工具列。移開後按時隱藏，失焦停止輪詢。 | [1 項](../build/state-machine-tests.json#L208-L210) |
| `G04` | 遠端尺寸與本機排版<br>[`DesktopSize`](../src/rdp.rs#L157) [`LayoutState`](../src/ui.rs#L89) | 只接受目前控制項的有效尺寸。版面快照綁定宿主視窗，銷毀時解除。 | [3 項](../build/state-machine-tests.json#L211-L215) |
| `G05` | 工具列按壓與快捷版本<br>[`Press`](../src/ui.rs#L164) [`ButtonHit`](../src/ui.rs#L158) | 主畫面與工具列都要驗證按下和放開，快捷項目版本及控制期間必須一致。按壓一經消耗不能重複觸發。 | [3 項](../build/state-machine-tests.json#L216-L220) |
| `G06` | 拖放檔案的一次交接<br>[`DropSlot`](../src/ui.rs#L116) [`Drops`](../src/ui.rs#L125) | 只保留成功排入的最新拖放，只有目標視窗能取走一次。 | [2 項](../build/state-machine-tests.json#L221-L224) |
| `G07` | 模態視窗與輸入恢復<br>[`Interaction`](../src/window.rs#L173) [`Prompt`](../src/ui.rs#L1505) | 開啟模態視窗先停用輸入，返回時重新核對焦點、可用狀態與控制權。 | [2 項](../build/state-machine-tests.json#L225-L228) |

### H　設定、授權與還原

| 編號 | 流程與型別 | 轉換規則 | 測試 |
|---|---|---|---|
| `H01` | 設定版本與唯讀保護<br>[`Origin`](../src/settings.rs#L300) [`Settings`](../src/settings.rs#L353) | 分清不存在、損壞、讀取失敗和較新的設定。受保護的文件禁止自動寫回。 | [2 項](../build/state-machine-tests.json#L229-L232) |
| `H02` | 位置與設定的兩段延遲寫入<br>[`Persistence`](../src/settings.rs#L326) [`Timer`](../src/timers.rs#L8) | 位置與設定分段延遲。寫入成功才轉為乾淨，失敗保留待存狀態並清理暫存檔。 | [3 項](../build/state-machine-tests.json#L233-L237) |
| `H03` | 管理員自動啟動同意<br>[`AutoChange`](../src/settings.rs#L165) [`Launch`](../src/settings.rs#L139) | 管理員自動啟動同意只對確認過的目標與參數有效。更換命令會撤回原本同意。 | [2 項](../build/state-machine-tests.json#L238-L241) |
| `H04` | 目標歷史與快速開啟記憶<br>[`QuickHistory`](../src/launch_watch.rs#L13) [`Launch`](../src/settings.rs#L139) | 符合條件的視窗只記錄一次。清除歷史會取消尚未加入的項目，快速歷史不改動自動啟動。 | [2 項](../build/state-machine-tests.json#L242-L245) |
| `H05` | 幀間隔守護程序的租期<br>[`Channel`](../src/guard.rs#L143) [`Lease`](../src/guard.rs#L124) | 握手成功才保留守護程序。父程序退出、管道關閉或租期屆滿都可觸發還原。 | [1 項](../build/state-machine-tests.json#L246-L248) |
| `H06` | 跨程序、跨重啟的 DWM 還原<br>[`Interval`](../src/guard/journal.rs#L7) [`Journal`](../src/guard/journal.rs#L29) [`Restore`](../src/guard/journal.rs#L46) [`Store`](../src/guard/journal.rs#L34) | 暫改前先備份並核對原值。還原時保留外部變更。確認設定已寫入磁碟才能刪除備份，刪除後若無法同步，僅重試同步。 | [6 項](../build/state-machine-tests.json#L249-L256) |
| `H07` | 歷史問題與本次連線分離<br>[`History`](../src/issue.rs#L97) | 本次遇到的問題優先於舊檔案。清除即時連線錯誤不會抹除歷史問題。 | [1 項](../build/state-machine-tests.json#L257-L259) |

### I　幀率監測與錄製

| 編號 | 流程與型別 | 轉換規則 | 測試 |
|---|---|---|---|
| `I01` | 工具列幀率取樣與取消<br>[`History`](../src/fps.rs#L288) [`Sampling`](../src/fps.rs#L293) [`Reading`](../src/fps.rs#L301) | 切換取樣世代即停止舊工作。收到零值、等待中、重試中和過期結果分別處理。 | [3 項](../build/state-machine-tests.json#L260-L264) |
| `I02` | PDH 實例綁定與取樣有效性<br>[`Instance`](../src/fps.rs#L60) [`SampleClock`](../src/fps.rs#L101) | 查詢綁定同一分身與計數器實例。實例改變或取樣間隔無效時中止，不沿用錯誤基準。 | [2 項](../build/state-machine-tests.json#L265-L268) |
| `I03` | 遊戲錄製與 PresentMon 存續<br>[`Identity`](../src/fps.rs#L590) [`Validity`](../src/fps.rs#L595) [`Collection`](../src/fps.rs#L608) [`Collector`](../src/fps.rs#L624) | 錄製期間程序身分一旦失效就不可復原。收集程序逾時或退出失敗不能當成有效錄製。 | [2 項](../build/state-machine-tests.json#L269-L272) |
| `I04` | 事件串流解析與遺失記憶<br>[`Schema`](../src/fps.rs#L478) [`Frames`](../src/fps.rs#L490) [`Trace`](../src/fps.rs#L563) [`Readers`](../src/fps.rs#L644) | 先驗證欄位再逐列解析。等待資料與遺失紀錄兩個讀取端，拒絕不完整追蹤。 | [5 項](../build/state-machine-tests.json#L273-L279) |

### J　診斷與修復

| 編號 | 流程與型別 | 轉換規則 | 測試 |
|---|---|---|---|
| `J01` | 環境診斷的最新請求與歷史差集<br>[`Diagnostics`](../src/diag.rs#L453) [`Request`](../src/diag.rs#L430) [`History`](../src/diag.rs#L460) [`Delivery`](../src/diag.rs#L439) [`Choice`](../src/diag.rs#L445) [`ScanCoverage`](../src/common.rs#L429) | 修復完成前可檢查與複製報告，禁止再次修復、停用分身、正常退出或要求重啟。確認關閉後，尚未送達的檢查結果失效。只有最新報告能更新歷史。過時修復結果僅提示一次。快速或未完成的檢查不可清除需要完整複查的發現。 | [9 項](../build/state-machine-tests.json#L280-L290) |

## 相鄰流程與驗證界線

原稽核另列了 14 個相鄰流程。它們與上述狀態機互動，未另計入 61 個主要編號。它們的整合點如下。

| 稽核編號 | 相關行為 | 對應檔案 |
|---|---|---|
| A07、A08、A10 | 設定變更、對外顯示與錯誤處置 | [主程式](../src/app.rs)、[連線生命週期](../src/lifecycle.rs) |
| B05、B07 | 控制請求、管道讀寫與分幀 | [管道](../src/bridge.rs)、[請求驗證](../src/protocol.rs) |
| D06 | 短命啟動器將視窗交給另一程序 | [視窗觀察](../src/launch_watch.rs) |
| E07、E08 | 接收桌面提示、檢查或開啟項目 | [事件處理](../src/app.rs)、[控制權](../src/control.rs) |
| F09、F10 | GUI 診斷輸入、修飾鍵與背景手勢 | [主程式](../src/app.rs)、[背景操作](../src/agent.rs) |
| I05 | 錄製結果與失敗報告 | [幀率與錄製](../src/fps.rs) |
| J02 | 深度檢查、使用者確認與修復後再檢查 | [診斷](../src/diag.rs) |
| K01、K02 | PowerShell 啟動、附加、傳輸與退出 | [客戶端](../build/agent.ps1)、[管道測試](../build/test-control-client.ps1) |

狀態機測試使用可控制的時間、程序身分、訊號、管道或替代儲存介面。系統登錄的備份與還原在記憶體驗證。若要驗收實際分身，須在獨立測試機核對硬體輸入、斷線重連、UAC、登出、系統還原及實際錄製。請先保護該機的工作與設定。
