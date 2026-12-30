# 本地交互测试桥接

只读记录分身与游戏帧率可直接使用[独立记录器](agent.md#只记录帧率)，无需启动管道。需要操作分身中的普通窗口或管理启动与退出时使用 [AI 本地工具](agent.md)。下文的命令、输入限制和五秒超时适用于原有的 `--control-pipe`。

此接口供实际 Windows/RDP 交互排查使用：测试端可读取宿主与远端尺寸、输入焦点、光标裁限和相对鼠标模式证据，再发送有界输入。它不证明游戏兼容，也不绕过游戏或 Windows 的登录、授权窗口。

## 启用与范围

普通启动不创建监听器。先退出旧的 DesktopTwin，确认分身内没有需要保留的工作，再显式启动测试实例：

```powershell
$pipeName = 'DesktopTwin.Control.' + [guid]::NewGuid().ToString('N')
Start-Process ./DesktopTwin.exe -ArgumentList @('--control-pipe', $pipeName)
```

该实例依旧需要管理员权限。命名管道仅授权当前 Windows 用户 SID，并拒绝网络登录令牌；同一用户的普通权限测试端也能访问。此处刻意不用同时比较提升级别的 `PipeOptions.CurrentUserOnly`，所以它是显式开启的受限控制入口。退出程序即关闭监听器，不建立 HTTP 端口、自启项或常驻代理。不要把它用于共享或不可信客户端。

## 协议

连接 `\\.\pipe\<pipeName>`，每个连接执行一条命令。请求与回复均为四字节小端有符号长度，随后为 UTF-8 JSON。请求限制为 1–4096 字节。读完完整回复后，客户端须写回一个确认字节再关闭连接，避免 Windows 断开命名管道时丢弃尚未读取的回复。一次连接的读写和操作共用五秒期限。

回复为 `{"ok":true,"result":...}` 或 `{"ok":false,"error":"..."}`。连接与启动目标命令返回的 `accepted` 只表示已排队，已有流程独立完成并保留自己的超时与授权提示。已进入外部 COM 的调用不能由管道期限强行中止。若连接中断，操作可能已经执行；先重新截图或查询状态，不自动重试输入、连接或启动操作。截图使用已有窗口捕获接口，不由此协议导出。

仓库提供 PowerShell 7 客户端，在仓库根目录使用上面启动时保存的 `$pipeName`：

```powershell
$response = & ./build/control-client.ps1 -PipeName $pipeName -RequestJson '{"command":"state"}' | ConvertFrom-Json
$response | ConvertTo-Json -Depth 20
```

客户端每次建立一条本机管道连接，返回 JSON；调用者应检查 `ok` 和 `error`。参数 `-RequestJson` 接受下表中的请求，单次总超时默认 6500 毫秒，可用 `-TimeoutMilliseconds` 指定 1–30000 毫秒。客户端不会自动重试，连接或读取失败时不能假设请求未执行。此脚本只实现协议，不开启监听或扩大接口权限。

| 请求 | 行为 |
| --- | --- |
| `{"command":"state"}` | 读取连接、窗口/原生画面边界、远端实际尺寸、焦点、光标和鼠标模式证据 |
| `{"command":"fps"}` | 在后台采样一秒，读取已登录分身的 RemoteFX 图形计数器。无需前台焦点，也不会启动连接、发送输入或更改设置 |
| `{"command":"connect"}` | 调用既有启动连接流程；不会代替用户处理凭据提示 |
| `{"command":"focus"}` | 激活宿主并尝试聚焦 RDP 输入窗口，返回焦点结果 |
| `{"command":"probe_focus"}` | 短暂打开应用自己的测试窗口，返回失焦前、失焦中、恢复后的状态；不操控其他应用 |
| `{"command":"release_mouse","milliseconds":100}` | 在宿主发送固定 Ctrl+Alt 释放手势，最长 1000 毫秒；0 毫秒可测试快速手势 |
| `{"command":"launch_target"}` | 只启动已配置的普通权限目标。管理员目标或系统无法降权时直接返回错误，不弹窗。管理员自动启动授权不适用于控制管道 |
| `{"command":"resize","width":960,"height":700}` | 以 DIP 调整宿主，限制在当前显示器工作区；不允许在不可调整的全屏状态执行 |
| `{"command":"click","x":400,"y":300,"alt":true}` | 在原生 RDP 画面内的物理像素坐标左击，可短暂按住 Alt；先等坐标传递，再按住按钮 `milliseconds`（默认 100ms，0 可测试瞬时点击） |
| `{"command":"mouse","x":100,"y":0}` | 从已位于画面内的光标位置发送相对移动，每轴最多 500；结果仍受系统指针加速和 RDP 模式影响 |
| `{"command":"key","key":"W","milliseconds":200}` | 按住允许键，最长 1000 毫秒，结束或取消后释放 |

`fps` 沿用管道的五秒期限。采样前后都会核对登录状态、RDP 控件和子会话 ID。连接发生变化时丢弃结果。后台采样期间可继续操作其他窗口，当前管道要等本次回复结束才能处理下一条请求。

在已登录分身且只有一个 RemoteFX 图形实例的 Windows 上，可用 PowerShell 7 从仓库根目录手动验证实际管道。脚本仅向指定的测试实例发送一次 `fps` 请求，核对样本数为 1、时长在 0.5 至 1.5 秒之间、输入和输出帧率均为非负有限数，然后打印结果。验证失败时脚本会报错。常规单元测试无需连接真实分身。

```powershell
& ./build/test-live-fps.ps1 -PipeName $pipeName
```

结果中的 `inputFps` 和 `outputFps` 分别是 RDP 图形输入和输出帧率。窗口被遮挡或最小化时，传输速率可能变化。这些计数无法证明游戏提交帧率或本机实际显示了多少不同画面。`elapsedSeconds` 和 `sampleCount` 表示实测时长和样本数，`encodeMs` 表示平均编码毫秒数。`serverSkippedPerSecond`、`clientSkippedPerSecond` 和 `networkSkippedPerSecond` 分别记录服务器、客户端和网络资源不足时每秒跳过的帧数。缺失值不能按零计算。

允许键只有 W/A/S/D、Escape、Enter、Tab、Alt、Space，另有独立的固定 Ctrl+Alt 释放手势。没有路径、脚本、任意组合键、系统设置、注销或退出命令。输入与失焦测试、目标启动要求 RDP 已登录、处于控制模式、宿主是前台窗口，且输入焦点得到确认。用户切换到其他窗口后应停止输入测试。失焦测试只激活自己的临时窗口并自动关闭、恢复主窗口。

`relativeRequested` 是当前游戏鼠标开关，`nativeAbsoluteResetAccepted` 只代表原生绝对模式的属性重设被接受。已删除旧的 `relativeAccepted/relativeReadback/relativeReported` 字段。原生属性不证明游戏转视角可用；对照普通桌面点击、Alt 菜单点击与未按 Alt 的视角变化，记录实际截图与状态，才能判断输入在哪一层失败。

`ignoreServerGeneratedMouseMoves` 是 RDP 连接前读回的设置。`true` 表示控件已启用忽略分身程序发来的光标位置更新，`false` 表示未启用，`null` 表示尚未配置或无法确认。该设置不控制本机发往分身的相对位移。实际验证时，先让分身程序交替移动光标，切换至观看模式，把主桌面光标停在分身画面内，确认它不会跟着跳动。再切回控制模式，开启「相对鼠标」，用实体鼠标连续左右转动视角，按住 Alt 操作菜单，松开后确认可以继续转动。

会话内输入通道启用后，原生 RDP 保持绝对模式。查询 `sessionInput.ready/captured/rawMoves/status.injectedMoves`；`capturePolling` 在前台、就绪的控制模式下才为 true，停用、隐藏、最小化、失焦和观看模式应为 false。`mouse` 在捕获时直接把相对位移送入同一输入队列，`key` 在通道就绪时由会话内接收端执行。自动测试位移不能替代物理鼠标的 WM_INPUT 捕获验证。Alt 点击让宿主的 RDP 客户端收到 Alt，保持修饰键与坐标点击使用同一路径，最多等待 1200 毫秒确认远端光标可见且捕获已释放后才点击。未确认时返回错误；取消或结束后释放宿主 Alt。直接向接收端发送 Alt 再从 RDP 点击会造成修饰键状态不一致，因此这组复合动作不用独立按键通道。

`sessionInput.failure` 在未启用或正常运行时为 `null`。当助手意外结束、回复来自其他会话或队列溢出时，通道停用并保留失败原因；关闭后重新打开相对鼠标可启动新助手。同一连接中旧助手的迟到回复不能覆盖新助手的状态。

接口依据：[命名管道选项](https://learn.microsoft.com/en-us/dotnet/api/system.io.pipes.pipeoptions)、[断开时丢弃未读数据](https://learn.microsoft.com/en-us/windows/win32/api/namedpipeapi/nf-namedpipeapi-disconnectnamedpipe)、[SendInput 与 UIPI](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-sendinput)。

`sessionInput.status.sequence` 是主端每次收到完整有效回复后递增的本地序号，即使光标等字段相同也会递增；它用于区分新回复与旧快照，不是成功注入次数，也不是额外的线缆字段。状态以只读值快照返回，后续复用接收缓冲不会修改先前读取的值。
