# TuckDesk

把桌面文件放进可折叠的抽屉，用中转站暂存拖放内容，让便签和待办留在手边。适用于 Windows 10 / 11 x64。

**[下载 Windows 预览版](https://github.com/daha1216/TuckDesk/releases)** · [反馈问题](https://github.com/daha1216/TuckDesk/issues)

![TuckDesk 的合并抽屉和外观设置，使用示例文件](docs/images/desktop.png)

## 选择下载文件

| 文件 | 使用方式 |
| --- | --- |
| `TuckDesk-Setup-…-x64.exe` | 为当前用户安装，提供开始菜单入口 |
| `TuckDesk-Portable-…-x64.zip` | 完整解压后，双击 `TuckDesk.exe` |
| `SHA256SUMS.txt` | 核对这两个发行文件的 SHA-256 |

本次为未签名的预览版。在 PowerShell 中运行 `Get-FileHash -Algorithm SHA256 -LiteralPath .\下载的文件名`，将文件名换成实际下载的文件，与同一版的校验清单对照。

**从旧版升级**　请先从托盘退出旧程序并保留数据备份。普通启动沿用 TuckPane 的数据目录。旧版本的检查更新入口仍指向原仓库，第一次切换到这个仓库请手动下载。安装版和便携版请分开放置。

## 体验

在便携包解压目录双击 `Preview.cmd`，或在安装后使用开始菜单的 **TuckDesk Preview**。标题栏和托盘上的 Preview 标记表示使用示例配置。退出请右键操作该托盘图标。关闭设置窗口会保留桌面工具。

- 抽屉支持磁贴、网格、列表、标签合并与拆分、单层分组和智能吸附。鼠标指向标签栏滚动可切换，合并抽屉复用同一窗口。展开后点击标题栏右侧的齿轮即可打开设置中心，旁边的视图按钮可切换列表和网格。拖动项目时按 Esc 取消。点击放大镜后才进入搜索，范围可从当前抽屉改为全部抽屉。
- 右键抽屉打开「个性化」，在旁边的小面板实时调整纯色或壁纸磨砂外观。可按属性恢复默认，或把样式复制给另一个抽屉。全局默认在设置的「外观与动效」里调整。
- 中转站独立贴边。拖入文件保留引用，也可粘贴文本、网页链接和图片，按需读取 Windows 文本剪贴板历史。
- 便签和待办各有独立窗口。标题栏保留置顶和更多操作，选中文字显示格式工具。待办勾选后有 3 秒撤销时间。常规启动直接使用原数据目录。试用前先退出管理同一桌面的旧版本，并保留配置和托管文件备份。
- 普通抽屉默认移动桌面文件，应用程序和桌面以外的文件优先创建快捷方式。映射目录仍由原目录管理。自动整理按抽屉开启，手动整理可以预览并排除项目。
- 设置包括常规、外观与动效、桌面交互、抽屉与中转站、自动收纳、备份与更新。整合桌面与文件夹菜单，文件收纳菜单默认关闭。

## 代码位置

TuckDesk 使用 Rust、GPUI Kit 0.13、GPUI Fast 和 Direct3D 11。为便于已有用户过渡，crate 名、数据目录和单实例标识仍使用 TuckPane。

| crate | 职责 |
| --- | --- |
| `tuckpane-core` | 状态、领域规则、搜索与布局算法、备份清单、兼容读写和路径解析 |
| `tuckpane-win32` | 桌面层、托盘、文件操作、OLE、Shell 图标、剪贴板、注册表、显示器、壁纸和更新下载 |
| `tuckpane-ui` | 应用控制器、六类设置、抽屉视图和文档编辑器。按职责拆分到 `controller/`、`organizer/`、`productivity/` |
| `tuckpane-app` | CLI、单实例转发、窗口生命周期、系统服务和异步任务。`runtime/capture.rs` 负责隔离截图验收 |

`state.json` 保持 v16，便签和待办沿用 v1 标识。标签、外观差异等偏好独立存入 `tuckdesk.extensions.json`，本机提醒存入 `tuckdesk.reminders.json`。遇到不支持的高版本或无法恢复的损坏记录时保护原件。旧 Dock 保留兼容记录，备份与更新页提供恢复入口。旧版写入的配置可能不包含新版偏好。

文档窗口偏好位于本机的 `tuckdesk.windows.json`。该文件只记录窗口布局、折叠、置顶、锁定和文件标识，不复制正文。正常关闭后用路径摘要匹配最近 128 份文档。程序中断时最多重新打开 32 个仍匹配的本地窗口，缺失、失效或身份改变的文件会跳过。跨显示器恢复使用目标显示器比例，独立保存的收起位置与展开位置分处两块屏幕时直接到达目标。

## 构建与验证

需要 Rust MSVC 工具链（见 `rust-toolchain.toml`）、VS 2022 Build Tools 的 MSVC v143、Windows SDK 和 PowerShell 7。打包另需 Inno Setup 6。

```powershell
$env:TUCKPANE_TEST_ROOT = Join-Path $env:TEMP ("TuckDesk-test-" + [guid]::NewGuid())
cargo fmt --all -- --check
cargo clippy --workspace --locked --all-targets -- -D warnings
cargo test --workspace --locked
cargo test --locked --release -p tuckpane-core -p tuckpane-win32 -- --ignored --nocapture --test-threads=1
cargo build --locked -p tuckpane-app --release
./target/release/tuckpane-app.exe --smoke-check
./packaging/Package.ps1 -Destination ./dist
./packaging/Verify-Package.ps1 -Directory ./dist -Smoke
```

示例每次使用新的空测试目录。传入已有测试目录会重新写入样本。测试目录下的配置、存储、单实例名称与正常环境隔离，禁用开机启动和右键菜单注册。预览仍能调用系统默认程序、打开链接和使用剪贴板。

```powershell
$env:TUCKPANE_TEST_ROOT = Join-Path $env:TEMP ("TuckDesk-ui-" + [guid]::NewGuid())
cargo run --release -p tuckpane-app -- --sandbox-demo --theme dark --capture-console-tabs --capture-screenshots ./shots
```

- `--sandbox-demo` 单独使用可直接体验示例。未设置测试根目录时自动创建独立临时目录。
- `--theme light|dark|system` 选择启动主题。`--capture-screenshots` 或 `--screenshot-dir` 自动截图后退出。没有显式测试根时截图自动切换到示例。
- `--startup` 静默启动。`--create-organizer`、`--create-note`、`--create-todo` 支持直接新建，后接 `-in` 的变体接收目录。
- `--collect` 接收要收纳的项目。`--organize-desktop` 打开整理页。`.tucknote` 和 `.tucktodo` 可直接传入。旧参数 `--search` 和 `--peek` 兼容打开设置。
- 手动触发 `.github/workflows/windows-build.yml` 会构建 x64 安装包、便携包和逐文件 SHA-256 清单，产物仅上传到该工作流的构建记录。

## 验证 Windows 交互

在有桌面的 Windows 会话运行以下命令。`-Destination` 需要是新目录。每次运行使用独立的示例数据，原始 CSV、截图和日志保存在该目录。单次运行测试开合反向、同窗切换、列表拖动与取消、OLE 接收、跨抽屉移动与撤销、双击、防重复提交、失败重试和退出时保存。双击正常分支只打开指回当前程序 `--smoke-check` 的示例快捷方式。失败分支有意模拟一次慢响应和一次保存失败。

```powershell
./packaging/Verify-Interactions.ps1 -Executable ./dist/TuckDesk/TuckDesk.exe -Destination ./shots-windows -Cycles 2
```

`-Cycles 100` 可增加开合与重排次数。每轮包含双向标签切换。程序内计时来自视图状态、窗口回读和系统调用回执，无法替代显示器光学延迟或实体鼠标跨屏测试。`vendor/gpui-fast-windows` 包含针对窗口释放和系统字体重复扫描的局部修复，改动和来源见该目录的 `TUCKDESK.md`。

## 版本与来源

从 `0.2.0-preview.4` 起，更新器读取本仓库的 GitHub Releases。预览版会检查已发布的预览版和正式版，正式版只检查稳定发行。下载会核对发行类型、架构和 SHA-256。便携版仍需手动解压。安装后自动回退尚未完成端到端验证。

项目参考 [TuckPane](https://github.com/ch998244353/TuckPane) 的桌面收纳设计与数据格式，使用 Rust 实现。原项目及修改过的 Windows 后端说明见 [第三方声明](THIRD_PARTY_NOTICES.md)。
