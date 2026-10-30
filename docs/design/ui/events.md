# 事件

实现：`crates/app-state/src/events.rs`（判定，有单元测试）、`crates/app/src/view/events.rs`（胶囊与列表）、`crates/app/src/view/details.rs`（详情对话框）。

事件记录已发生的异常，不打断操作；操作结果用浮层（[shell.md](shell.md#浮层)）。事件只保存在 GUI 内存中，GUI 退出后丢失。

## 事件来源

事件有两个级别：ERROR（红）、WARNING（琥珀）。

| 事件 | 级别 | 判定 | 详情 | 日志 | 日志目录 |
|---|---|---|---|---|---|
| 核心崩溃 | ERROR | 两次连续 `Connected` 状态之间：`generation` 相同，`Started` → `Fatal` | `last_error` | `last_exit.stderr_tail` | `/Library/Logs/gpui-box` |
| Helper 连接中断 | ERROR | `Connected` → `Unreachable(error)`；安装、卸载、重启 Helper 期间除外 | `error` | — | `/Library/Logs/gpui-box` |
| Helper 连接中断 | ERROR | `Connected` → `NotInstalled`；安装、卸载、重启期间除外 | `<端点> 不存在` | — | `/Library/Logs/gpui-box` |
| gpui-box 上次运行时崩溃 | ERROR | 启动时存在 `~/Library/Logs/gpui-box/last-panic.txt`（首行时间戳，其后 panic 信息）；读取后删除 | panic 首行 | panic 全文 | `~/Library/Logs/gpui-box` |
| 配置重写：移除冗余的 tun 配置 | WARNING | 有 tun 入站的进程首次进入 `Started`，且 `Status.tun.removed` 非空；同一详情在一次 GUI 运行中只记一次 | `保留 "<Status.tun.tag>"，移除 "<tag>"、…`；入站无 tag 时为 `/inbounds/<index>`。均为实际运行的配置（回滚后为回滚到的配置） | — | `/Library/Logs/gpui-box` |
| local DNS 指向虚拟网卡 | WARNING | 有 tun 入站的进程首次进入 `Started`，`Status.tun.local_dns` 为 true 且 `dns_mode` ≠ `disabled`；同一详情在一次 GUI 运行中只记一次；Windows 上不报告（[../runtime-config.md](../runtime-config.md#windows-虚拟网卡)） | `系统 DNS：<Status.tun.dns_address，以「、」连接>` | — | `/Library/Logs/gpui-box` |

「配置重写：移除冗余的 tun 配置」的标题带 tooltip「只保留第一个 tun 入站」。

不产生事件：启动失败（含替换失败后的回滚），由概览失败卡片（[overview.md](overview.md#停止态)）和浮层显示；上表以外的 `Status.rewrites`。

## 胶囊

- 位置：内容区标题栏，左缘与页面标题对齐，竖直方向与窗口红绿灯居中。高 22 px。
- 无事件：灰色小圆点（5 px）、弱化文字「无事件」、淡灰底。
- 有事件：带光晕的圆点、淡色底、「N 个事件」；颜色取事件中的最高级别（ERROR 红，否则琥珀）。

## 列表

- 点击胶囊弹出，宽 400 px，最高 420 px，内部滚动，最新在上。
- 顶部：「事件」，右侧「全部清除」。
- 每条：按级别着色的三角、标题（有 tooltip 时悬停显示）、时间（当天为时:分:秒，否则含日期）、详情（等宽小字，换行），右侧关闭按钮。
- 带日志的事件整行可点：收起列表，打开详情对话框。
- 无事件：「无事件」。

## 详情对话框

概览失败卡片和事件行共用。宽 560 px，竖直居中。

| 部分 | 内容 |
|---|---|
| 标题 | 「核心崩溃」「启动失败」或事件标题 |
| 原因 | 完整 `last_error` 或事件详情，换行 |
| 日志 | 等宽小字浅底框，最高 320 px，内部滚动；无日志不显示 |
| 底部 | 左「打开日志目录」（目录见上表）；右「复制日志」（有日志时）、「关闭」（主色） |

## 失败卡片的关闭

概览失败卡片的关闭调用 `ClearError`：清除 `last_error`、`last_exit`、`crashed`，`Fatal` → `Stopped`。不启停核心，不改开关；已记录的事件保留。
