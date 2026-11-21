# 核心生命周期

实现：`crates/lifecycle/src/supervisor.rs`（状态机）、`crates/helperd/src/core.rs`（核心启动器）。

## 模型

- 一个 actor 任务持有核心子进程，命令串行处理。
- 两个开关（系统代理、虚拟网卡）是 helperd 追求的目标：任一为开时核心运行，两者皆关时停止。没有单独的启停命令。
- 核心只在有会话且属主在场时启动。会话结束不停止核心；属主离开、`Suspend`、两个开关皆关、helperd 退出时停止。helperd 启动时不启动核心。
- 每次启动时，helperd 读取属主用户数据目录中选中的配置与 GUI 覆写（[启动配置](architecture.md#启动配置)），生成运行配置。核心以工作目录中的运行配置启动（`sing-box run -c running.json -D <工作目录>`），留在 helperd 的进程组（macOS）或 Job Object（Windows）内。
- 任何启动或替换失败都停止核心。因此核心运行时，运行的就是最近一次启动时磁盘上选中的配置。
- `api` 服务是附着式的：只在核心运行时存在。停止、启动失败与退出信息由 helperd 的 `Status` 提供。

## 状态

状态图：[core-states.drawio](diagrams/core-states.drawio)；时序：[sequences.md](diagrams/sequences.md)。

| `CoreState` | 含义 |
|---|---|
| `Stopped` | 无核心进程 |
| `Checking` | 对候选运行配置执行 `sing-box check` |
| `Starting` | 进程已创建，等待 `GetVersion` 成功 |
| `Started` | `GetVersion` 成功，`Status.api` 有值 |
| `Replacing` | 换配置，正在停止旧进程 |
| `Stopping` | 正在停止进程 |
| `Fatal` | 启动失败，或运行中的核心自行退出；不自动重启，直到成功启动、`ClearError` 或两个开关皆关 |

`Status` 除状态外报告：开关（`switches`）、`Apply` 计数（`requests`）、进程代号（`generation`，每次创建进程加 1）、核心 API 端点（`api`）、运行事实（实际覆写、tun 事实、核心版本）、上次退出与错误（`last_exit`、`last_error`、`crashed`）。端点与运行事实属于已就绪的进程：进入 `Started` 时一并发布，没有进程时一并清除；替换中旧进程仍在运行时保留旧进程的值。上次退出信息（`last_exit`、`crashed`）在下一次尝试启动（进入 `Checking`）时清除，此后的失败属于这次启动；`last_error` 在启动成功时清除；`ClearError` 清除全部错误。

## 开关

helperd 在状态目录中保存 `switches.json`，只含两个开关，不含配置与覆写。`Suspend`、属主离开、helperd 退出不改变它。开关先写入文件再生效；写入失败时 `Apply` 失败，开关与核心都不变。

## 命令

### Apply

`ApplyRequest { system_proxy?, tun? }`：只带要改变的开关，未带的保持不变；两者都不带时，按磁盘上的当前配置重新核对。GUI 在配置或覆写写入完成后发送。先写入开关并发布到 `Status.switches`，再按情形处理：

| 情形 | 处理 |
|---|---|
| 两个开关皆关 | 停止进程 |
| 没有会话，或属主不在场 | 不创建进程；之后按开关恢复 |
| 读取配置或覆写失败（无选中配置、文件缺失或无法解析） | 失败 |
| 运行中的进程的配置内容、虚拟网卡开关、覆写都与本次读取的相同 | 不创建进程 |
| 其余 | 启动 |

启动：读取选中的配置与覆写 → 生成运行配置（[runtime-config.md](runtime-config.md)）→ `sing-box check` → 停止旧进程（有时）→ 创建进程并轮询 `GetVersion` 直到成功或超时。

**失败**：读取、校验、创建进程或就绪任一步失败时，停止仍在运行的进程，进入 `Fatal`，两个开关置为皆关。不回滚，不重试。被更新的 `Apply` 打断的启动不算失败，由接手的请求决定结果。

**启动期间的打断**：新的 `Apply`、`Suspend`、属主离开、helperd 退出都打断进行中的启动，原 `Apply` 返回 `ABORTED`。校验期间运行中的核心自行退出时进入 `Fatal`，开关皆关。会话变化不打断启动。

### 端口分配

系统代理入站与 API 端口从首选值（0 为默认 7890、9090）向上取第一个未被配置占用、且可绑定的端口。将被替换的核心正在使用的端口在其原监听范围内视为可绑定；监听从 127.0.0.1 扩大到所有网卡时，该端口还须在其余每个 IPv4 网卡地址上可绑定。测试与核心绑定之间存在竞争，被抢占表现为启动失败。

### Suspend

停止进程，不改开关。macOS 上返回前由 helperd 恢复系统代理、删除默认 resolver；Windows 的恢复由 GUI 执行（[system-proxy.md](system-proxy.md#windows)）。GUI 退出并选择停止核心时调用。

### 会话

`Session` 为服务端流，GUI 连接期间保持打开，流结束即会话结束。

- 会话数 0 → 1：属主在场、没有进程且有开关为开时，按 `Apply` 的启动处理，读取当前的配置与覆写。
- 会话数 1 → 0：不处理，核心继续运行。GUI 重新启动后的会话连接到仍在运行的核心。

### 属主在场

属主为安装时登记的用户（macOS `--owner-uid`，Windows `--owner-sid`）。

| 平台 | 在场 |
|---|---|
| macOS | 控制台用户为属主，随 `State:/Users/ConsoleUser` 变更重新读取 |
| Windows | 属主有一个活动的会话（本地或远程桌面），随 SCM 会话变更重新读取；`run` 前台运行时始终在场 |

锁屏不改变在场；注销、切换到其他用户时属主离开。读取失败时记日志：macOS 保持初值，Windows 按在场处理。

- 在场 → 不在场：按 `Suspend` 处理。
- 不在场 → 在场：有会话时按会话 0 → 1 处理。

### ClearError

清除错误，`Fatal` → `Stopped`。不改开关，不影响运行中的核心。

### 工作目录

`GetWorkingDirectory` 返回路径和大小。`CleanWorkingDirectory` 只在 `Stopped`、`Fatal` 时清空目录内容。

## 终止进程

请求核心正常退出，等待 12 s（核心自身的关闭超时为 10 s），超时强制结束。macOS 使用 SIGTERM 与 SIGKILL；Windows 见[核心进程](windows-helper.md#核心进程)。

## 钩子

`Hooks::core_going_down(reason, generation)` 在进程停止前（`Stop`、`Replace`、`Shutdown`）或之后（`Exited`）同步调用。macOS 的系统代理在 `Replace` 之外的钩子中恢复，`Replace` 保留接管；默认 resolver 在全部钩子中删除（[system-proxy.md](system-proxy.md)）。

## helperd 进程

macOS（Windows 见 [windows-helper.md](windows-helper.md#服务)）：

- 启动：创建状态目录 → 按 journal 恢复系统代理 → 启动 supervisor（`Stopped`，开关取自 `switches.json`）→ 读取属主在场 → 启动系统代理对账与默认 resolver 跟随 → 监听 socket → 打开[中断记录](#中断记录)。
- 退出（SIGTERM、SIGINT）：停止对账、resolver 跟随与中断记录 → 打断启动并停止核心，开关不变 → 恢复遗留的系统代理 journal → 按此时的状态记录一次并关闭中断记录 → 删除 socket。

## 中断记录

中断：开关要求的状态被用户以外的原因打断，从条件成立到条件消失。管理该状态的进程记录中断，保存在其数据目录，跨重启保留最近的条目：

| 中断 | 记录者 | 结束 |
|---|---|---|
| 核心意外退出（`Fatal` 且 `crashed`） | helperd | `ClearError` 或再次尝试启动 |
| 系统代理被其他程序修改、系统代理出错 | 系统代理的写入者：macOS 为 helperd，Windows 为 GUI | 条件消失；短时间内自行消失的不记录 |
| helperd 上次未正常退出 | helperd | 时间点，下次启动时记录 |

- 进程正常退出时，先按最终状态记录一次（最后一次恢复失败因而保留），再结束仍在持续的中断；未正常退出时，下次打开记录时结束。helperd 在开始服务前打开记录，因此启动失败不记为未正常退出。条目超出保留数时先删除最早结束的，持续中的不删除。
- 属主离开、`Suspend`、开关关闭、启动失败不是中断：前三者由用户或会话引起，启动失败由失败横幅显示（[ui.md](ui.md#结果与异常)）。
- `WatchInterruptions` 只提供已结束的中断；GUI 读取 helperd 的记录，不保存它。持续中的问题以状态显示，不在事件中列出。

## GUI 连接

`app-state/src/helper.rs` 维护到 helperd 的连接：`Connecting`、`NotInstalled`（端点不存在）、`Unreachable`（连接失败，自动重连）、`Outdated`（构建不符）、`Connected`（携带最新 `Status`）。

每次连接先比对构建：`Info.build` 为 helperd 启动时对自身可执行文件计算的 SHA-256，GUI 对包内 Helper 计算同一值。不一致时为 `Outdated`，不打开 `Session`，因而核心不启动，直到安装包内的 Helper；包内 Helper 无法读取时（包括安装包不完整）为 `Unreachable`。只有没有包内 Helper 目录的调试构建不比对。一致时打开 `Session`，连接结束时随之关闭。比对与会话在同一条传输连接上；连接断开后不自动重连到端点上的新进程，而是重新比对。

GUI 的「核心运行中」：`Connected` 且核心状态为 `Checking`、`Starting`、`Started`、`Replacing` 之一。

GUI 退出（托盘、应用菜单或 ⌘Q）：

| 条件 | 处理 |
|---|---|
| 核心运行中，`Settings.quit` 为 `ask` | 显示窗口和退出对话框（[ui.md](ui.md#窗口与退出)） |
| 核心运行中，`Settings.quit` 为 `keep` | 不调用 `Suspend`，不恢复系统代理，直接退出；核心继续运行 |
| 核心运行中且 `Settings.quit` 为 `stop`，或核心未运行 | 已连接时调用 `Suspend`，失败时不退出；Windows 上随后恢复 GUI 写入的系统代理 |

GUI 崩溃或被系统结束时会话随之结束，核心继续运行，直到属主离开或 helperd 退出。
