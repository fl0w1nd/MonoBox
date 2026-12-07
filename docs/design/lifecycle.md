# 核心生命周期

实现：`crates/lifecycle/src/supervisor.rs`（状态机）、`crates/helperd/src/core.rs`（核心启动器）。

## 模型

- 一个 actor 任务持有核心子进程，命令串行处理。期望状态由命令改变，actor 每次改变后按期望状态对账（level-triggered）：
  - 两个开关（系统代理、虚拟网卡）：任一为开时核心运行，两者皆关时停止。没有单独的启停命令。
  - 最近接受的配置与覆写，只在内存中。
  - 属主是否在场。
- 核心只在有会话且属主在场时启动。会话结束不停止核心；属主离开、`StopCore`、两个开关皆关、helperd 退出时停止。helperd 启动时不启动核心。
- 每次启动使用 GUI 发来的配置与覆写（[启动配置](architecture.md#启动配置)）生成运行配置。核心以工作目录中的运行配置启动（`sing-box run -c config.json -D <工作目录>`），留在 helperd 的进程组（macOS）或 Job Object（Windows）内。
- 任何启动或替换失败都停止核心。因此核心运行时，运行的就是 GUI 最近发来且启动成功的配置。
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
| `Failed` | 启动失败，或运行中的核心自行退出；不自动重启，尝试启动、`ResetFailed` 或保存两个开关皆关时离开 |

`Status` 除状态外报告：开关（`desired_switches`）、开关的保存次数（`switch_request_count`）、进程代号（`invocation_id`，每次创建进程前加 1，创建失败也计入）、核心 API 端点（`api`，含 Web 面板启用状态）、运行事实（实际覆写、tun 事实、核心版本、进程号、配置标识 `profile_id`）、上次退出与错误（`last_exit`、`last_error`、`failure_reason`）。端点与运行事实属于已就绪的进程：进入 `Running` 时一并发布，没有进程时一并清除；替换中旧进程仍在运行时保留旧进程的值。`failure_reason` 区分配置无效、配置校验失败、启动失败与就绪后意外退出。`last_error` 与 `failure_reason` 只在 `Failed` 时有值；启动失败时 `last_error`、`last_exit` 描述这次启动。尝试启动（进入 `CheckingConfig`）、`ResetFailed`、保存两个开关皆关（两个开关皆关的 `Apply`、`StopCore`、清空工作目录）清除 `Failed` 与全部错误；启动随后被打断时结算为 `Running`（旧进程仍在运行）或 `Stopped`，不恢复之前的失败。

## 开关

helperd 在状态目录中保存 `helper-settings.json`，只含两个开关，不含配置与覆写。只有带开关的 `Apply`、`StopCore` 与清空工作目录改写它；会话结束、属主离开、helperd 退出不改变它。开关先写入文件再生效；写入失败时请求失败，什么都不变。启动失败与核心退出时开关置为皆关，此时写入失败只记日志。

## 命令

### Apply

`ApplyRequest { enable_system_proxy?, enable_tun_mode?, config_json?, overrides?, profile_id? }`：改变期望状态，接受后即返回，不等待核心；结果在 `Status` 中。未带的字段保持不变；配置与覆写同时带或同时不带。

- 带开关：合并后写入文件，`switch_request_count` 加 1。合并结果为皆关时清除 `Failed` 与错误（[状态](#状态)）。
- 带配置：替换最近接受的配置，不写文件，不计数，不清除 `Failed`。配置标识不同即为另一份配置，内容相同也替换进程。`profile_id` 只能随配置发送。

对账：

| 情形 | 处理 |
|---|---|
| 两个开关皆关或属主不在场 | 停止进程 |
| 没有接受过配置 | 不创建进程，等待配置 |
| 运行中的进程的配置、覆写、虚拟网卡开关都与期望相同 | 不创建进程 |
| 没有会话 | 不创建进程 |
| 其余 | 启动 |

启动：生成运行配置（[runtime-config.md](runtime-config.md)）→ `sing-box check` → 停止旧进程（有时）→ 创建进程并轮询 `GetVersion` 直到成功。

**就绪不设时限**：核心在下载远程规则集与订阅源之后才监听 API，首次启动的耗时取决于网络。就绪前不接管系统设置，等待只在进程退出或期望改变时结束。

**启动输出**：helperd 保存最新进程从创建到就绪写出的输出（有行数上限，保留最近的行），经 `WatchStartupOutput` 提供：先发保存的行，再发新行；新进程从头开始。核心的日志订阅（`SubscribeLog`）只覆盖 API 监听之后，这段输出由此补足。

**失败**：生成运行配置、校验、创建进程任一步失败或进程在就绪前退出时，停止仍在运行的进程，进入 `Failed`，两个开关置为皆关。不回滚，不重试。

**启动期间的命令**：命令在启动的每一步之间处理。改变期望的命令（`Apply`、`StopCore`、属主离开、helperd 退出）使启动在下一步之前结束，再按新的期望对账；期望不变的命令不打断启动。改变期望的命令处理完、对账结束后，才取下一个命令。校验期间运行中的核心自行退出时进入 `Failed`，开关皆关。

### 端口分配

系统代理入站与 API 端口从首选值（0 为默认 7890、9090）向上取第一个未被配置占用、且可绑定的端口。只监听本机时试绑 `127.0.0.1`；监听所有网卡时试绑通配地址与每个 IPv4 网卡地址（具体地址上的监听可与通配地址共用端口），网卡地址无法列出时启动失败，列出后已消失的地址不试绑。将被替换的核心自己的监听地址不试绑，它在新核心绑定前释放。测试与核心绑定之间存在竞争，被抢占表现为启动失败。

### StopCore

保存两个开关皆关（与 `Apply` 关闭两个开关相同，清除 `Failed`）并停止进程，之后的会话与只带配置的 `Apply` 不启动核心，直到打开开关。开关保存失败时返回错误，什么都不变。进程停止后返回；没有进程可停时，对上一代再执行一次停止钩子。macOS 上停止钩子恢复系统代理、删除默认 resolver，回复列出这次停止未能恢复的系统设置及原始错误；它们同时是事件记录中持续中的条目，未完成的恢复在之后的对账中重试；Windows 的恢复由 GUI 执行（[system-proxy.md](system-proxy.md#windows)）。GUI 退出时调用（[GUI 连接](#gui-连接)）。

### 会话

`OpenGuiSession` 为服务端流，GUI 连接期间保持打开，流结束即会话结束。

会话只决定能否创建进程，会话数变化不触发对账。GUI 连接后发送配置（[data-flow.md](data-flow.md#gui-发往-helperd-的请求)），由该 `Apply` 对账。会话数 1 → 0 时核心继续运行，GUI 重新启动后的会话连接到仍在运行的核心。

### 属主在场

属主为安装时登记的用户（macOS `--uid`，Windows `--user-sid`）。

| 平台 | 在场 |
|---|---|
| macOS | 控制台用户为属主，随 `State:/Users/ConsoleUser` 变更重新读取 |
| Windows | 属主有一个活动的会话（本地或远程桌面），随 SCM 会话变更重新读取；`run` 前台运行时始终在场 |

锁屏不改变在场；注销、切换到其他用户时属主离开。macOS 读不到控制台用户时视为不在场；无法跟随变更通知时记日志，保持最初读到的值。Windows 读取失败时记日志，保持上一次读到的值，此前为不在场。在场变化改变期望：离开时停止核心，开关不变；回来时按最近接受的配置对账。

### ResetFailed

清除错误，`Failed` → `Stopped`。不改开关，不影响进行中的启动与运行中的核心。

### 工作目录

`GetWorkingDirectory` 返回路径和大小。`ClearWorkingDirectoryContents` 是一次操作：保存两个开关皆关，停止核心（进行中的启动随之结束），再清空目录内容。开关保存失败时不做任何改变。

## 终止进程

请求核心正常退出，等待 12 s（核心自身的关闭超时为 10 s），超时强制结束。macOS 使用 SIGTERM 与 SIGKILL；Windows 见[核心进程](windows-helper.md#核心进程)。

## 钩子

`Hooks::core_going_down(reason, invocation_id)` 在进程停止前（`Stop`、`Replace`、`Shutdown`）或之后（`Exited`）同步调用。`Replace` 表示新进程紧接着创建：替换在旧进程停止之后、新进程就绪之前结束时，再以 `Stop` 或 `Shutdown` 调用一次。macOS 的系统代理在 `Replace` 之外的钩子中恢复，`Replace` 保留接管；默认 resolver 在全部钩子中删除（[system-proxy.md](system-proxy.md)）。

## helperd 进程

macOS（Windows 见 [windows-helper.md](windows-helper.md#服务)）：

- 启动：创建状态目录 → 打开[事件记录](#事件记录) → 按 journal 恢复系统代理 → 启动 supervisor（`Stopped`，开关取自 `helper-settings.json`）→ 读取属主在场 → 启动系统代理对账与默认 resolver 跟随 → 监听 socket → 事件记录进入服务中。
- 退出（SIGTERM、SIGINT）：停止对账与 resolver 跟随 → 打断启动并停止核心，开关不变 → 恢复遗留的系统代理 journal → 关闭事件记录 → 删除 socket。

## 事件记录

事件：开关要求的状态被用户以外的原因打断，或系统设置的操作失败，从条件成立到条件消失。管理该状态的进程记录事件，保存在其数据目录，跨重启保留最近的条目。事件记录是这类问题的唯一来源：持续中的条目是当前的问题，已结束的条目是历史。

| 事件 | 记录者 | 结束 |
|---|---|---|
| 核心意外退出（`Failed` 且 `failure_reason` 为意外退出） | helperd | 离开 `Failed`（[状态](#状态)） |
| 系统代理被其他程序修改 | 系统代理的写入者：macOS 为 helperd，Windows 为 GUI | 服务改回或不再接管；短时间内自行结束的不保留 |
| 系统代理设置失败：接管、保持、恢复各为一条 | 同上 | 该操作成功或不再需要；保持失败短时间内自行结束的不保留，接管与恢复失败无论长短都保留 |
| 系统 DNS 设置失败：写入、删除默认 resolver 各为一条 | helperd（macOS） | 该操作成功或不再需要 |
| helperd 上次未正常退出 | helperd | 时间点，下次启动时记录 |

- 来源在条件变化时同步报告：核心状态在每次发布后，系统设置在每次操作后。记录不从合并后的状态快照推断，短暂的条件不遗漏。
- 记录在进程开始时打开，结束上一进程遗留的持续条目；上一进程在服务中未关闭记录时记录一次未正常退出。进入服务中之前退出不算未正常退出，因此启动失败不记为未正常退出。进程正常退出时结束仍在持续的条目。条目超出保留数时先删除最早结束的，持续中的不删除。
- 属主离开、`StopCore`、开关关闭、启动失败不是事件：前三者由用户或会话引起，启动失败由失败横幅显示（[ui.md](ui.md#结果与异常)）。
- `WatchEvents` 提供持续中与已结束的条目；GUI 读取 helperd 的记录，不保存它。

## GUI 连接

`app-state/src/helper.rs` 维护到 helperd 的连接：`Connecting`、`EndpointMissing`（端点不存在）、`Unreachable`（连接失败，自动重连）、`Mismatch`（Helper 或核心与包内不符）、`Connected`（携带最新 `Status`）。

每次连接先以 `Info` 比对包内的 Helper 与核心：`Info.executable_sha256`、`Info.core_sha256` 是 helperd 启动时对自身可执行文件与其运行的核心计算的 SHA-256，分别等于包内 Helper 与 sing-box 的 SHA-256 才算一致；为空（helperd 读取失败）即不一致。没有包内 Helper 目录的调试构建不比对。

- `helperd` 的 crate 版本固定，不取 App 版本：版本进入二进制，固定后 macOS 上只有 GUI 变化的更新不改变包内 Helper 的字节，不要求重新安装 Helper。打包脚本与 CI 因此单独构建 `helperd`，`app` 在共享依赖上启用的 feature 不进入 Helper。Windows 的 Helper 带 App 版本的版本资源，每个版本的字节都不同；安装程序每次都更新 Helper（[distribution.md](distribution.md#windows-安装程序)），免安装版更新后由 GUI 提示更新。
- 不一致时为 `Mismatch`，不打开 `OpenGuiSession`，也不发送其他请求：核心未运行时不启动；已在运行的核心继续运行，直到安装包内的 Helper 时随旧 helperd 停止。包内 Helper 或核心无法读取时（包括安装包不完整）为 `Unreachable`。
- 一致时打开 `OpenGuiSession`，连接结束时随之关闭。比对与会话在同一条传输连接上；连接断开后不自动重连到端点上的新进程，而是重新比对。

GUI 的「核心运行中」：`Connected` 且核心状态为 `CheckingConfig`、`Starting`、`Running`、`Replacing` 之一。

GUI 退出入口为托盘、macOS 应用菜单、⌘Q 和 Windows 安装或卸载程序的请求。安装或卸载程序的请求直接进入退出流程，跳过确认对话框。

| 条件 | 处理 |
|---|---|
| 用户请求退出且核心运行中 | 显示窗口和退出对话框（[ui.md](ui.md#窗口与退出)），选择停止并退出后按下一行处理 |
| Windows 安装或卸载程序请求退出、核心未运行，或在对话框中选择停止并退出 | 已连接时调用 `StopCore`；Windows 上随后恢复 GUI 写入的系统代理。停止或恢复失败时不退出，再次退出时重试。未连接时直接退出，不恢复系统代理 |

GUI 崩溃或被系统结束时会话随之结束，核心继续运行，直到属主离开或 helperd 退出。
