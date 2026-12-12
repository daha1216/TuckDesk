<p align="center">
  <img src="docs/images/wordmark.png" width="256" alt="TuckDesk">
</p>

<p align="center">
  <strong>把文件收进抽屉，让桌面留给手头的事。</strong><br>
  <sub>Windows 10 / 11 · x64 · 预览版</sub>
</p>

<p align="center">
  <a href="https://github.com/daha1216/TuckDesk/releases"><img src="docs/images/download.svg" width="216" alt="下载 Windows 预览版"></a>
</p>

![TuckDesk 桌面预览。左侧是带有工作文档和项目资料两个标签的抽屉，右侧是外观设置。](docs/images/desktop.png)

## 第一次使用

在[发布页](https://github.com/daha1216/TuckDesk/releases)的 **Assets** 下选择安装包或便携包。

- **便携版**　完整解压 `Portable` 压缩包。运行 `Preview.cmd` 试用，或双击 `TuckDesk.exe` 正常启动。
- **安装版**　运行 `Setup` 安装包。从开始菜单打开 **TuckDesk Preview** 试用，或选择 **TuckDesk** 正常启动。

> [!TIP]
> 试用入口会加载独立的示例数据。正常使用时，普通抽屉默认会移动桌面文件。只想暂存就拖到中转站。

## 日常操作

**抽屉**　合并多个抽屉后，在标签栏滚动切换。点放大镜搜索当前抽屉或全部抽屉。

**统一调节**　在「抽屉与中转站 → 抽屉」选择[全部抽屉](docs/images/all-drawers.png)，可以一起改大小、图标行列和展开方式。只同步刚调整的项目，之后仍可单独修改。

**中转站**　拖入文件会保留原件。还可以粘贴文字、链接和图片，或读取剪贴板历史。

**便签与待办**　右键托盘图标新建，窗口可以独立置顶。误勾待办后，3 秒内可撤销。

**外观**　点抽屉右上角的齿轮调整默认样式。右键单个抽屉选择「个性化」，可单独设置外观。

<details>
<summary><strong>更多操作与设置</strong></summary>

- 抽屉可以折叠为磁贴，展开后可切换网格和列表。支持智能吸附、标签合并与拆分、单层分组。拖动时按 <kbd>Esc</kbd> 取消。
- 普通抽屉收纳应用程序和桌面以外的文件时优先创建快捷方式。映射目录中的文件仍由原目录管理。手动整理时可以先预览、排除项目，自动整理需为每个抽屉单独开启。
- 在「外观与动效」里选择纯色或壁纸磨砂，调整颜色、透明度、模糊和圆角。个性化面板可实时预览、按属性恢复默认，也可复制样式到另一个抽屉。
- 在便签或待办里选中文字即可调整格式。中转站按需读取 Windows 文本剪贴板历史。文件右键菜单里的收纳入口默认关闭。
- 关闭设置窗口后，桌面工具仍会运行。要完全退出，请右键单击系统托盘里的 TuckDesk 图标，选择「退出」。

</details>

<details>
<summary><strong>从旧版升级与校验下载文件</strong></summary>

**升级前**　先备份配置和托管文件，再从托盘退出旧程序。普通启动沿用 TuckPane 的数据目录。请把安装版和便携版放在不同目录。

从 `0.2.0-preview.4` 起，更新器读取本仓库的发行记录。更早的版本请先手动下载。预览版会检查已发布的预览版和正式版，正式版只检查稳定发行。更新器核对发行类型、架构和 SHA-256。便携版仍需手动解压，安装后的自动回退尚未完成端到端验证。

**手动校验**　当前预览版尚未签名。下载同一版本的 `SHA256SUMS.txt`，在下载目录打开 PowerShell，把下面的文件名换成实际下载的文件名，再将结果与清单中对应的 SHA-256 比对。

```powershell
Get-FileHash -Algorithm SHA256 -LiteralPath '.\下载的文件名'
```

</details>

---

[反馈问题](https://github.com/daha1216/TuckDesk/issues) · [开发与构建](docs/development.md) · [第三方声明](THIRD_PARTY_NOTICES.md)

TuckDesk 使用 Rust 和 GPUI 构建，桌面收纳设计与数据格式参考了 [TuckPane](https://github.com/ch998244353/TuckPane)。
