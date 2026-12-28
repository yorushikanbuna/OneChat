<div align="center">

<img src="src/assets/onechat.png" width="96" height="96" alt="OneChat Logo" />

# OneChat

Windows 11 x64 原生微信 & QQ 多账号聚合窗口管理器 · 零外框透明寄生左栏 · Rust / Win32 / Direct2D 单 EXE 零依赖

<p>
  <img src="https://img.shields.io/badge/Version-v1.0.0-2563eb?style=flat-square" alt="Version: v1.0.0" />
  <img src="https://img.shields.io/badge/Platform-Windows%2011%20x64-0078D4?style=flat-square" alt="Platform: Windows 11 x64" />
  <img src="https://img.shields.io/badge/Tech-Rust%20%C2%B7%20Win32%20%2F%20Direct2D-b7410e?style=flat-square&logo=rust&logoColor=white" alt="Tech: Rust · Win32 / Direct2D" />
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-64748b?style=flat-square" alt="License: MIT" /></a>
</p>

</div>

---

## 核心特性

- **零外框透明寄生左栏**：接入微信或 QQ 后无多余标题栏与外框，直接叠加一条透明分层左栏（微信 `57 DIP` / QQ `50 DIP`），自动采样底层背景明暗切换配色。采用圆角方形头像，选中指示条贴边直角并跟随客户端主色（微信绿 / QQ 蓝）；底部 `+` 与 `⋯` 按钮仅在悬停左栏或展开菜单时显现。
- **隐藏已接入应用的原生托盘图标**：默认开启「隐藏已接入应用托盘图标」，接入微信或 QQ 后通过 Windows 原生 `Shell_NotifyIconW(NIM_MODIFY, NIF_STATE, NIS_HIDDEN)` 隐藏其系统托盘图标（跨客户端闪动保持隐藏，多开或经典模式 QQ 共享托盘线程时自动跳过避免误伤）；弹出、关闭至托盘、Explorer 重启或退出 OneChat 时自动恢复，也可从 OneChat 托盘右键菜单选「恢复所有原生托盘图标」，同时关闭自动隐藏。
- **未读消息内容预览与静默系统通知**：
  - 浮窗、托盘悬停未读浮层与系统气泡通知均展示发送者与最新摘要。
  - QQ 通过 UIA 读取会话列表未读项；微信 4.x 在未开启读屏而禁用 Qt UIA 时，自动回退至**纯内存**会话窄条数字红标定位 + Windows 内置离线 `Windows.Media.Ocr`（`zh-Hans-CN`，回退用户语言），仅识别首条带数字红标的未读行（跳过免打扰纯红点），兼容浅色、深色与微信绿选中背景。关闭 UIA 时也可从未读通知或「下一个未读」直达首条带数字红标的会话。
- **QQ NT 效率模式兼容与视觉稳定性**：
  - 适配 QQ NT「效率模式」PMv1 混合 DPI 容器与 `4 DIP` 内边距；只在首次接入尚未完成顶层激活或从离屏恢复时执行顶层激活，并用幕布遮住迁移过程。普通焦点切换走正常焦点消息。
  - 嵌入客户端前台且无弹出菜单/对话框时自动拦截误按 `Esc`，避免微信/QQ 意外隐藏。
- **单 EXE 绿色便携与安全退出**：静态链接 CRT，零 .NET / WebView 第三方运行时依赖；配置保存在 `%APPDATA%\OneChat\OneChat.json`。支持启动时自动接入、拖拽排序、备注与头像标识（账号头像 / 备注首字 6 色 / 本地头像）、窗口管理（按 PID 查看、逐个弹出/接入/定位）、异常退出时尽力恢复托盘图标与窗口样式，以及可选 GitHub Releases 更新检查（默认关闭，仅面向本仓库 `yorushikanbuna/OneChat`）。

## 快速上手

1. **编译或获取程序**：按下方「从源码编译」构建 `target\release\OneChat.exe`，放入任意可写目录运行。
2. **启动并接入**：打开微信与 QQ（**QQ 需切换为「效率模式」**，经典模式窄窗暂不支持嵌入）。OneChat 默认开启「启动时自动接入候选窗口」，启动后会一次性收纳当前已打开的微信和 QQ 主窗口；运行中新开或手动弹出的窗口保持独立，可通过左栏悬停 `+`（「添加账号」）或 `⋯` →「窗口管理」按需接入。
3. **日常操作**：
   - 单击左栏圆角方形头像即可切换账号，上下拖拽调整顺序，右键头像打开账号菜单（切换、修改备注与标识、移到首位、弹出窗口）。
   - 关闭主窗口将收至系统托盘；悬停托盘图标查看逐账号未读浮层（点击直达对应账号），左键单击按有效未读数降序路由，右键可恢复窗口、按账号直达未读、切换主题或「退出并恢复所有窗口」。
   - **退出与切换版本**：请通过托盘右键或「设置」→「退出应用」正常退出，确保所有已嵌入窗口与原生托盘图标无损恢复；切勿强制结束进程。

