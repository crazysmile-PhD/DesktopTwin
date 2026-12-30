# DesktopTwin 原生 Rust 版

本目錄是 [DesktopTwin 2933ae82](https://github.com/crazysmile-PhD/DesktopTwin/tree/2933ae82c09fb5fd93f25b63fa63ed3aa5b4423b) 的 Windows x64 移植。GUI、RDP 事件、分身啟動代理、控制通道、相對輸入、環境檢查、設定儲存與幀率記錄器均使用 Rust。直接使用系統的 Win32、ATL、RDP ActiveX、WTS、DWM 和 PDH。使用者介面為原生視窗，沿用原版的簡體中文資源。PowerShell 客戶端沿用原版的協定。遊戲幀率選用 Intel PresentMon。主程式不需要安裝 .NET。

## 執行

1. 將執行包完整解壓到可寫入的本機資料夾。需要 Windows Child Sessions 和系統 RDP 用戶端控制項。雙擊 DesktopTwin.exe 時會向 Windows 請求一次管理員權限，讓你在目前的分身中確認需要提權的啟動請求。一般助手和背景控制端維持普通權限。程式沿用 %APPDATA%\DesktopTwin 的設定與日誌。
2. 按「启动并连接」。第一次會詢問是否繼續使用子工作階段。分身共用這個帳戶的檔案與電腦資源，沒有虛擬機的隔離。新建分身且有管理權時會嘗試短暫調整全機 WinStations 的 DWMFRAMEINTERVAL 至 15，再由獨立程序回復。這項設定不保證達到 60 FPS。
3. 在控制中心設定目標路徑、參數、權限、自動啟動、解析度、縮放、全螢幕、置頂、小窗、靜音、觀看模式、遊戲滑鼠與系統組合鍵。變更聲音、組合鍵或桌面尺寸會重連。更動管理員自動啟動目標或參數後需重新授權。
4. 隱藏仍保留連線。關閉並確認會登出分身並結束其中的程式，請先存檔。診斷頁面的修復、重新啟動和關閉系統功能均涉及系統狀態，使用前請詳閱提示。

每次連線前，DesktopTwin 都會要求 RDP 忽略分身程式傳回的游標位置，避免自動化拖曳地圖時帶動主桌面的滑鼠。這項設定適用於控制模式和觀看模式，切換時不必重連。手動玩《原神》時，請使用控制模式並開啟「相对鼠标」。轉視角仍使用本機滑鼠的相對位移。

執行 `DesktopTwin.exe --probe` 可在不連線的情況下檢查控制項。`ignoreServerGeneratedMouseMoves` 為 `true` 表示控制項已讀回啟用值。若為 `false` 或 `null`，程式仍可連線，但無法確認游標隔離。

## 一次啟動多個程式

按工具列的「启动清单」，或從「控制中心」選「立即以管理员权限启动以下程序…」。

1. 按「＋ 添加程序…」打開 Windows 選檔視窗，選擇一個或多個本機程式（.exe）或桌面捷徑（.lnk）。可以分次從不同資料夾加入。
2. 勾選這次想開的程式。沒勾的仍會留在清單中。「从清单移除」會移除反白的那一列，磁碟上的檔案會保留。
3. 按「启动已勾选的程序」就會記住清單，並在目前的分身以管理員權限啟動勾選項目。請只選擇信任的程式與捷徑。按「仅保存」可保留選擇而不啟動，按「取消」則放棄本次變更。

工具列的數字代表已勾選的項目數。點左側的進度可查看各程式的視窗狀態和錯誤。結果會標明沿用了幾個原視窗。帶參數或指定其他工作目錄的捷徑會另行啟動，避免開錯工作區。仍在最小化的視窗不計入「已显示」，可從分身工作列還原。

啟動清單只在你按下按鈕時執行。首次使用時，會帶入原先設為管理員啟動的目標檔。清單最多保留 64 項，會記住每一項的勾選狀態，包括全部取消勾選或清空。

尚未連線時可從控制中心先編輯清單。觀看模式與背景控制端無法執行管理員清單。原有的單一程式設定在「单个程序与自动启动」中，與清單分開。一般程式仍可直接在分身桌面雙擊。

## 在分身開程式

**直接在分身桌面或檔案總管雙擊。** 一般程式由 Windows 照常開啟。若程式、相容性設定或捷徑要求管理員權限，DesktopTwin 會列出執行檔、工作目錄及參數。核對後按「確定」可在原分身啟動，按「取消」則不執行。只授權當次。

辨認功能只在分身控制模式的普通權限助手中運作，檢查桌面與檔案總管雙擊時選取的單一項目。支援本機一般 .exe 和指向本機檔案的 .lnk。網路路徑、轉向目錄、特殊捷徑、過長的命令或無法及時確認的選取交由 Windows 原有流程。按 Enter、開始選單與其他程式內部的啟動不屬於雙擊流程。

啟動助手及由它建立的程式使用 Windows 一般優先順序。這項設定不會提高帳戶權限，也不影響直接從分身檔案總管雙擊的程式。剛登入時若助手尚在準備，第一次開啟會等候同一個助手。若等候八秒仍未就緒，這次請求不會送出，可稍後重試。

「等待启动确认」表示尚未收到助手回覆。「等待窗口出现」表示已建立程序，正在等視窗。按狀態可查看收到回覆的耗時，日誌另列出註冊工作、執行及等待助手接入所花的時間。助手可能在點擊前已開始準備，這些時間不能直接相加。

1. 連線後按「打开程序…」選本機 .exe，或把單一 .exe 拖到工具列並確認。原本的自動啟動目標會保留。若有固定參數，請在控制中心設定目標。
2. 成功開過的一般權限、無參數程式會加入「最近」，最多保存八個路徑，可隨時清除。空間足夠時工具列會顯示其中兩個名稱可辨識的捷徑。再次點選時優先切換至分身中同路徑的原視窗，並嘗試還原最小化或移出螢幕的視窗。若 Windows 限制前景切換，可按分身內短暫出現的「切换到」按鈕或工作列圖示。
3. 觀察左上角的啟動狀態。助手建立程序後會在分身內檢查視窗，等了約三秒仍沒有視窗便提示，最多觀察三十秒。按提示可看路徑、程序識別碼和處理建議。另開其他程式時，狀態會改為追蹤最近一次請求。只在系統匣執行的程式、以另一個檔案啟動的遊戲或只允許單一實例的應用可能無法自動辨識。

錯誤 740 表示 Windows 要求提升權限。錯誤 50 代表不支援請求，單憑這個錯誤不會觸發管理員啟動。分身的檔案總管和普通助手不會獲得管理員權限。

在分身內雙擊時若檔案總管顯示可辨識的「不支援這個請求」或需要提高權限的對話框，前景的 DesktopTwin 會提示處理。請核對完整路徑，這種重試不會轉送捷徑參數。若 Windows 未提供可辨識文字、自訂啟動器自己報錯或助手未就緒，請直接用工具列選檔。沒有變更 .exe 的系統關聯。

在已連線的分身中，可從「控制中心」的診斷選單查詢《原神》、啟動器和 BetterGI 的實際權限等級。若遊戲的完整性層級較高，Windows 可能擋下工具的輸入。此檢查只讀取指定程序的名稱、識別碼、工作階段及權限，不會改動程序或遊戲。已有授權控制管道時也可送出 {"command":"game_status"}。一般雙擊啟動的視窗不會自動開放管道。

## 在已連線的分身開啟 HoYoPlay

在新版的分身桌面雙擊 HoYoPlay 捷徑，核對程式路徑後按「確定」。若仍在使用舊版分身，也可在主桌面雙擊同一執行包內的 `DesktopTwin-HoYoPlay.exe`。這個備用入口會要求 Windows 的 UAC 授權，再由你確認路徑與分身編號，只適用於系統 Program Files 下的標準安裝。它不接收自訂目標、捷徑參數或遊戲參數。

部分版本的 `launcher.exe` 可用一般權限啟動，但接手的 `HYP.exe` 明確要求管理員權限。透過新版工具列開啟這類安裝時，會檢查分身中該版本 HYP.exe 的可見視窗。若一般權限的啟動器退出且沒有偵測到主視窗，點「HoYoPlay 需要管理员」即可選擇是否單次授權。若主視窗已存在、最小化或縮在系統匣，請先檢查工作列。一般權限模式可能無法檢查較高權限的視窗。若檔案位置、版本或權限清單格式改變，專用入口會停止並顯示原因。

## 查看錯誤

在「控制中心」的診斷子選單選「最近一次错误及处理建议」可查看和複製資訊。詳細資訊保留在 %APPDATA%\DesktopTwin\logs\last-issue.txt 及同目錄內按日儲存的日誌。歷史錯誤不代表目前已斷線。分享之前請先檢查系統提供的說明有無私人資訊。

## 觀看即時幀率

以管理員身分從圖形介面建立新分身時，會自動嘗試把 Windows 的 DWMFRAMEINTERVAL 暫設為 15，完成連線後還原。一般權限模式與既有分身不會調整此值。實際幀率視畫面活動與系統負載而定。

連線後，工具列左側預設會顯示 RDP 輸出 FPS。點一下可看輸入、輸出和最近十次讀數的平均與峰值。在控制中心取消「显示 RDP 帧率」會停止背景取樣。讀不到資料時顯示破折號，不會補零。全螢幕時將滑鼠移到頂端即可看到工具列。

另一個選項是直接執行 DesktopTwin.LiveFPS.exe，無需重啟正在執行的 DesktopTwin。每秒更新，按 Ctrl+C 或關閉讀數視窗即可停止。即時顯示不會寫入檔案。RDP 只傳送更新的畫面，靜止時可能很低。若要查看遊戲本身的提交幀率，請使用下方的 --game 功能。

## 幀率和自動化

DesktopTwin.exe 和 DesktopTwin-AI.exe 共用同一個原生執行檔，名稱決定入口。DesktopTwin.FrameRecorder.exe 使用獨立的原生主控台入口，方便腳本等候完成並取得結束碼。請保留 PresentMon 子目錄。以下命令使用 PowerShell 7。

```powershell
.\DesktopTwin.exe --probe | Out-String
.\DesktopTwin.exe --diagnose | Out-String
.\DesktopTwin.exe --export-lng | Out-Null
.\DesktopTwin.FrameRecorder.exe --seconds 60 | Out-String
.\DesktopTwin.FrameRecorder.exe --list | Out-String
.\DesktopTwin.FrameRecorder.exe --game example.exe --seconds 60 | Out-String
.\DesktopTwin.FrameRecorder.exe --game-pid 123 --seconds 60 --out .\FPS | Out-String
```

輸出的 gameFps 來自遊戲提交事件，inputFps 和 outputFps 來自分身傳輸。缺少遊戲事件時請檢查 PID、ETW 權限與 PresentMon 目錄。匯出語言檔寫到目前工作目錄，使用時置於程式旁並使用同名 .lng。

```powershell
$s = .\agent.ps1 open
.\agent.ps1 state -PipeName $s.pipeName
.\agent.ps1 exit -PipeName $s.pipeName
```

### 不佔用主桌面的控制介面

已有分身時，可使用以下 PowerShell 7 指令接入。離開時只關閉背景控制端，保留分身和其中的程式。

```powershell
$session = .\agent.ps1 attach
$p = $session.pipeName
try {
    .\agent.ps1 inspect_item -PipeName $p -Item 'HoYoPlay.lnk'
    .\agent.ps1 open_item -PipeName $p -Item "$env:WINDIR\System32\charmap.exe"
    (.\agent.ps1 state -PipeName $p).launch
} finally {
    .\agent.ps1 exit -PipeName $p -ExitToken $session.exitToken
}
```

接入時若分身處於觀看模式，或是舊版無法告知目前控制模式，控制端只能讀取。沒有分身時可用 `$session = .\agent.ps1 start -EnableChildSessions` 建立隱藏分身。只有擁有連線的控制端才能透過 `exit -Logoff -ExitToken` 登出分身，這會結束該分身內所有程式。接入模式禁止登出。請勿將管道名稱、結束權杖或截圖放進公開日誌。

`inspect_item` 僅檢查。兩個指令的 `-Item` 皆可用精確的桌面檔名（含副檔名）或本機絕對路徑。出現 `requiresApproval=true` 時不會代替使用者授權，也不會彈出對話框。一般程式的 `accepted=true` 表示已受理，再查 `state.launch` 或 `windows` 可確認視窗。另支援 fps、activate、screenshot、tap、move、drag、scroll、type、press 及 launch_target。輸入和截圖只針對分身。一般權限不能控制較高權限的視窗或安全桌面。

## 編譯與測試

需要 Windows x64、Rust stable MSVC、Visual Studio C++ 建置工具、Windows SDK 與 PowerShell 7。在本目錄執行以下命令。

```powershell
cargo test --release --locked
cargo test --release --locked -- --ignored --test-threads=1
.\build.ps1
```

第二個指令須有可用的 Windows 桌面與 RDP ActiveX。建置腳本會驗證三份 PresentMon 檔案的 SHA-256，將成品放在 dist。使用 -IncludeBenchmark 可額外建置 D3D11 測試程式，正常發行檔未啟用該功能。bench 目錄的 Compare-Host.ps1 使用相同的 PowerShell 用戶端，Compare.ps1 則需要已啟用的 Child Sessions、沒有既有分身並明確同意登出本輪建立的分身。Cloud.ps1 僅用於 GitHub 託管的暫時機器。對照用 C# 建置腳本在上述基準版本的 build 目錄。

## 版本範圍

保留原版應用流程，原生工具列、選單與診斷對話框重新排版。舊版 Automation 資料隨設定保留，不用來登入。部分診斷和提示直接使用簡體中文。原版的所有 UI 路徑與遊戲相容性仍須逐項驗證。授權與原始來源見 LICENSE、THIRD-PARTY-NOTICES.md 和 notices 目錄。
