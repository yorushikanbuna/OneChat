<div align="center">

<img src="src/assets/onechat.png" width="96" height="96" alt="OneChat Logo" />

# OneChat

Windows 11 x64 **微信 · QQ · 企业微信** 统一窗口管理器<br />
纯 40 DIP 顶部页签外壳 · 原生顶层贴靠（零 `SetParent`）· Rust / Win32 / Direct2D 单 EXE 零依赖

<p>
  <img src="https://img.shields.io/badge/Version-v1.0.0-2563eb?style=flat-square" alt="Version: v1.0.0" />
  <img src="https://img.shields.io/badge/Platform-Windows%2011%20x64-0078D4?style=flat-square" alt="Platform: Windows 11 x64" />
  <img src="https://img.shields.io/badge/Tech-Rust%20%C2%B7%20Win32%20%2F%20Direct2D-b7410e?style=flat-square&logo=rust&logoColor=white" alt="Tech: Rust · Win32 / Direct2D" />
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-64748b?style=flat-square" alt="License: MIT" /></a>
</p>

<p>
  <a href="#界面预览">界面预览</a> ·
  <a href="#核心特性">核心特性</a> ·
  <a href="#快速上手">快速上手</a> ·
  <a href="#快捷键速查">快捷键</a> ·
  <a href="#开发者指南">开发者指南</a> ·
  <a href="#隐私与安全边界">隐私边界</a>
</p>

</div>

---

## 界面预览

### 顶部融合页签与多套配色

40 DIP 顶栏紧贴聊天窗顶部，配合同色 U 形穿透接缝衬底无缝包住微信、QQ 与企业微信上边框圆角；支持跟随系统 / 浅色 / 深色主题，以及 6 组预设与自定义 RGB 顶栏配色。

<div align="center">
  <img src="docs/images/topbar-themes.png" alt="OneChat 顶栏浅色、深色与自定义配色预览" width="100%" />
</div>

### 设置与快捷操作

<div align="center">
  <img src="docs/images/settings-themes.png" alt="OneChat 浅色与深色设置界面预览" width="100%" />
</div>

<details>
<summary>查看内置快捷键弹窗预览</summary>
<br />
<div align="center">
  <img src="docs/images/shortcuts-dialog.png" alt="OneChat 快捷键弹窗预览" width="460" />
</div>
</details>

---

## 核心特性

### 1. 顶部融合页签与主题配色
- **40 DIP 极简顶栏**：微信、QQ（效率模式）、企业微信共享同一条顶栏；左上角应用 Logo 点击展开「更多操作」菜单，`+`（「添加账号」）紧贴页签右侧，右方保留连续可拖动标题栏。
- **随主题与自定义配色**：支持「跟随系统 / 浅色 / 深色」三种外观模式，以及 6 组预设和系统 RGB 取色器；文字对比度、选中指示线与底部 U 形同色接缝衬底实时同步。
- **账号个性化**：右键页签可修改备注、调整头像显示方式（自动提取账号头像 / 6 色首字标识 / 本地头像）以及拖拽排序、一键置顶。

### 2. 三端统一原生顶层贴靠（零 `SetParent`）
- **无 `WS_CHILD` 侵入**：接入后主窗收缩为 `width × 40 DIP` 顶栏，微信、QQ 与企业微信全部保持 100% 原生顶层窗口，彻底避免 `SetParent` 引发的 QQ 输入法候选框漂移、切焦闪烁、企业微信崩溃与微信关闭假死。
- **零闪烁原子切换**：非活跃窗口移至虚拟屏左外侧保持合成表面常驻，窗口缩放或伪最大化时后台同步预调整尺寸，切回同尺寸窗口单帧落地后再移走旧端；点击页签时不抢升宿主 Z 序，无向下投影发黑。
- **完整系统交互协同**：支持点击 Windows 任务栏图标单击切换显示与最小化、动态边框内缩对齐、双向拖动与缩放、伪最大化/还原协同、QQ 关闭至托盘后经原生托盘回调唤醒，以及崩溃兜底恢复。

