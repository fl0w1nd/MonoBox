# 窗口外壳与托盘

实现：`crates/app/src/view/mod.rs`、`crates/app/src/tray.rs`、`crates/app/src/main.rs`。

## 窗口

- 初始 1080×720，最小 920×640，居中。关闭窗口后应用继续运行：macOS 留在菜单栏，Windows 留在通知区域。退出经托盘；macOS 另有应用菜单「退出 gpui-box」。
- 布局：侧栏（208 px）+ 内容区（左右内边距 24 px）。内容区顶部是标题栏行：事件胶囊（[events.md](events.md)），左对齐页面标题。
- macOS 使用透明标题栏和原生红绿灯；侧栏顶部留白 52 px，内容区顶部留白 36 px。Windows 顶部为 34 px 自绘标题栏，事件胶囊左缘距窗口左侧 232 px；侧栏和内容区从标题栏下方留白 16 px 开始，不留红绿灯空间。
- Windows 标题栏空白区域使用原生命中测试，支持拖动、双击最大化/还原；右上角依次为最小化、最大化/还原、关闭，各宽 46 px、高 34 px，图标 16 px。最大化时名称和图标切换为「还原」。悬停和按下使用主题 token，关闭按钮使用危险色；按钮有 UIA 角色和中文名称。
- 主题跟随系统明暗；`primary` 为天蓝。

## 快捷键与菜单

| 操作 | macOS | Windows |
|---|---|---|
| 关闭窗口，保留后台运行 | ⌘W、红色关闭按钮 | Ctrl+W、Alt+F4、关闭按钮 |
| 隐藏应用 | ⌘H | — |
| 隐藏其他应用 | ⌥⌘H | — |
| 退出应用 | ⌘Q、应用菜单、托盘 | 托盘 |
| 日志复制、全选 | ⌘C、⌘A | Ctrl+C、Ctrl+A |

Windows 不安装应用菜单栏。Alt+F4 由系统处理。页面的 `secondary` 修饰键在 macOS 为 ⌘，在 Windows 为 Ctrl。日志选择行为见 [logs.md](logs.md#列表)。

## 单实例

Windows 在读取配置、消费崩溃记录、初始化日志和创建 Helper 会话前，以当前登录会话中的命名互斥量 `Local\dev.gpuibox.gui` 取得 GUI 实例资格。首实例在线程中创建隐藏的通知窗口，接收无负载的 `WM_APP + 1` 消息，并通过通道请求 GUI 显示已有窗口；窗口已关闭时重新创建，最小化时还原。

后续实例等待通知窗口就绪，将前台激活权限授予首实例，发送窗口请求，收到接受结果后退出。通知失败时启动失败，不创建第二个 GUI。请求可在 GUI 初始化期间排队。互斥量和通知窗口保留至 GUI 与运行时退出；进程终止时系统释放。macOS 的 `.app` 重开由 LaunchServices 和 GPUI `on_reopen` 处理。

## 侧栏

| 分组 | 页面 |
|---|---|
| 活动 | 概览、连接、日志 |
| 代理 | 策略组、网络、配置 |
| 设置 | 核心、系统、关于 |

- 项高 36 px，图标 16 px（[icons.md](icons.md)）。选中项：前景色、字重 medium、底色以弹簧过渡。
- 「系统」项：Helper 已连接且已安装的二进制与 app 包内不同时，右侧显示 7 px 主色圆点。
- 底部状态行：

| 条件 | 文字 | 圆点 | 点击 |
|---|---|---|---|
| `NotInstalled` | Helper 未安装 | 灰 | 打开系统页 |
| `Unreachable` | Helper 未连接 | 红 | 打开系统页 |
| `Started` | 运行中 + 运行时长 | 绿 | — |
| `Fatal` | 核心崩溃 / 启动失败（按 `Status.crashed`） | 红 | — |
| `Checking`/`Starting`/`Replacing` | 启动中… | 灰 | — |
| `Stopped`/`Stopping`/`Connecting` | 未运行 | 灰 | — |

## 页头

每页标题右侧，从左到右：

| 控件 | 显示条件 | 内容 |
|---|---|---|
| 模式切换 | 核心运行中，且配置定义两个以上模式 | 分段控件；切换调用 `SetClashMode` |
| 虚拟网卡胶囊 | 已连接 Helper | 「虚拟网卡」（`Status.switches.tun`）；圆点按序取第一个成立的：关为灰；`Status.tun` 存在且 `SystemDnsState.error` 非空为红；核心 `Started` 且 `Status.tun` 存在为绿；其余为黄。点击切换开关（`Model::set_tun`），命令执行中不可点 |
| 系统代理胶囊 | 已连接 Helper | 「系统代理」（`Status.switches.system_proxy`）；圆点：关为灰，开且已应用为绿，开但未应用为黄，有错误为红。点击切换开关（`Model::set_system_proxy`），命令执行中不可点 |

两个开关任一为开时核心运行，两者皆关时核心停止（[../data-flow.md](../data-flow.md#发送-apply-的-gui-事件)）。圆点区分关与开及生效状态（[../lifecycle.md](../lifecycle.md#状态)）。「核心运行中」的定义见 [../lifecycle.md](../lifecycle.md#gui-连接app-statesrchelperrs)。

## 浮层

内容区右下角，宽 ≤ 420 px：

- 操作结果：成功为绿勾，4 s 后消失；失败为红叉，常驻，带关闭按钮。
- 系统代理开关为开且 `SystemProxyState.error` 非空时，常驻一条「系统代理：<error>」。
- `Status.tun` 存在且 `SystemDnsState.error` 非空时，常驻一条「系统 DNS：<error>」。

## 退出

托盘、应用菜单或 ⌘Q 发起退出，处理规则见 [../lifecycle.md](../lifecycle.md#gui-连接app-statesrchelperrs)；停止核心后开关保留到下次启动。核心运行中且 `Settings.quit` 为 `ask` 时显示窗口并打开对话框：

| 项 | 内容 |
|---|---|
| 标题 | 退出 gpui-box |
| 说明 | 核心仍在运行，是否立即停止？ |
| 勾选项 | 记住我的选择（可在系统页更改），默认不勾选 |
| 按钮 | 「取消」、「在后台保持运行」（描边），「立即停止」（主色） |

| 操作 | 结果 |
|---|---|
| 立即停止 | 勾选时 `Settings.quit` 写为 `stop`；停止核心后退出 |
| 在后台保持运行 | 勾选时写为 `keep`；退出，核心继续运行 |
| 取消、Esc | 关闭对话框，不退出，不写设置 |

对话框打开期间再次发起退出时不打开第二个。

## 托盘

macOS 保持原生菜单栏图标的菜单交互。Windows 左键单击显示、激活窗口，已关闭时重新打开；右键弹出菜单，左键不弹菜单。

菜单：

| 项 | 内容 |
|---|---|
| 状态（不可点） | `Started`：「运行中 · <配置名>」；`Stopped`：「已停止」；`Fatal`：「核心崩溃」/「启动失败」；其余状态：「处理中…」；未连接：「Helper 未连接」 |
| 显示窗口 | |
| 系统代理 | 勾选项，同页头胶囊；未连接、命令执行中禁用 |
| 虚拟网卡 | 勾选项，同页头胶囊；未连接、命令执行中禁用 |
| 退出 gpui-box | 见[退出](#退出) |

图标在 macOS 上为应用图标的模板图像，在 Windows 上为彩色应用图标（[icons.md](icons.md#应用图标)）：核心运行中时不透明，其余状态 35% 不透明度。
