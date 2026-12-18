# TuckDesk 开发与构建

[返回项目首页](../README.md)

## 项目结构

TuckDesk 使用 Rust、GPUI Kit 0.13、GPUI Fast 和 Direct3D 11。为兼容旧版，crate 名、数据目录和单实例标识仍使用 TuckPane。

| 模块 | 职责 |
| --- | --- |
| [`tuckpane-core`](../crates/tuckpane-core/src/) | 状态、领域规则、搜索、布局、备份清单、兼容读写和路径解析 |
| [`tuckpane-win32`](../crates/tuckpane-win32/src/) | 桌面层、托盘、文件操作、OLE、Shell 图标、剪贴板、注册表、显示器、壁纸和更新下载 |
| [`tuckpane-ui`](../crates/tuckpane-ui/src/) | 应用控制器、设置、抽屉视图和文档编辑器。按职责拆分到 `controller/`、`organizer/`、`productivity/` |
| [`tuckpane-app`](../crates/tuckpane-app/src/) | 命令行、单实例转发、窗口生命周期、系统服务和异步任务。`runtime/capture.rs` 负责隔离截图验收 |

## 数据兼容

- `state.json` 保持 v16，便签和待办沿用 v1 标识。遇到不支持的高版本或无法恢复的损坏记录时会保护原件。旧 Dock 保留兼容记录，可从「备份与更新」恢复。
- `tuckdesk.extensions.json` 单独存储标签、外观差异等偏好。旧版写入的配置可能不包含新版偏好。本机提醒保存在 `tuckdesk.reminders.json`。
- `tuckdesk.windows.json` 只记录本机文档窗口的布局、折叠、置顶、锁定和文件标识，不复制正文。正常关闭后按路径摘要匹配最近 128 份文档。程序中断时最多重新打开 32 个仍匹配的本地窗口，跳过缺失、失效或身份变化的文件。跨显示器恢复使用目标显示器的比例。即便收起和展开的位置分处两块屏幕，也会直接移到目标位置。

## 构建与验证

准备 [Rust MSVC 工具链](../rust-toolchain.toml)、VS 2022 Build Tools 的 MSVC v143、Windows SDK 和 PowerShell 7。打包还需 Inno Setup 6。在仓库根目录运行以下命令。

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

## 生成示例截图

每次使用新的空测试目录。传入已有测试目录会重新写入样本。测试目录下的配置、存储、单实例名称与正常环境隔离，禁用开机启动和右键菜单注册。预览仍能调用系统默认程序、打开链接和使用剪贴板。

```powershell
$env:TUCKPANE_TEST_ROOT = Join-Path $env:TEMP ("TuckDesk-ui-" + [guid]::NewGuid())
cargo run --release -p tuckpane-app -- --sandbox-demo --theme dark --capture-console-tabs --capture-screenshots ./shots
```

## 启动参数

- `--sandbox-demo` 单独使用可直接体验示例。未设置测试根目录时自动创建独立临时目录。
- `--theme light|dark|system` 选择启动主题。`--capture-screenshots` 或 `--screenshot-dir` 自动截图后退出。没有显式测试根时截图自动切换到示例。
- `--startup` 静默启动。`--create-organizer`、`--create-note`、`--create-todo` 支持直接新建，后接 `-in` 的变体接收目录。
- `--collect` 接收要收纳的项目。`--organize-desktop` 打开整理页。`.tucknote` 和 `.tucktodo` 可直接传入。旧参数 `--search` 和 `--peek` 兼容打开设置。

手动触发 [Windows 构建工作流](../.github/workflows/windows-build.yml) 会构建 x64 安装包、便携包和逐文件 SHA-256 清单，产物仅上传到该工作流的构建记录。

## 验证 Windows 交互

在有桌面的 Windows 会话运行以下命令。`-Destination` 需要是新目录。每次运行使用独立的示例数据，原始 CSV、截图和日志保存在该目录。单次运行测试开合反向、同窗切换、列表拖动与取消、Windows OLE 拖放（同窗切换复制和移动、读回已保存的偏好、Ctrl / Shift / Alt、程序保护、中转站、跨抽屉移动和撤销）、双击、防重复提交、失败重试和退出时保存。双击正常分支只打开指回当前程序 `--smoke-check` 的示例快捷方式。失败分支有意模拟一次慢响应和一次保存失败。

```powershell
./packaging/Verify-Interactions.ps1 -Executable ./dist/TuckDesk/TuckDesk.exe -Destination ./shots-windows -Cycles 2
./packaging/Verify-AutoOrganize.ps1 -Executable ./dist/TuckDesk/TuckDesk.exe -Destination ./shots-auto
./packaging/Verify-DrawerPicker.ps1 -Executable ./dist/TuckDesk/TuckDesk.exe -Destination ./shots-picker
```

自动收纳验证使用隔离的下载目录和自选目录，调用设置页的预览、保存、立即整理、暂停和撤销操作。脚本会核对文件内容、快捷方式目标和保存的规则，并实际等待后台任务运行。测试中途改写一个文件，确保稳定时间重新计满 30 秒。检查结果保存在 `shots/auto.csv`。

`-Cycles 100` 可增加开合与重排次数。每轮包含双向标签切换。程序内计时来自视图状态、窗口回读和系统调用回执，无法替代显示器光学延迟或实体鼠标跨屏测试。`vendor/gpui-fast-windows` 包含针对窗口释放和系统字体重复扫描的局部修复，改动和来源见[后端修改说明](../vendor/gpui-fast-windows/TUCKDESK.md)。