### 3. 原生托盘收纳与整合桌面通知
- **隐藏三端原生托盘图标**：默认开启「隐藏已接入应用托盘图标」，接入微信、QQ、企业微信后自动隐藏对应原生系统托盘图标；多开场景下优先按进程/窗口句柄精确匹配，未全部接入时绝不误藏其他账号图标；弹出、关闭开关、退出或异常崩溃时均自动无损恢复。
- **整合桌面通知与未读预览**：
  - 顶部页签红标、任务栏数字角标、托盘闪烁、页签悬停卡与托盘悬停未读浮层均实时展示发送者与最新摘要，切回对话窗口即时清红点。
  - 默认开启「整合桌面通知」，统一推送三端新消息（点击直达对应账号与未读会话），并在接入 QQ 时可逆静音 QQ 原生系统弹窗避免重复提醒。
  - QQ 通过 UIA 读取会话未读项；微信 4.x 在禁用 Qt UIA 时自动回退至**纯内存**数字红标定位 + Windows 离线 OCR（跳过免打扰纯红点）。

### 4. 绿色便携与安全防误操作
- **单 EXE 零依赖**：静态链接 CRT，无需 .NET / WebView2 运行时；单实例运行，重复启动自动唤起现有窗口。
- **防误关与兜底恢复**：已接入微信/QQ 位于前台且无弹窗时拦截误按 `Esc`；内置未处理异常与 panic 兜底恢复（[src/emergency.rs](src/emergency.rs)），异常退出时尽力还原所有窗口位置、样式、原生托盘图标与 QQ 通知设置。

---

## 快速上手

