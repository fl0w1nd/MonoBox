# 事件

实现：`crates/app-state/src/events.rs`（判定，有单元测试）、`crates/app/src/view/events.rs`（胶囊与列表）、`crates/app/src/view/details.rs`（详情对话框）。

事件记录已发生的异常，不打断操作；操作结果用浮层（[shell.md](shell.md#浮层)）。事件只保存在 GUI 内存中，GUI 退出后丢失。

## 事件来源

事件有两个级别：ERROR（红）、WARNING（琥珀）。来源包括核心、Helper 连接、GUI 上次崩溃、配置重写和系统代理状态变化。

| 事件 | 级别 | 判定 | 详情 | 日志 | 日志目录 |
|---|---|---|---|---|---|
| 核心崩溃 | ERROR | 两次连续 `Connected` 状态之间：`generation` 相同，`Started` → `Fatal` | `last_error` | `last_exit.stderr_tail` | Helper |
| Helper 连接中断 | ERROR | `Connected` → `Unreachable(error)`；安装、卸载、重启 Helper 期间除外 | `error` | — | Helper |
| Helper 连接中断 | ERROR | `Connected` → `NotInstalled`；安装、卸载、重启期间除外 | `<端点> 不存在` | — | Helper |
| gpui-box 上次运行时崩溃 | ERROR | 启动时应用日志目录存在 `last-panic.txt`（首行时间戳，其后 panic 信息）；读取后删除 | panic 首行 | panic 全文 | 应用 |
| 配置重写：移除冗余的 tun 配置 | WARNING | 有 tun 入站的进程首次进入 `Started`，且 `Status.tun.removed` 非空；同一详情在一次 GUI 运行中只记一次 | `保留 "<Status.tun.tag>"，移除 "<tag>"、…`；入站无 tag 时为 `/inbounds/<index>`。均为实际运行的配置（回滚后为回滚到的配置） | — | Helper |
| 系统代理被其他程序修改 | ERROR | 新状态的 `overwritten` 出现上一状态没有的服务名；持续覆盖不重复记录，取回后再次被覆盖重新记录 | 新增覆盖的服务名，以「、」连接 | — | Helper |
| 新网络服务 | WARNING | 前后状态均为 `settled`，`applied` 新增的服务名不在上一状态的 `applied` 或 `overwritten` 中；首次接管和取回不计 | 新服务名，以「、」连接 | — | Helper |
| 系统代理错误 | ERROR | 无待完成的用户开关操作时，`error` 非空且不同于上一状态；不受开关状态限制 | `error` 原文（以「系统代理」开头） | — | Helper |

系统代理状态暂不可用时保留最后已知的比较基线；重连或重订阅后与该基线比较。本次 GUI 运行首次取得状态时与默认状态比较，已有的覆盖或错误记录一次。

应用与 Helper 的各平台日志目录见 [system.md](system.md#日志)。

「配置重写：移除冗余的 tun 配置」的标题带 tooltip「只保留第一个 tun 入站」。

「系统代理被其他程序修改」的标题带 tooltip「使用系统代理的应用不再经过 gpui-box」；「新网络服务」带 tooltip「已设置系统代理」。

用户切换系统代理开关时，记录待完成操作（开启或关闭）和当时的 `error`。随后首个非空且不同于操作开始时的错误使操作失败，显示失败浮层（[shell.md](shell.md#浮层)），不记错误事件；否则，开启等待 `settled == true`，关闭等待 `settled == false`，到达后结束操作，不显示成功浮层。Apply 失败时结束操作，由调用失败浮层显示；Apply 返回时当前状态已到达目标也结束操作。恢复冲突只写日志。

不产生事件：启动失败（含替换失败后的回滚），由概览失败卡片（[overview.md](overview.md#停止态)）和浮层显示；上表以外的 `Status.rewrites`。

## 胶囊

- 位置：内容区标题栏，左缘与页面标题对齐，macOS 上与窗口红绿灯居中，Windows 上在自绘标题栏中居中（[shell.md](shell.md#窗口)）。高 22 px。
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
