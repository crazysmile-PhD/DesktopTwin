# 第三方组件与来源声明

本分支的 Rust 实现改写自 [DesktopTwin 2933ae82](https://github.com/crazysmile-PhD/DesktopTwin/tree/2933ae82c09fb5fd93f25b63fa63ed3aa5b4423b)，保留其图标、语言资源、PowerShell 客户端及下方上游说明。Rust 依赖与版权声明见 [notices](notices/README.md) 及 Cargo.lock。下方 C# 路径和 NuGet 依赖只适用于原始对照项目。

## 代码来源

本项目的桌面分身实现源自 **[BetterGI](https://github.com/babalae/better-genshin-impact)**（作者：huiyadanli 及贡献者），
许可证为 **GPL-3.0**。抽取并改写的部分包括：

| 本项目文件 | 对应 BetterGI 文件 |
| --- | --- |
| `src/DesktopTwin/Services/ChildSessionService.cs` | `BetterGenshinImpact/Service/ChildSession/ChildSessionService.cs` |
| `src/DesktopTwin/Interop/ChildSessionNativeMethods.cs` | `BetterGenshinImpact/Service/ChildSession/ChildSessionNativeMethods.cs` |
| `src/DesktopTwin/Services/ChildSessionProcessLauncher.cs` | `BetterGenshinImpact/Service/ChildSession/ChildSessionProcessLauncher.cs` |
| `src/DesktopTwin/Services/ChildSessionEnvironmentCheck.cs` | `BetterGenshinImpact/Service/ChildSession/ChildSessionEnvironmentCheck.cs` |
| `src/DesktopTwin/Interop/RdpActiveXHost.cs` | `BetterGenshinImpact/View/Controls/ChildSession/RdpActiveXHost.cs` |
| `src/DesktopTwin/View/MainWindow.xaml(.cs)` | `BetterGenshinImpact/View/Windows/ChildSessionWindow.xaml(.cs)` |
| `src/DesktopTwin/ViewModel/MainWindowViewModel.cs` | `BetterGenshinImpact/ViewModel/Windows/ChildSessionWindowViewModel.cs` |
| `src/DesktopTwin/View/Behaviors/*` | `BetterGenshinImpact/View/Behavior/*` |

改动内容：命名空间与命名调整、去除对 BetterGI 配置/日志/i18n/依赖注入的耦合、把「启动 BetterGI」泛化为
「启动任意目标程序」、新增系统版本预检与诊断快照、补充注释。

由于上游为 GPL-3.0，本项目整体同样以 **GPL-3.0-or-later** 发布，见 [LICENSE](LICENSE)。

## 运行时依赖（NuGet）

当前版本见 [项目文件](src/DesktopTwin/DesktopTwin.csproj)和锁文件。

| 包 | 许可证 | 用途 |
| --- | --- | --- |
| [WPF-UI](https://github.com/lepoco/wpfui) | MIT | Fluent 风格窗口、标题栏、图标、通知条 |
| [CommunityToolkit.Mvvm](https://github.com/CommunityToolkit/dotnet) | MIT | `ObservableProperty` / `RelayCommand` 源生成器 |
| [Microsoft.Xaml.Behaviors.Wpf](https://github.com/microsoft/XamlBehaviorsWpf) | MIT | XAML 行为（拖拽、宽高比、尺寸记忆） |

## 帧率记录器随附工具

记录器工具包在 `PresentMon` 子目录分发 Intel 的 [PresentMon 2.6.1](https://github.com/GameTechDev/PresentMon/releases/tag/v2.6.1) 官方独立程序 `PresentMon-2.6.1-x64.exe`。仅指定游戏目标时调用该程序读取帧提交事件。构建脚本按固定 SHA-256 核对程序与两份许可文件。

PresentMon © 2017–2024 Intel Corporation，使用 [MIT 许可证](https://github.com/GameTechDev/PresentMon/blob/v2.6.1/LICENSE.txt)。其第三方组件的声明见 [THIRD_PARTY.txt](https://github.com/GameTechDev/PresentMon/blob/v2.6.1/THIRD_PARTY.txt)。分发记录器工具包时请同时保留 `PresentMon/LICENSE.txt` 和 `PresentMon/THIRD_PARTY.txt`。

## 系统组件

- **Remote Desktop ActiveX Control**（`MsRdpClient10`，CLSID `A0C63C30-F08D-4AB4-907C-34905D770C7D`）：
  Windows 自带组件，本项目通过 COM 调用，**不随包分发任何 mstscax.dll 文件**。
- **wtsapi32.dll / user32.dll**：Windows 系统库，通过 P/Invoke 调用。
- **程序图标**（`src/DesktopTwin/Assets/DesktopTwin.ico`）：取自 Windows 自带的
  「远程桌面连接」客户端 `%SystemRoot%\System32\mstsc.exe` 的图标资源，
  由 `build/make-icon.ps1` 读取原始 `RT_GROUP_ICON` / `RT_ICON` 数据后重新打包
  （9 档尺寸、未做缩放）。**该图标版权归 Microsoft 所有**，此处仅用于让本程序的视觉
  与它所封装的系统组件保持一致。若你需要将本项目用于商业再分发，请自行替换为自有图标
  并确认授权，或重新运行 `build/make-icon.ps1` 指定其他来源。

## 商标

本项目中提到的第三方产品名称（包括但不限于 Windows、Chrome）仅用于说明兼容性，商标归各自所有者所有。
本项目与 BetterGI 团队、Microsoft 均无隶属关系。
