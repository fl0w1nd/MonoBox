# 窗口外壳与托盘

实现：`crates/app/src/view/mod.rs`、`crates/app/src/tray.rs`、`crates/app/src/main.rs`。

## 窗口

- 初始 1080×720，最小 920×640，居中。关闭窗口后应用留在菜单栏；退出只经托盘或菜单 Quit。
- 布局：侧栏（208 px）+ 内容区（左右内边距 24 px）。内容区顶部是标题栏行：事件胶囊（[events.md](events.md)），左对齐页面标题。
- 主题跟随系统明暗；`primary` 为天蓝。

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

## 托盘

菜单：

| 项 | 内容 |
|---|---|
| 状态（不可点） | `Started`：「运行中 · <配置名>」；`Stopped`：「已停止」；`Fatal`：「核心崩溃」/「启动失败」；其余状态：「处理中…」；未连接：「Helper 未连接」 |
| 显示窗口 | |
| 系统代理 | 勾选项，同页头胶囊；未连接、命令执行中禁用 |
| 虚拟网卡 | 勾选项，同页头胶囊；未连接、命令执行中禁用 |
| 退出 gpui-box | 停止核心后退出 GUI，开关保留到下次启动（[../lifecycle.md](../lifecycle.md#suspend)） |

图标在 macOS 上为应用图标的模板图像，在 Windows 上为彩色应用图标（[icons.md](icons.md#应用图标)）：核心运行中时不透明，其余状态 35% 不透明度。
