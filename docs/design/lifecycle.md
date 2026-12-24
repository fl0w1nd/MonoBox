# 核心生命周期

实现：`crates/lifecycle/src/supervisor.rs`（状态机）、`crates/helperd/src/core.rs`（核心启动器）；GUI 一侧为 `crates/app/src/model`。

## 模型

- helperd 只执行命令，不保存开关与配置。一个 actor 任务持有核心子进程，命令串行处理：`StartCore` 启动或替换，`StopCore` 停止。
- 核心与 GUI 会话同生共死：只有在至少一个会话打开时才启动；最后一个会话结束时停止。helperd 启动时不启动核心。
- 每次启动使用 `StartCore` 带来的配置与覆写（[启动配置](architecture.md#启动配置)）生成运行配置。核心以工作目录中的运行配置启动（`sing-box run -c config.json -D <工作目录>`），留在 helperd 的进程组（macOS）或 Job Object（Windows）内。
- 任何启动或替换失败都停止核心。因此核心运行时，运行的就是最近一次启动成功的配置。
- 配置带 GUI 给出的配置标识（`profile_id`），helperd 不解读，随运行事实发布；界面据此标明运行中的配置。
- `api` 服务是附着式的：只在核心运行时存在。停止、启动失败与退出信息由 helperd 的 `Status` 提供。

## 状态

状态图：[core-states.drawio](diagrams/core-states.drawio)；时序：[sequences.md](diagrams/sequences.md)。

| `CoreState` | 含义 |
|---|---|
| `Stopped` | 无核心进程 |
| `CheckingConfig` | 对候选运行配置执行 `sing-box check` |
| `Starting` | 进程已创建，等待 `GetVersion` 成功 |
| `Running` | `GetVersion` 成功，`Status.api` 有值 |
| `Replacing` | 换配置，正在停止旧进程 |
| `Stopping` | 正在停止进程 |
| `Failed` | 启动失败，或运行中的核心自行退出；不自动重启 |

`Status` 除状态外报告：进程代号（`invocation_id`，每次创建进程前加 1，创建失败也计入）、核心 API 端点（`api`，含 Web 面板启用状态）、运行事实（实际覆写、tun 事实、核心版本、进程号、配置标识 `profile_id`）、上次退出与错误（`last_exit`、`last_error`、`failure_reason`、`unavailable_ports`）。端点与运行事实属于已就绪的进程：进入 `Running` 时一并发布，没有进程时一并清除；替换中旧进程仍在运行时保留旧进程的值。`failure_reason` 区分配置无效、配置校验失败、端口不可用、启动失败与就绪后意外退出。错误字段只在 `Failed` 时有值；启动失败时 `last_error`、`last_exit` 描述这次启动。

离开 `Failed`（同时清除全部错误）：尝试启动（进入 `CheckingConfig`）、`StopCore`、清空工作目录、最后一个会话结束。启动随后被打断时结算为 `Running`（旧进程仍在运行）或 `Stopped`，不恢复之前的失败。

处于 `Failed` 时，只有新的失败会再次发布 `Failed`。

## 开关

系统代理与虚拟网卡两个开关、“自动运行”保存在 GUI 的 `settings.json`，由 GUI 维护，默认皆关。开关表示用户要求的状态：任一为开时核心应当运行。

| 情形 | GUI 的处理 |
|---|---|
| 从皆关打开一个开关，或虚拟网卡改变 | 先写开关，再以此时读取的选中配置与覆写发 `StartCore`；读取失败时提示，不写开关 |
| 另一开关为开时改变系统代理 | macOS 发 `SetSystemProxy`；Windows 由 GUI 自己改写系统代理（[system-proxy.md](system-proxy.md#windows)）。不重启核心 |
| 两个开关都关 | 发 `StopCore` |
| 上面的请求失败 | 提示失败。被打开的开关改回关；被关闭的开关只在核心仍在启动或运行、且失败不是“核心未运行”或“系统设置清理失败”时改回开 |
| 开关为开且已连接时，选中配置、覆写或选中配置的内容改变 | `StartCore` |
| 收到 `Failed` 状态 | 两个开关写为关；按状态处理，重复收到结果相同。开关不全关时记下它们，供“改用”恢复 |
| 已建立的会话断开 | 两个开关写为关：helperd 随会话结束停止核心 |
| 停止（概览的启动面板、失败横幅的关闭与“前往设置”） | 两个开关写为关，发 `StopCore` |
| 端口不可用，用户点“改用 …” | 写入建议的端口，再按失败时记下的开关打开 |
| 清空工作目录 | 两个开关写为关，发 `ClearWorkingDirectoryContents` |
| macOS 应用内更新停止核心后替换失败 | 两个开关写为关（[distribution.md](distribution.md#应用内更新)） |
| 恢复备份 | 两个开关写为关，停止核心后重新启动 GUI（[configuration.md](configuration.md#备份与恢复)） |
| GUI 启动 | “自动运行”为关时两个开关写为关；为开时，在第一个与本包匹配的 `Connected` 快照上再读一次“自动运行”：仍为开且开关不全关时发 `StartCore`，否则两个开关写为关 |
| 退出、注销、崩溃 | 不改开关。“自动运行”在下次启动时恢复的，就是退出那一刻的开关 |

`settings.json` 无法读取时开关不可打开（[configuration.md](configuration.md#存储)）。

## 命令

### StartCore

`StartRequest { config_json, overrides, profile_id, tun, system_proxy }`：接受后即返回，不等待核心；结果在 `Status` 中。没有会话时返回 `FailedPrecondition`。每次请求都启动，替换运行中的核心，配置相同也替换。

启动：生成运行配置（[runtime-config.md](runtime-config.md)）→ `sing-box check` → 停止旧进程（有时）→ 创建进程并轮询 `GetVersion` 直到成功。系统代理请求（`system_proxy`）随进入 `CheckingConfig` 一并生效。

**就绪不设时限**：核心在下载远程规则集与订阅源之后才监听 API，首次启动的耗时取决于网络。就绪前不写入系统设置，等待只在进程退出或下一个命令结束它时结束。

**启动输出**：helperd 保存最新进程从创建到就绪写出的输出（有行数上限，保留最近的行），经 `WatchStartupOutput` 提供：先发保存的行，再发新行；新进程从头开始。每批附带首行在该进程输出中的序号，序号不连续表示中间的行已被丢弃。核心的日志订阅（`SubscribeLog`）只覆盖 API 监听之后，这段输出由此补足。

**失败**：生成运行配置、校验、创建进程任一步失败或进程在就绪前退出时，停止仍在运行的进程，进入 `Failed`。不回滚，不重试。

**启动期间的命令**：命令在启动的每一步之间处理。新的 `StartCore`、`StopCore`、清空工作目录、最后一个会话结束与 helperd 退出使启动在下一步之前结束，再执行新的命令；其余命令（`SetSystemProxy`、查询）不打断启动。校验期间运行中的核心自行退出时进入 `Failed`，启动随之结束。

### 端口

系统代理入站与 API 端口按覆写的值使用（0 为默认 7890、9090），不自动换用。端口已被配置自身的监听占用或无法绑定时，启动以端口不可用失败，`unavailable_ports` 列出每个不可用的端口，并附上从它向上第一个可绑定、且未被配置与另一个端口占用的端口作为建议。

只监听本机时试绑 `127.0.0.1`；监听所有网卡时试绑通配地址与每个 IPv4 网卡地址（具体地址上的监听可与通配地址共用端口），网卡地址无法列出时启动失败。将被替换的核心自己的监听地址不试绑，它在新核心绑定前释放。地址不存在以外的绑定错误都算不可用。测试与核心绑定之间存在竞争，被抢占表现为启动失败。

覆写的 API secret 为空时，helperd 为这次启动生成一个。

### SetSystemProxy

只在 macOS 上实现。改变运行中或正在启动的核心的系统代理请求，不重启核心；没有核心时返回 `FailedPrecondition`。

### StopCore

清除 `Failed` 并停止进程，正在进行的启动随之结束。进程停止后返回；没有进程可停时，对上一代再执行一次停止钩子。macOS 上停止钩子清除系统代理、删除默认 resolver，回复列出这次停止清理失败的系统设置及原始错误；它们同时是事件记录中持续中的条目（重试规则见 [system-proxy.md](system-proxy.md)）；Windows 的系统代理由 GUI 清除（[system-proxy.md](system-proxy.md#windows)）。

### 会话

`OpenGuiSession` 为服务端流，GUI 连接期间保持打开，流结束即会话结束。会话数降为 0 时（GUI 退出、崩溃，用户注销）按 `StopCore` 停止核心，正在进行的启动随之结束；紧接着又打开的会话不改变这一结果。

### 工作目录

`GetWorkingDirectory` 返回路径和大小。`ClearWorkingDirectoryContents` 清除 `Failed`，停止核心（进行中的启动随之结束），再清空目录内容。

## 终止进程

请求核心正常退出，等待 12 s（核心自身的关闭超时为 10 s），超时强制结束。macOS 使用 SIGTERM 与 SIGKILL；Windows 见[核心进程](windows-helper.md#核心进程)。

## 钩子

`Hooks::core_going_down(reason, invocation_id)` 在进程停止前（`Stop`、`Replace`、`Shutdown`）或之后（`Exited`）同步调用。`Replace` 表示新进程紧接着创建：替换在旧进程停止之后、新进程就绪之前结束时，再以 `Stop` 或 `Shutdown` 调用一次。macOS 的系统代理在 `Replace` 之外的钩子中清除，`Replace` 保留写入；默认 resolver 在全部钩子中删除（[system-proxy.md](system-proxy.md)）。

## helperd 进程

macOS（Windows 见 [windows-helper.md](windows-helper.md#服务)）：

- 启动：创建状态目录 → 打开[事件记录](#事件记录) → 清理遗留的系统代理 → 启动 supervisor（`Stopped`）→ 启动系统代理对账与默认 resolver 跟随 → 监听 socket → 事件记录进入服务中。
- 退出（SIGTERM、SIGINT）：停止对账与 resolver 跟随 → 打断启动并停止核心 → 关闭事件记录 → 删除 socket。

## 事件记录

事件：开关要求的状态被用户以外的原因打断，或系统设置的操作失败，从条件成立到条件消失。管理该状态的进程记录事件，保存在其数据目录，跨重启保留最近的条目。事件记录是这类问题的唯一来源：持续中的条目是当前的问题，已结束的条目是历史。

| 事件 | 记录者 | 结束 |
|---|---|---|
| 核心意外退出（`Failed` 且 `failure_reason` 为意外退出） | helperd | 离开 `Failed`（[状态](#状态)） |
| 系统代理被其他程序修改 | 系统代理的写入者：macOS 为 helperd，Windows 为 GUI | 服务改回或本轮结束；短时间内自行结束的不保留 |
| 系统代理设置失败：写入、清除各为一条 | 同上 | 该操作下一次成功或不再需要 |
| 系统 DNS 设置失败：写入、删除默认 resolver 各为一条 | helperd（macOS） | 该操作成功或不再需要 |
| helperd 上次未正常退出 | helperd | 时间点，下次启动时记录 |

- 来源在条件变化时同步报告：核心状态在每次发布后，系统设置在每次操作后。记录不从合并后的状态快照推断，短暂的条件不遗漏。
- 记录在进程开始时打开，结束上一进程遗留的持续条目；上一进程在服务中未关闭记录时记录一次未正常退出。进入服务中之前退出不算未正常退出，因此启动失败不记为未正常退出。进程正常退出时结束仍在持续的条目。条目超出保留数时先删除最早结束的，持续中的不删除。
- 会话结束、`StopCore`、开关关闭、启动失败不是事件：前三者由用户或会话引起，启动失败由失败横幅显示（[ui.md](ui.md#结果与异常)）。
- `WatchEvents` 提供持续中与已结束的条目；GUI 读取 helperd 的记录，不保存它。

## GUI 连接

`app-state/src/helper.rs` 维护到 helperd 的连接：`Connecting`、`EndpointMissing`（端点不存在）、`Unreachable`（连接失败，自动重连）、`Mismatch`（Helper 或核心与包内不符）、`Connected`（携带最新 `Status`）。

每次连接先以 `Info` 比对包内的 Helper 与核心：`Info.executable_sha256`、`Info.core_sha256` 是 helperd 启动时对自身可执行文件与其运行的核心计算的 SHA-256，分别等于包内 Helper 与 sing-box 的 SHA-256 才算一致；为空（helperd 读取失败）即不一致。没有包内 Helper 目录的调试构建不比对。

- `helperd` 的 crate 版本固定，不取 App 版本：版本进入二进制，固定后 macOS 上只有 GUI 变化的更新不改变包内 Helper 的字节，不要求重新安装 Helper。打包脚本与 CI 因此单独构建 `helperd`，`app` 在共享依赖上启用的 feature 不进入 Helper。Windows 的 Helper 带 App 版本的版本资源，每个版本的字节都不同；安装程序每次都更新 Helper（[distribution.md](distribution.md#windows-安装程序)），免安装版更新后由 GUI 提示更新。
- 不一致时为 `Mismatch`，不打开 `OpenGuiSession`，也不发送其他请求，核心不运行。包内 Helper 或核心无法读取时（包括安装包不完整）为 `Unreachable`。
- 一致时打开 `OpenGuiSession`，连接结束时随之关闭。比对与会话在同一条传输连接上；连接断开后不自动重连到端点上的新进程，而是重新比对。

GUI 的「核心运行中」：`Connected` 且核心状态为 `CheckingConfig`、`Starting`、`Running`、`Replacing` 之一。

GUI 退出入口为托盘、macOS 应用菜单、⌘Q 和 Windows 安装或卸载程序的请求。安装或卸载程序的请求直接进入退出流程，跳过确认对话框。

| 条件 | 处理 |
|---|---|
| 用户请求退出且核心运行中 | 显示窗口和退出对话框（[ui.md](ui.md#窗口与退出)），选择停止并退出后按下一行处理 |
| Windows 安装或卸载程序请求退出、核心未运行，或在对话框中选择停止并退出 | 已连接时调用 `StopCore`，成功后不再发送任何请求；Windows 上随后清除 GUI 写入的系统代理。停止或清除失败时不退出，再次退出时重试。未连接时直接退出（[system-proxy.md](system-proxy.md#windows)） |

GUI 崩溃或被系统结束时会话随之结束，helperd 停止核心。
