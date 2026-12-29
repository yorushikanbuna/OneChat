<div align="center">

<img src="src/assets/onechat.png" width="96" height="96" alt="OneChat Logo" />

# OneChat

Windows 11 x64 微信、QQ、企业微信窗口管理器 · 顶部账号页签 · Rust / Win32 / Direct2D 单 EXE 零依赖

<p>
  <img src="https://img.shields.io/badge/Version-v1.0.0-2563eb?style=flat-square" alt="Version: v1.0.0" />
  <img src="https://img.shields.io/badge/Platform-Windows%2011%20x64-0078D4?style=flat-square" alt="Platform: Windows 11 x64" />
  <img src="https://img.shields.io/badge/Tech-Rust%20%C2%B7%20Win32%20%2F%20Direct2D-b7410e?style=flat-square&logo=rust&logoColor=white" alt="Tech: Rust · Win32 / Direct2D" />
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-64748b?style=flat-square" alt="License: MIT" /></a>
</p>

</div>

---

## 核心特性

- **纯 40 DIP 顶部页签外壳**：微信、QQ、企业微信共享同一条 40 DIP 顶栏，颜色支持跟随主题（浅色/深色/跟随系统）以及预设/自定义 RGB 取色，文字、按钮与底部接缝衬底自动适配对比度与颜色。左上角应用 Logo 点击展开「更多操作」菜单，`+`（「添加账号」）紧贴页签列表右侧，右方留出连续可拖动标题栏区域。
- **全端统一原生顶层贴靠（零 `SetParent`）**：接入账号后，主窗自动收缩为仅 `width × 40 DIP` 的顶栏，紧贴活动聊天窗口可见顶边之上（下方无实体客户区，彻底杜绝灰色底板遮挡），并辅以位于顶栏与聊天窗 Z 序正下方的固定主题色无 owner 穿透衬底无缝补齐三端顶角圆角缺口；微信、QQ 与企业微信三端全部保持 100% 原生顶层窗口，彻底根除 `WS_CHILD` 引发的 QQ 输入法漂移/闪烁、企业微信崩溃与微信关闭假死问题。切离时三端统一移至虚拟屏左外侧保持合成表面常驻（QQ 与企业微信绝不修改 `GWL_EXSTYLE`，缩放/最大化时后台同步预调整尺寸，切回同尺寸采用 `SWP_NOSIZE` 单帧原子切换且等新端落地后再移走旧端）；停靠模式下宿主禁用 DWM 过渡动画并与聊天窗同步原子化最小化/恢复，支持点击 Windows 任务栏图标直接切换显示与最小化；支持动态边框内缩对齐（微信 DWM 7px 边框 / QQ 与企微 0px）、零延迟双向拖动与缩放、后台唤起 Z 序协同、伪最大化/最小化/关闭协同及崩溃兜底恢复。
- **头像与自定义名字**：右键页签可修改备注、头像和显示方式。企业微信从原生导航左上角的头像小区域取图。企业微信主窗的备注与标识保存在本机配置中。
- **隐藏已接入应用的原生托盘图标**：默认开启「隐藏已接入应用托盘图标」，接入微信、QQ 或企业微信后通过 Windows 原生 `Shell_NotifyIconW(NIM_MODIFY, NIF_STATE, NIS_HIDDEN)` 隐藏其系统托盘图标（跨客户端闪动保持隐藏，多开或经典模式 QQ 共享托盘线程时自动跳过避免误伤）；弹出、关闭至托盘、Explorer 重启或退出 OneChat 时自动恢复，也可从 OneChat 托盘右键菜单选「恢复所有原生托盘图标」，同时关闭自动隐藏。
- **整合消息通知与未读内容预览**：
  - 顶部页签红标、任务栏数字角标、托盘闪烁、页签悬停卡与托盘悬停未读浮层均实时展示未读状态、发送者与最新摘要；已在对应对话窗口时即时清除红点不滞留。
  - 默认开启「整合桌面通知」：由 OneChat 统一推送微信、QQ、企业微信的新消息桌面通知（点击直达对应账号与未读会话），并在接入 QQ 时自动可逆静音 QQ 原生系统弹窗，避免重复通知；弹出 QQ、关闭开关、退出 OneChat 或异常崩溃时均自动恢复原系统通知设置。
  - QQ 通过 UIA 读取会话列表未读项；微信 4.x 在未开启读屏而禁用 Qt UIA 时，自动回退至**纯内存**会话窄条数字红标定位 + Windows 内置离线 `Windows.Media.Ocr`（`zh-Hans-CN`，回退用户语言），仅识别首条带数字红标的未读行（跳过免打扰纯红点），兼容浅色、深色与微信绿选中背景。关闭 UIA 时也可从未读通知或「下一个未读」直达首条带数字红标的会话。
