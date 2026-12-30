# DesktopTwin 本地工具

## 只记录帧率

先连接分身。若要测量游戏帧率，在分身里启动游戏。记录器可以配合普通版使用，无需重启 DesktopTwin、运行 `agent.ps1`、开启控制管道或切换焦点。它不操作主桌面或游戏，不截图、不发送键鼠，也不启动或注销分身。运行时无需联网。

**一个快捷方式同时记录两种帧率。** 保留 `DesktopTwin.FrameRecorder.exe` 旁边的 `PresentMon` 文件夹。给记录器创建快捷方式，在“目标”栏原有的程序路径后加一个空格和 `--game example.exe --seconds 60`，把 `example.exe` 换成分身内的游戏进程名。以后双击该快捷方式即可记录。AI 也可直接在工具目录运行同一条命令。

```powershell
.\DesktopTwin.FrameRecorder.exe --game example.exe --seconds 60
```

从已有终端调用时，记录器直接将结果写到标准输出。如果需要在后台启动且不显示控制台，AI 可以用 PowerShell 启动隐藏进程。下面的命令立即返回进程对象，之后可用 `$job.WaitForExit()` 和 `$job.ExitCode` 检查完成情况，并读取输出目录中的 JSON。

```powershell
$job = Start-Process -FilePath .\DesktopTwin.FrameRecorder.exe -WindowStyle Hidden -PassThru `
    -ArgumentList '--game','example.exe','--seconds','60'
