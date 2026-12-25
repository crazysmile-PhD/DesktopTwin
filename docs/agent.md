# DesktopTwin 本地工具

## 只记录帧率

分身已经连接时，直接运行 `DesktopTwin.FrameRecorder.exe`。双击默认记录 60 秒，每秒向程序旁边的 `FPS` 文件夹写入一行 CSV，完成后生成同名 JSON 摘要。它能配合普通版使用，无需重启 DesktopTwin、打开控制管道或让主窗口获得焦点。工具只读 Windows 会话状态和性能数据，不截图、不发送键鼠、不启动或注销分身。

```powershell
.\DesktopTwin.FrameRecorder.exe --seconds 10 --out .\FPS
.\DesktopTwin.FrameRecorder.exe --seconds 60 --process example.exe
```

- `--seconds` 接受 1 到 3600 的整数。`--out` 指定本地输出文件夹，默认文件名含 UTC 时间和随机后缀。工具在标准输出写一行 UTF-8 JSON，成功退出码为 0，采样失败为 1，参数错误为 2。
- `inputFps` 和 `outputFps` 是整个子会话的 RemoteFX 图形输入与输出帧率。画面静止、隐藏或最小化时传输帧率可能降低。不能用这两个数字推断某个游戏的内部渲染帧率。另记录编码毫秒数、服务端、客户端和网络造成的每秒跳帧数。
- 可选的 `--process` 只接受程序名。CSV 额外记录分身内匹配程序的 PID 和工作集字节数，同名进程按 PID 排序并用 `|` 配对。未找到或无法读取时留空。
- 如果没有活动分身、存在多个图形计数器实例、会话发生变化或读取失败，查看 JSON 的 `error`。已经写入的有效行保留，缺失的样本不补零。日志可能包含本地目录、会话号和指定的程序名称，请在对外分享前检查。

## 让 AI 从启动到退出操作分身

在 Windows 上用 PowerShell 7 运行下列命令。框架依赖版需要 .NET 11 Desktop Runtime。保留 `DesktopTwin-AI.exe`、`agent.ps1` 和 `control-client.ps1` 在同一目录。`DesktopTwin-AI.exe` 由脚本传入每次新建的本机管道名，直接双击不会启用控制。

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

脚本在 `start` 时等待登录成功。`open` 只启动宿主，之后可调用 `connect`。若已有分身，确认属于本次任务后才给 `start` 或 `connect` 传 `-AttachExisting`。普通启动的主程序不会被自动接管。每条命令可以加 `-Json` 供外部调用。启动出错时保留报错中的管道名，用 `state` 检查状态，再决定重连或退出。状态包括 `idle`、`connecting`、`ready`、`closing` 和 `error`。

### 分身内的窗口和输入

坐标以刚取得的分身截图左上角为原点，单位为物理像素。宿主的 DPI、窗口位置和缩放不参与换算。截图默认生成新文件，也可用 `-OutFile` 指定未占用的文件名。超过 4096×2160 总像素数时编码为 JPEG。窗口列表提供标题、类别、位置、启用状态、所属窗口和前景状态。例子中的坐标和文字应按当前画面替换。

| 命令 | 用途 |
| --- | --- |
| `windows` | 查看最多 128 个可见普通权限窗口，按 `ownerId` 寻找应用对话框 |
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

从源码构建可执行 `pwsh -File build/publish-agent.ps1`。仅需记录器时加 `-RecorderOnly`，需要 AI 宿主附带运行时时加 `-SelfContained`。默认输出到 `artifacts/publish/agent`。