## 隐私与安全边界

- **不读取聊天正文**：绝不读取右侧聊天区历史记录，不注入或读取微信/QQ 进程内存，不访问本地聊天数据库。
- **纯内存处理**：账号头像与微信 4.x 未读预览（窄条数字红标定位 + Windows 离线 OCR）均只在内存中完成，绝不向磁盘写入任何截图或识别结果。
- **最小权限与无遥测**：以普通权限（`asInvoker`）运行；默认关闭自动检查更新（手动触发或开启后仅通过 Windows 原生 WinHTTP 请求 `https://github.com/yorushikanbuna/OneChat` Releases，`User-Agent` 仅为 `OneChat/<version>`），不上传任何账号、备注或消息数据。

## 快捷键速查

| 快捷键 | 作用 |
| :--- | :--- |
| <kbd>Tab</kbd> / <kbd>Shift</kbd> + <kbd>Tab</kbd> | 在左侧栏按钮与账号间移动焦点 |
| <kbd>↑</kbd> / <kbd>↓</kbd> | 移动账号列表键盘焦点（不立即切换会话） |
| <kbd>Enter</kbd> / <kbd>Space</kbd> | 确认切换、接入或激活当前焦点项 |
| <kbd>Alt</kbd> + <kbd>Shift</kbd> + <kbd>C</kbd> | 全局显示或隐藏 OneChat（可在设置中关闭） |
| <kbd>Ctrl</kbd> + <kbd>1</kbd>～<kbd>9</kbd> | 快速切换侧栏中当前可见的第 1～9 个账号 |
| <kbd>Alt</kbd> + <kbd>U</kbd> | 切换「只看未读」筛选 |
| <kbd>Alt</kbd> + <kbd>↓</kbd> | 跳到下一个有未读的普通会话 / 账号（跳过免打扰） |
| <kbd>Shift</kbd> + <kbd>F10</kbd> | 打开当前焦点账号的右键菜单 |
| <kbd>F2</kbd> | 修改当前焦点账号备注与标识 |
| <kbd>Ctrl</kbd> + <kbd>↑</kbd> / <kbd>↓</kbd> | 调整账号顺序（未读筛选激活时禁用） |
| <kbd>F5</kbd> | 刷新发现独立窗口（仅发现，不强接） |
| <kbd>Esc</kbd> | 关闭弹窗 / 菜单或取消焦点环（在嵌入客户端前台无弹窗时拦截误关） |

> 侧栏导航以侧栏为焦点。`Ctrl + 1～9` 在 OneChat 前台的嵌入聊天区也可用。

## 从源码编译与测试

环境要求：Windows 11 x64、Rust stable（`x86_64-pc-windows-msvc`）、MSVC Build Tools 与 Windows SDK（含 `rc.exe`）。

```powershell
# 运行单元测试（零依赖真实私人账号）
cargo test --bin OneChat

# 编译全部测试目标
cargo test --no-run

# 构建发布版单 EXE
cargo build --release
```

发布产物位于 `target\release\OneChat.exe`。`v*` 标签会触发 Windows 发布流程，将 EXE 和 `OneChat.exe.sha256` 上传到 GitHub Releases。

## 配置与环境变量

- **配置文件**：`%APPDATA%\OneChat\OneChat.json`（若 `APPDATA` 环境变量为空则退回 EXE 同目录 `OneChat.json`；若同目录存在便携版 `OneChat.json` 且 AppData 尚无配置，首次启动会单向复制迁移并保留原文件）。
- **开机自启**：写入 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\OneChat`（附带 `--startup` 参数），若设置页检测到旧的 `FocusWindow` 启动项或已移动的 OneChat 路径，可点击「一键修复」迁移到当前 EXE。
- **调试环境变量**：
  - `ONECHAT_DISABLE_DCOMP=1`：禁用 DirectComposition 路径，回退至 `DCRenderTarget`。
  - `ONECHAT_TEST_FRAMES=<dir>`：运行隔离桌面集成测试 `tests/desktop.rs` 时导出调试帧截图。

## 开源协议

本项目基于 [MIT License](LICENSE) 开源。