```

**同名进程有多个时**，先单独运行 `--list`。它只向标准输出写一行 JSON，不写日志。`processes` 数组只列出活动分身中可读取的进程名称 `name` 和编号 `pid`。找到游戏进程后，用它的 PID 替换示例中的 `123`。游戏重启后应重新查询 PID。

```powershell
.\DesktopTwin.FrameRecorder.exe --list
.\DesktopTwin.FrameRecorder.exe --game-pid 123 --seconds 60
```

**只需分身传输数据时**，双击原程序默认记录 60 秒。也可用 `--process` 附加分身内同名进程的 PID 和工作集字节数，按 PID 排序并用 `|` 配对。未找到或无法读取时留空。`--process` 不采集游戏帧率，与 `--game`、`--game-pid` 三者只能选一个。

```powershell
.\DesktopTwin.FrameRecorder.exe --seconds 10 --out .\FPS
.\DesktopTwin.FrameRecorder.exe --seconds 60 --process example.exe
```

### 读取结果

`--seconds` 接受 1 到 3600 的整数。`--out` 指定本地输出文件夹，默认是记录器旁的 `FPS`。每次记录生成逐秒 CSV 和同名 JSON 摘要，文件名含 UTC 时间和随机后缀。工具还向标准输出写一行 UTF-8 JSON。双路采样用 Windows 高精度计数器（QPC）对齐时间区间，结束后才生成完整 CSV。启动跟踪和收齐剩余事件可能多用几秒，请等待进程退出再读取。

| 字段 | 含义 |
| --- | --- |
| `inputFps`、`outputFps` | 整个分身的 RemoteFX 图形输入和输出帧率。画面静止、隐藏或最小化时传输帧率可能降低 |
| `encodeMs`、`serverSkippedPerSecond`、`clientSkippedPerSecond`、`networkSkippedPerSecond` | 平均编码时间（毫秒）和服务端、客户端、网络资源不足造成的每秒跳帧数 |
| `gamePid`、`gameStatus` | 目标游戏进程号与采样状态。先确认进程和数据是否有效 |
| `gameFrames`、`gameFps` | 统计到的游戏提交帧数和每秒提交帧数。JSON 摘要的 `gameFps` 等于有效区间的总帧数除以这些区间的总实测秒数 |
| `gameSampleCount` | JSON 中游戏数据有效的区间数。与分身的 `sampleCount` 对比可判断有多少区间缺少游戏数据 |

游戏采样使用 [Intel PresentMon 2.6.1](https://github.com/GameTechDev/PresentMon/blob/v2.6.1/README-ConsoleApplication.md) 读取应用提交画面的 Present 事件。每个区间按交换链分别统计标为 `Application` 的提交，同一链中相同时间戳只计一次。只取提交次数最多的一条链，避免把游戏画面、菜单和视频的帧数直接相加。能识别的生成帧会被排除，但 [PresentMon 可能将类型未标明或重复的帧归入应用帧](https://github.com/GameTechDev/PresentMon/blob/v2.6.1/PresentMon/CsvOutput.cpp#L49-L65)。因此 `gameFps` 与游戏引擎内部计数、屏幕实际显示的不同画面数均可能有差异。

摘要中的 `startUtc` 和 `endUtc` 包括准备和收尾时间。比较两路帧率时以每行 `utc` 和 `elapsedSeconds` 为准。分身侧要求全机只有一个可读的 RemoteFX 图形实例，且实例名称和活动子会话保持不变。Windows 的这些计数器不提供逐进程归属。

### 权限和缺失数据

**游戏已在分身中以管理员权限运行时，仍用原来的 `--game` 或 `--game-pid`。** 游戏启动所需的授权由启动流程处理。记录器只识别已运行的进程，不读取游戏内存、不代答 UAC，也不修改游戏或用户设置。

如果 Windows 拒绝 `OpenProcess(SYNCHRONIZE)`，记录器会在采样开始前和结束后通过本机 WMI 的 [Win32_Process](https://learn.microsoft.com/en-us/windows/win32/cimwin32prov/win32-process) 核对 PID、进程名、分身会话号和创建时间 `CreationDate`。采样期间每秒只复核 PID、名称和会话号。若 WMI 无法提供可靠身份或前后身份不一致，整次记录的游戏帧率作废，CSV 的 `gameFps` 留空，JSON 中为 `null`，可用的 RDP 数据仍保留。

指定游戏后，记录器会核对随包提供的 `PresentMon\PresentMon-2.6.1-x64.exe` 的 SHA-256，在后台独立运行它。使用 `--no_track_input --no_track_gpu --track_frame_type --qpc_time`，关闭输入和 GPU 耗时跟踪，读取帧类型和高精度时间。Windows 事件跟踪（ETW）可能要求当前账户具备 [Performance Log Users 组等跟踪权限](https://learn.microsoft.com/en-us/windows/win32/etw/controlling-event-tracing-sessions)。工具不会自动提权或更改账户权限。

- 完整成功的退出码为 `0`，采样失败或不完整为 `1`，参数错误为 `2`。AI 应检查 `ok`、`error`、`gameStatus` 和有效样本数。
- 任一区间缺少所请求的游戏数据，结果会标记 `ok=false` 并返回 `error`，同时尽量保留可用的分身数据。该行 CSV 的 `gameFps` 留空，所有区间都无效时 JSON 的 `gameFps` 为 `null`。不要把缺失值补成零。
- 没有活动分身、存在多个 RemoteFX 图形实例、会话发生变化或计数器读取失败时，查看 JSON 的 `error`。日志可能包含本地目录、会话号和程序名称，分享前请检查。

### 从源码构建

在 Windows x64 上安装 Rust stable MSVC、Visual Studio C++ 生成工具、Windows SDK 和 PowerShell 7。在仓库根目录运行 `pwsh -File ./build.ps1`，主程序、AI 控制工具、帧率记录器和实时帧率工具默认输出到 `dist`。首次构建从 GitHub 下载固定版本的 PresentMon 和两份许可文件，并校验各自的 SHA-256。若 `target/PresentMon/2.6.1` 已有三个校验通过的文件，可添加 `-UseCachedPresentMon` 只使用本地的 PresentMon 缓存。

## 让 AI 从启动到退出操作分身

在 Windows 上用 PowerShell 7 进入解压后的程序目录或构建生成的 `dist` 目录，运行下列命令。保留 `DesktopTwin-AI.exe`、`agent.ps1` 和 `control-client.ps1` 在同一目录。`DesktopTwin-AI.exe` 由脚本传入每次新建的本机管道名，直接双击不会启用控制。

```powershell
$dt = .\agent.ps1 start -EnableChildSessions
$p = @{ PipeName = $dt.pipeName }
.\agent.ps1 state @p
.\agent.ps1 fps @p
.\agent.ps1 windows @p
$frame = .\agent.ps1 screenshot @p
$frame.path
```

`-EnableChildSessions` 表示同意本次启动按需启用 Windows Child Sessions。这个系统功能在程序退出后仍可保持启用。分身与主桌面共用账户可以访问的文件。普通版已完成说明确认时可省略该参数。AI 专用版以当前权限运行。若系统不允许普通用户启用该功能，应先由有权限的用户在普通版完成启用。程序不会自动提权或输入凭据。

脚本在 `start` 时等待登录成功。`open` 只启动宿主，之后可调用 `connect`。每条命令可以加 `-Json` 供外部调用。启动出错时如有管道名，可用 `state` 检查状态。状态包括 `idle`、`connecting`、`ready`、`closing` 和 `error`。

### 在后台操作已连接的分身

使用普通权限的 PowerShell 7。已有分身时用 `attach`，宿主窗口和主桌面的鼠标不需要移动。也可向 `open` 创建的空闲宿主发送 `attach -PipeName`。这两种方式都保留原来的 RDP 连接。旧参数 `connect -AttachExisting` 用于主动建立 RDP 连接，不用于旁接。

```powershell
$client = .\agent.ps1 attach
$p = @{ PipeName = $client.pipeName }
try {
    $info = .\agent.ps1 inspect_item @p -Item 'HoYoPlay.lnk'
    if (!$info.requiresApproval -and !$client.watchMode) {
        .\agent.ps1 open_item @p -Item 'HoYoPlay.lnk'
        (.\agent.ps1 state @p).launch
    }
} finally {
    .\agent.ps1 exit @p -ExitToken $client.exitToken
}
```

`attached=true` 的控制端不允许注销分身。观看模式下可以检查项目，不能启动或操作程序。无法确认控制模式的旧版分身只提供读取功能。授权请求由用户在图形界面处理，后台命令不会代答或在主桌面弹出授权窗口。

单次启动以主端受理为界。切回观看后，拒绝新的启动和输入，已经受理的单次启动仍可在原分身完成，包括尚在等待助手的请求。附加控制端在受理时检查控制许可，每一笔单独授权，提交时仍核对连接、分身 ID 和活动状态。分身改变或断开后，原授权不能用于其他会话。需要提升权限时只报告等待确认，观看模式不会自动重试或弹出授权窗口。批量启动在切回观看时停止派发后续项目，已启动的程序继续运行。

### 分身内的窗口和输入

坐标以刚取得的分身截图左上角为原点，单位为物理像素。宿主的 DPI、窗口位置和缩放不参与换算。截图默认生成新文件，也可用 `-OutFile` 指定未占用的文件名。超过 4096×2160 总像素数时编码为 JPEG。窗口列表提供标题、类别、位置、启用状态、所属窗口和前景状态。例子中的坐标和文字应按当前画面替换。

| 命令 | 用途 |
| --- | --- |
| `windows` | 查看最多 128 个可见普通权限窗口，按 `ownerId` 寻找应用对话框 |
| `inspect_item -Item '程序.lnk'` | 按桌面文件名或本机绝对路径检查单个 .exe 或 .lnk。返回程序名和 requiresApproval，不执行 |
| `open_item -Item 'C:\Windows\System32\charmap.exe'` | 打开普通程序。需要授权时返回 accepted=false 和 requiresApproval=true。已受理时用 state.launch 或 windows 确认实际窗口 |
| `activate -WindowId 123 -ProcessId 456` | 使用列表中同一条记录的 `id` 和 `pid`，核对身份后尝试还原和聚焦。检查 `foreground`，Windows 可能拒绝切换 |
| `tap -X 400 -Y 300` | 单击。可加 `-Button right`、`-Button middle` 或 `-Count 2` |
| `move -X 400 -Y 300` | 移动分身指针 |
| `drag -X 60 -Y 70 -EndX 320 -EndY 180` | 在分身内拖曳 |
| `scroll -X 100 -Y 120 -Delta -120` | 向下滚动一格，正数向上，非零且绝对值最多 1200 |
| `type -Text '分身测试'` | 向当前焦点输入最多 512 个 UTF-16 代码单元，不经剪贴板 |
| `press -Key 'Ctrl+A'` | 支持常用编辑、导航和对话框按键，包括 Tab、Shift+Tab、Enter、Escape、Alt+Tab、Alt+F4 |
| `launch_target` | 请求启动已配置的普通权限目标。只表示请求已提交，应继续核对窗口和状态 |

先确认目标窗口，再发送输入。普通对话框如果被置顶窗口盖住，可用 `windows` 检查前景和所属窗口，必要时使用 Tab、Enter 或 Escape。切到观看模式会停止写入操作。AI 模式停用隐式目标启动、相对鼠标接收端以及临时系统帧间隔调整，保留普通版的设置。截图和标题可能含私人内容。

### 保存并关闭

**注销会结束分身中的所有程序。** 先保存工作，再使用本次登录返回的确认值。退出会保存设置，核对会话及其代次，并在 Windows 接受注销请求后关闭宿主。脚本等待宿主进程退出，Windows 可继续清理。设置保存或注销失败时窗口保留，可通过 `state` 读取错误。确认值过期时先检查最新状态，不要自动重试注销。

```powershell
.\agent.ps1 exit @p -ExitToken $dt.exitToken -Logoff
```

尚未创建分身时直接使用 `exit`。AI 模式下的连接和退出流程不依赖点击应用内确认框。Windows 需要交互凭据时连接可能失败，不能通过本接口处理安全桌面、UAC 或高权限窗口。

### 本地协议

`--agent-pipe DesktopTwin.Control.<32位随机十六进制>` 必须单独传入。命名管道仅供同一 Windows 用户和同一宿主会话的本地进程调用，拒绝网络登录令牌。同用户的其他进程也可能访问，仅在可信环境启用。没有 HTTP 端口、网络服务或自启项。旧的 `--control-pipe` 保持原来的测试命令范围。

每次连接处理一个 UTF-8 JSON 请求，前缀是 4 字节小端长度，最多 4096 字节。命令名使用上表的小写名称，参数用 camelCase，例如 `{"command":"tap","x":400,"y":300}`。管道回复为 `{"ok":true,"result":...}` 或 `{"ok":false,"error":"..."}`。客户端读完回复后写回字节 1，退出命令只有收到该确认才执行。一次请求期限为 25 秒，连接和退出另有异步状态。输入中断时先查询现场，不自动重放。