1. **获取程序**：从 GitHub Releases 下载 `OneChat.exe`，或按下方[开发者指南](#开发者指南)自行构建 `target\release\OneChat.exe`，放入任意可写目录运行。
2. **启动并接入**：先登录打开微信、QQ（**需切换为「效率模式」**，经典窄窗模式暂不支持接入）或企业微信。OneChat 默认开启「启动时自动接入候选窗口」，启动后会一次性接入当前桌面可见的候选主窗；运行中新打开的窗口可通过页签右侧 `+` 或左上角 Logo →「窗口管理」按需接入。
3. **日常操作**：
   - 单击页签切换账号，左右拖拽排序，右键页签打开账号菜单（切换、修改备注与标识、移到首位、弹出窗口）。
   - 关闭主窗口将收至系统托盘；悬停托盘图标查看逐账号未读浮层并点击直达，左键单击按未读数优先跳转，右键可快速切换主题、恢复原生托盘图标或退出。
   - **安全退出**：请通过托盘右键「退出并恢复所有窗口」或「设置」→「退出应用」正常退出，切勿直接强制结束进程。

---

## 快捷键速查

| 快捷键 | 作用 |
| :--- | :--- |
| <kbd>Alt</kbd> + <kbd>Shift</kbd> + <kbd>C</kbd> | 全局显示或隐藏 OneChat（老板键，可在设置中关闭） |
| <kbd>Ctrl</kbd> + <kbd>1</kbd>～<kbd>9</kbd> | 快速切换当前列表中的第 1～9 个账号（聊天区内同样生效） |
| <kbd>Alt</kbd> + <kbd>U</kbd> | 切换「只看未读」筛选 |
| <kbd>Alt</kbd> + <kbd>↓</kbd> | 跳到下一个有未读的普通会话 / 账号（跳过免打扰） |
| <kbd>Tab</kbd> / <kbd>Shift</kbd> + <kbd>Tab</kbd> | 在页签栏按钮与账号间移动焦点 |
| <kbd>←</kbd> / <kbd>→</kbd> | 移动账号页签焦点（聚焦页签时生效） |
| <kbd>Enter</kbd> / <kbd>Space</kbd> | 确认切换、接入或激活当前焦点项 |
| <kbd>Shift</kbd> + <kbd>F10</kbd> | 打开当前焦点账号的右键菜单 |
| <kbd>F2</kbd> | 修改当前焦点账号备注与标识 |
| <kbd>Ctrl</kbd> + <kbd>←</kbd> / <kbd>→</kbd> | 调整账号顺序（未读筛选激活时禁用） |
| <kbd>F5</kbd> | 刷新发现独立窗口（仅发现，不强接） |
| <kbd>Esc</kbd> | 关闭浮层 / 弹窗，或在已接入聊天窗前台拦截误关 |

---

## 隐私与安全边界

- **不读取聊天正文**：绝不读取右侧聊天区历史记录，不注入或读取客户端进程内存，不访问本地聊天数据库。
- **纯内存处理**：账号头像提取与微信 4.x 未读预览（数字红标定位 + Windows 离线 OCR）均在内存中完成，绝不向磁盘写入截图或识别文本。
- **最小权限与零遥测**：以普通用户权限（`asInvoker`）运行，不联网上报任何账号、备注或消息内容。

---

## 开发者指南

### 环境要求

- Windows 11 x64
- Rust stable（`x86_64-pc-windows-msvc`）
- MSVC Build Tools 与 Windows SDK（含 `rc.exe`）

### 编译与测试

```powershell
# 运行全部单元测试（零依赖真实聊天账号）
cargo test --bin OneChat

# 编译全部测试目标（含隔离桌面测试）
cargo test --no-run

# 运行指定隔离桌面回归测试（不污染本机配置）
$env:APPDATA = $null
cargo test --test desktop -- --test-threads=1 native_dock_

# 构建发布版单 EXE（输出至 target\release\OneChat.exe）
cargo build --release
```

推送 `v*` 标签会自动触发 [`.github/workflows/windows-release.yml`](.github/workflows/windows-release.yml)，构建 Release EXE 并附带 `OneChat.exe.sha256` 发布至 GitHub Releases。

### 目录结构

```text
src/
├── main.rs                 # 入口、单实例互斥体、消息循环与全局快捷键钩子
├── app/                    # 应用主状态机
│   ├── mod.rs              # App 状态定义、主题同步与释放流程
│   ├── native_dock.rs      # 三端原生顶层贴靠、屏外停靠、Z 序协同与 U 形接缝衬底
│   ├── lifecycle.rs        # 窗口发现接入、账号切换、扫描与顺序管理
│   ├── events.rs           # 宿主窗口过程、缩放/命中测试与 WinEvent 监听
│   ├── events/dispatch.rs  # 消息分发、任务栏切换与最小化/恢复防回弹
│   ├── modals.rs           # 设置/管理/添加/右键菜单等弹窗调度
│   ├── tray_badge.rs       # 未读角标汇总、整合桌面通知与托盘路由
│   └── tests.rs            # 主状态机单元测试
├── client/                 # 客户端适配层（微信 / QQ / 企业微信）
│   ├── mod.rs              # Client / NativeDock 数据模型
│   ├── discover.rs         # 三端主窗识别、QQ 效率/经典模式判定与 OS 级实例统计
│   ├── avatar.rs           # 微信 / QQ / 企业微信账号头像内存提取
│   ├── uia.rs              # UIA 未读读取、会话跳转与非侵入点击
│   ├── ocr.rs              # 微信 4.x 纯内存离线 OCR 未读预览回退
│   └── window.rs           # 窗口位置恢复与 TSF/IME 辅助
├── ui/                     # Direct2D / DirectComposition 绘制层
│   ├── mod.rs              # 布局计算、主题色板与顶栏配色解析
│   ├── canvas/             # DirectComposition 表面、顶栏与内置矢量图标绘制
│   └── overlays/           # 悬停卡、弹出菜单、账号编辑与托盘未读浮层
├── badge.rs                # 后台未读红标与数字采样调度
├── notify.rs               # 原生托盘图标隐藏/恢复、闪烁检测、QQ 通知静音与任务栏角标
├── dialogs.rs              # 设置、窗口管理、添加账号与快捷键弹窗
├── desktop.rs              # 配置文件读写迁移、系统托盘与开机自启管理
└── emergency.rs            # 崩溃与 panic 兜底恢复（窗口、托盘、QQ 通知设置）
```

### 配置与调试环境变量

- **配置文件**：`%APPDATA%\OneChat\OneChat.json`（若 `APPDATA` 为空则回退至 EXE 同目录 `OneChat.json`；首次启动时若存在便携配置会自动单向迁移并保留原文件）。
- **开机自启**：写入 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\OneChat`（附带 `--startup` 参数）。
- **调试变量**：
  - `ONECHAT_DISABLE_DCOMP=1`：禁用 DirectComposition，回退至 `DCRenderTarget`。
  - `ONECHAT_TEST_FRAMES=<dir>`：运行隔离桌面集成测试时导出调试帧。

---

## 开源协议

本项目基于 [MIT License](LICENSE) 开源。