- **QQ NT 效率模式兼容与视觉稳定性**：
  - 适配 QQ NT「效率模式」PMv1，三端均保持为原生顶层窗口贴靠在 40 DIP 页签栏下方，彻底避免 `WS_CHILD` 引发的 Chromium TSF 输入法候选框漂移与切焦/开窗闪烁；QQ 点击自身 `×` 关闭到托盘后通过原生托盘消息唤醒，绝不裸发 `SW_SHOW`。
  - 已接入客户端前台且无弹出菜单/对话框时（微信与 QQ）自动拦截误按 `Esc`，避免客户端意外隐藏。
- **单 EXE 绿色便携与安全退出**：静态链接 CRT，零 .NET / WebView 第三方运行时依赖；配置保存在 `%APPDATA%\OneChat\OneChat.json`。支持启动时自动接入、拖拽排序、备注与头像标识（账号头像 / 备注首字 6 色 / 本地头像）、窗口管理（按 PID 查看、逐个弹出/接入/定位）、异常退出时尽力恢复托盘图标与窗口样式。

## 快速上手

1. **编译或获取程序**：按下方「从源码编译」构建 `target\release\OneChat.exe`，放入任意可写目录运行。
2. **启动并接入**：打开微信、QQ 或企业微信（**QQ 需切换为「效率模式」**，经典模式窄窗暂不支持接入）。OneChat 默认开启「启动时自动接入候选窗口」，启动后会一次性接入当前已打开的微信、QQ（效率模式）与企业微信主窗口；运行中新开或手动弹出的窗口保持独立，可通过页签右侧 `+`（「添加账号」）或点击左上角 Logo →「窗口管理」按需接入。
3. **日常操作**：
   - 单击页签切换账号，左右拖拽调整顺序，右键页签打开账号菜单（切换、修改备注与标识、移到首位、弹出窗口）。
   - 关闭主窗口将收至系统托盘；悬停托盘图标查看逐账号未读浮层（点击直达对应账号），左键单击按有效未读数降序路由，右键可恢复窗口、按账号直达未读、切换主题或「退出并恢复所有窗口」。
   - **退出与切换版本**：请通过托盘右键或「设置」→「退出应用」正常退出，确保所有已嵌入窗口与原生托盘图标无损恢复；切勿强制结束进程。

## 隐私与安全边界

- **不读取聊天正文**：绝不读取右侧聊天区历史记录，不注入或读取客户端进程内存，不访问本地聊天数据库。
- **纯内存处理**：账号头像与微信 4.x 未读预览（窄条数字红标定位 + Windows 离线 OCR）均在内存中完成，绝不向磁盘写入任何截图或识别结果。
- **最小权限与无遥测**：以普通权限（`asInvoker`）运行，不上传任何账号、备注或消息数据。

## 快捷键速查

| 快捷键 | 作用 |
| :--- | :--- |
| <kbd>Tab</kbd> / <kbd>Shift</kbd> + <kbd>Tab</kbd> | 在页签栏按钮与账号间移动焦点 |
| <kbd>←</kbd> / <kbd>→</kbd> | 移动账号页签焦点（不立即切换会话） |
| <kbd>Enter</kbd> / <kbd>Space</kbd> | 确认切换、接入或激活当前焦点项 |
| <kbd>Alt</kbd> + <kbd>Shift</kbd> + <kbd>C</kbd> | 全局显示或隐藏 OneChat（可在设置中关闭） |
| <kbd>Ctrl</kbd> + <kbd>1</kbd>～<kbd>9</kbd> | 快速切换当前列表中的第 1～9 个账号 |
| <kbd>Alt</kbd> + <kbd>U</kbd> | 切换「只看未读」筛选 |
| <kbd>Alt</kbd> + <kbd>↓</kbd> | 跳到下一个有未读的普通会话 / 账号（跳过免打扰） |
| <kbd>Shift</kbd> + <kbd>F10</kbd> | 打开当前焦点账号的右键菜单 |
| <kbd>F2</kbd> | 修改当前焦点账号备注与标识 |
| <kbd>Ctrl</kbd> + <kbd>←</kbd> / <kbd>→</kbd> | 调整账号顺序（未读筛选激活时禁用） |
| <kbd>F5</kbd> | 刷新发现独立窗口（仅发现，不强接） |
| <kbd>Esc</kbd> | 关闭弹窗 / 菜单或取消焦点环（在嵌入客户端前台无弹窗时拦截误关） |

> 方向键操作需聚焦页签。`Ctrl + 1～9` 在 OneChat 前台的嵌入聊天区也可用。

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
- **开机自启**：写入 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\OneChat`（附带 `--startup` 参数）。
- **调试环境变量**：
  - `ONECHAT_DISABLE_DCOMP=1`：禁用 DirectComposition 路径，回退至 `DCRenderTarget`。
  - `ONECHAT_TEST_FRAMES=<dir>`：运行隔离桌面集成测试 `tests/desktop.rs` 时导出调试帧截图。

## 开源协议

本项目基于 [MIT License](LICENSE) 开源。
