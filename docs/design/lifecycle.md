# 核心生命周期

实现：`crates/lifecycle/src/supervisor.rs`（状态机）、`crates/helperd/src/main.rs`（进程启停）、`crates/helperd/src/core.rs`（`SingBox` 启动器）。

## 模型

- 一个 actor 任务持有核心子进程，命令串行处理。
- GUI 的两个开关（系统代理、虚拟网卡）是 helperd 追求的目标：任一为开时核心运行，两者皆关时停止。没有单独的启停命令。
- 核心只在有会话且属主在场时启动（见[会话](#会话)、[属主在场](#属主在场)）。会话结束不停止核心；属主离开、`Suspend`、两个开关皆关、helperd 退出时停止。helperd 启动时不启动核心。
- 核心以 `sing-box run -c <工作目录>/running.json -D <工作目录> --disable-color` 启动，`stdin` 为 null。macOS 上与 helperd 同进程组，helperd 退出时 launchd 回收整组；Windows 进程组与 Job Object 见[核心进程](windows-helper.md#核心进程)。
- `api` 服务是附着式的：只在核心运行时存在，不报告启动前的失败。停止、启动失败、退出信息由 helperd 的 `Status` 提供。

## 状态

状态图：[core-states.drawio](diagrams/core-states.drawio)；时序：[sequences.md](diagrams/sequences.md)。

| `CoreState` | 含义 |
|---|---|
| `Stopped` | 无核心进程 |
| `Checking` | 对候选运行配置执行 `sing-box check` |
| `Starting` | 进程已创建，等待 `GetVersion` 成功 |
| `Started` | `GetVersion` 成功；`Status.api` 有值 |
| `Replacing` | 运行中收到需要新进程的 `Apply`，正在停止旧进程 |
| `Stopping` | 正在停止进程（两个开关皆关、`Suspend`、属主离开、helperd 退出） |
| `Fatal` | 启动失败，或运行中的核心自行退出（含校验候选配置期间，不自动重启）；`ClearError` 置为 `Stopped` |

命令处理结束且没有排队的命令时，状态取：有进程为 `Started`；否则最近一次进程启动失败或核心自行退出之后，没有进程启动成功、没有 `ClearError`、没有两个开关皆关的 `Apply` 时为 `Fatal`；其余为 `Stopped`。

`Status` 字段：

| 字段 | 设置 | 清除 |
|---|---|---|
| `switches` | 目标开关：每次 `Apply` 收到时为请求的值；启动失败后为仍在运行的进程的开关（见[意图](#意图)），没有进程时皆关；helperd 启动时为意图中的值 | 核心自行退出 |
| `requests` | 每次 `Apply` 加 1（系统设置据此重试，见 [system-proxy.md](system-proxy.md#对账systemsetting)） | — |
| `generation` | 每次创建进程（含回滚）加 1；helperd 重启后从 1 开始 | — |
| `api` | 进入 `Started`；替换的校验期间保留 | 进程停止、退出 |
| `pid` | 进程创建 | 进程停止、退出 |
| `core_version` | 进入 `Started`（`GetVersion` 返回值） | 下一次创建进程 |
| `rewrites` | 创建进程时，为该运行配置的改写记录 | 下一次创建进程 |
| `overrides` | 创建进程时，为分配后的实际值 | 下一次创建进程 |
| `tun` | 创建进程时，运行配置有 tun 入站则为其运行事实（[runtime-config.md](runtime-config.md#tun-入站)） | 下一次创建进程 |
| `last_exit` | 进程结束（退出码、信号、stderr 末 20 行） | 下一次创建进程；`ClearError` |
| `last_error` | 校验失败、启动失败、回滚；核心自行退出时为 `核心被信号 <n> 终止` 或 `核心已退出，退出码 <n>` | 进入 `Started`；`ClearError` |
| `crashed` | 运行中的核心自行退出（含校验候选配置期间） | 下一次创建进程；`ClearError` |

## 意图

`state/intent.json`（`Intent`）：

| 字段 | 写入 |
|---|---|
| `switches` | 与 `Status.switches` 同时写入；`Suspend`、属主离开、helperd 退出不改 |
| `last_good` | 启动成功 → 本次的配置内容、`Overrides`（首选端口，非实际端口）、开关；只改系统代理开关的 `Apply` 更新其开关。有进程运行时即为该进程 |

意图以内存中的值为准，每次修改都写入整个文件。写入失败时内存中的值照常生效，`Apply` 返回 `状态保存失败：<原因>`；下一次修改再次写入整个文件。

## 命令

### Apply

`ApplyRequest { switches, profile?, overrides }`。`requests` 加 1，意图和 `Status.switches` 设为 `switches`，然后：

| 情形 | 处理 |
|---|---|
| 两个开关皆关 | 有进程时调用 `core_going_down(Stop)`，状态 → `Stopping`，终止进程。`profile`、`overrides` 不使用 |
| 没有打开的会话，或属主不在场 | 不创建进程，返回当前 `Status`。`profile`、`overrides` 不使用；之后按意图中的开关恢复 `last_good`（[会话](#会话)、[属主在场](#属主在场)） |
| 未带 `profile` | 使用运行中进程的配置内容；没有进程时返回 `FAILED_PRECONDITION`（`无可用配置`） |
| 有运行中的进程，且配置内容、虚拟网卡开关相同，虚拟网卡开启时 `overrides.tun` 也相同 | 不创建进程；`last_good` 的开关更新为本次的值。其余 `overrides` 在下一次创建进程时生效 |
| 其余 | 启动（见下） |

失败后，若没有更新的 `Apply` 排队、helperd 未退出：意图和 `Status.switches` 设为仍在运行的进程的开关（`last_good` 的开关），没有进程时皆关。

启动：

1. **准备**。解析配置，失败返回 `INVALID_ARGUMENT`。分配端口（见下）；`api.secret` 为空时生成 24 字节随机十六进制串；执行 `rewrite::apply`，虚拟网卡开关决定是否保留 tun 入站（[runtime-config.md](runtime-config.md)）。
2. **校验**。状态 → `Checking`，写 `check.json`，执行 `sing-box check`（超时 30 s）；完成、超时或校验 future 被丢弃时删除 `check.json`。失败：`last_error` = `配置校验失败：<输出>`，返回 `INVALID_ARGUMENT`；正在运行的核心不受影响。
3. **停旧进程**（仅当有运行中的进程）。状态 → `Replacing`；调用 `core_going_down(Replace)`；终止旧进程。
4. **启动**。`generation` + 1，状态 → `Starting`，写 `running.json`，创建进程。每 200 ms 调一次 `GetVersion`（单次超时 1 s），直到成功或 15 s 超时；探测未返回时同样受此截止时间约束。
   - 成功：状态 → `Started`；`last_good` 写为本次的配置内容、`overrides`、开关。
   - 进程退出：`last_exit` 记录退出信息，状态 → `Fatal`，`last_error` = `核心启动失败：<退出方式>: <stderr 最后一个非空行>`。
   - 超时：终止进程，状态 → `Fatal`，`last_error` = `核心启动失败：核心 API 就绪超时`。
5. **回滚**。第 4 步失败，且满足以下全部条件时，用 `last_good` 的配置内容、`overrides`、开关重新执行准备和启动一次，结果不再回滚：
   - 本次 `Apply` 之前目标开关有一个为开（运行中、正在启动或恢复）；
   - 启动没有被打断（见下）；
   - `last_good` 存在，且配置内容、`overrides` 或虚拟网卡开关与本次不同。

   回滚后 `last_error` 为本次启动的错误；回滚成功时状态为 `Started`。

启动期间（第 2 步、第 4 步等待中，含回滚）的命令与事件：

| 命令或事件 | 处理 |
|---|---|
| 校验期间运行中的核心自行退出 | 调用 `core_going_down(Exited)`，记录退出信息，状态 → `Fatal`，`crashed` 置为真，两个开关皆关；原 `Apply` 返回 `ABORTED`（`启动已取消`），不替换、不回滚 |
| `Apply` | 打断启动：第 4 步中调用 `core_going_down`（两个开关皆关为 `Stop`，否则 `Replace`）并终止新进程；第 2 步中结束校验，运行中的核心不受影响。新命令排到下一个处理，未带 `profile` 时使用被打断的启动的配置内容。原 `Apply` 返回 `ABORTED`（两个开关皆关时为 `启动已取消`，否则为 `启动请求已被替换`），开关由新命令决定 |
| `Suspend`、属主离开 | 打断启动（第 4 步中为 `core_going_down(Stop)`）；原 `Apply` 返回 `ABORTED`（`启动已取消`），意图不变。随后按 `Suspend` 处理 |
| 会话开始、结束，属主回到在场 | 不打断；第一个会话开始时，该启动即为会话要恢复的内容 |
| helperd 退出 | 打断启动（第 4 步中为 `core_going_down(Shutdown)`），不再处理其他命令；原 `Apply` 返回 `ABORTED`，意图不变 |
| `ClearError`、工作目录 | 立即处理 |

### 端口分配

依次分配系统代理入站端口和 API 端口：

- 起点：`Overrides` 中的端口，0 取默认值（7890、9090）。
- 从起点向上取第一个满足条件的端口：不在已占用集合中，并且可以绑定（`proxy_lan`/`api.lan` 为 true 时测 `0.0.0.0`，否则测 `127.0.0.1`）或正被将被替换的核心使用。
- 已占用集合：配置中入站和服务的 `listen_port`（被覆写的第一个 `api` 服务除外）、`experimental.clash_api.external_controller` 和 `experimental.v2ray_api.listen` 中可解析的 `host:port` 或 `[v6]:port` 的端口，加上已分配的系统代理端口。
- 测试与核心绑定之间存在竞争；端口被抢占表现为启动失败。

### Suspend

有进程时调用 `core_going_down(Stop)`，状态 → `Stopping`，终止进程；之后为 `Stopped`（未确认的失败为 `Fatal`）。不改意图。核心停止后返回 `Status`；macOS 返回前由 helperd 恢复系统代理、删除默认 resolver，Windows 的恢复由 GUI 执行，见[系统代理](system-proxy.md#windows)。GUI 退出并停止核心时调用（见 [GUI 连接](#gui-连接app-statesrchelperrs)）。

### 会话

`Session` 为服务端流，不发送消息；GUI 连接期间保持打开，流结束（GUI 断开连接、进程退出）即会话结束。helperd 计数打开的会话：

| 变化 | 处理 |
|---|---|
| 0 → 1 | 属主在场、没有进程且意图中有开关为开时，以 `last_good` 的配置内容、`overrides` 和意图中的开关启动（按上述启动步骤，可回滚）；失败后开关按 `Apply` 的规则设置。意图中有开关为开而没有 `last_good` 时，开关置为皆关 |
| 1 → 0 | 不处理：运行中的核心继续运行，进行中的启动继续 |

开关为开的 `Apply` 只在有会话且属主在场时启动核心（见 [Apply](#apply)）。GUI 重新启动后打开的会话连接到仍在运行的核心。

### 属主在场

属主为安装时登记的用户：macOS 为 `--owner-uid`，Windows 为 `--owner-sid`。

| 平台 | 在场 | 重新读取 |
|---|---|---|
| macOS | 控制台用户（`SCDynamicStoreCopyConsoleUser`）的 UID 为 owner UID | `State:/Users/ConsoleUser` 的变更通知 |
| Windows | 属主有一个 `WTSActive` 状态的会话（`WTSEnumerateSessionsW`，会话用户为 `WTSQueryUserToken` 的令牌用户），本地或远程桌面 | SCM 会话变更控制（`SERVICE_CONTROL_SESSIONCHANGE`）；`run` 前台运行时始终在场 |

helperd 启动时读取一次作为初值，在第一个会话之前交给 supervisor。macOS 上注册通知失败时记日志，此后保持初值；Windows 上读取失败时记日志，按在场处理：枚举会话失败，或没有属主的活动会话而某个活动会话的用户读取失败（`WTSQueryUserToken` 返回 `ERROR_NO_TOKEN` 即会话无用户，不算失败）。锁屏不改变在场状态；注销、切换到其他用户时属主离开。

| 变化 | 处理 |
|---|---|
| 在场 → 不在场 | 按 `Suspend` 处理（意图不变）；进行中的启动被打断（见上表） |
| 不在场 → 在场 | 有打开的会话时按会话 0 → 1 处理 |

### ClearError

清除 `last_error`、`last_exit`、`crashed`；`Fatal` → `Stopped`。不改意图，不影响运行中的核心。

### 工作目录

`GetWorkingDirectory` 返回路径和大小。`CleanWorkingDirectory` 仅在 `Stopped`/`Fatal` 时清空目录内容，否则返回 `FAILED_PRECONDITION`。

## 终止进程

请求核心正常退出，等待 12 s（核心自身的关闭超时为 10 s），超时强制结束，回收一次。macOS 上分别使用 SIGTERM 与 SIGKILL；Windows 的停止事件与强制结束方式见[核心进程](windows-helper.md#核心进程)。

## 钩子

`Hooks::core_going_down(reason, generation)` 在进程停止前（`Stop`：两个开关皆关、`Suspend`、属主离开；`Replace`：换配置，或启动被新的 `Apply` 打断；`Shutdown`：helperd 退出）或之后（`Exited`：启动失败、核心自行退出）同步调用。macOS 系统代理在除 `Replace` 外的钩子中恢复，`Replace` 保留接管；默认 resolver 在全部钩子中删除，见 [system-proxy.md](system-proxy.md)。多个钩子以元组组合，按顺序调用。

## helperd 进程

以下为 macOS 流程；Windows 的服务流程见 [windows-helper.md](windows-helper.md#服务)，系统代理由 [GUI 恢复](system-proxy.md#windows)。

启动顺序：

1. 创建 `state/`、`state/core/`（0700）。
2. 按 journal 恢复系统代理（[system-proxy.md](system-proxy.md#restore)）。
3. 启动 supervisor，状态为 `Stopped`，`Status.switches` 为意图中的值。核心在第一个会话开始时启动（[会话](#会话)）。
4. 读取属主在场，开始接收变更通知（[属主在场](#属主在场)）。
5. 启动系统代理对账任务与默认 resolver 跟随任务。
6. 监听 socket，开始处理 GUI 请求。

退出（SIGTERM、SIGINT）：

1. 取消系统代理对账与默认 resolver 跟随任务，并等待它们结束。
2. 打断进行中的启动（见上），停止核心（`core_going_down(Shutdown)`），意图不变。
3. 恢复遗留系统代理 journal；无运行核心时也执行，并重试钩子中失败的恢复。
4. 删除 socket。

launchd 任务与安装见 [macos-helper.md](macos-helper.md)。

## GUI 连接（`app-state/src/helper.rs`）

| `Connection` | 条件 |
|---|---|
| `Connecting` | 初始 |
| `NotInstalled` | socket 文件不存在；每 2 s 重查 |
| `Unreachable(error)` | 连接、`GetInfo`、`Session` 或 `WatchStatus` 失败，或状态流结束；0.5 s 后重连 |
| `Connected { version, status }` | `WatchStatus` 每推一次更新 `status` |

每次连接在 `GetInfo` 之后打开 `Session`，连接结束时随之关闭。macOS 的 `WatchSystemProxy` 在每次连接成功后重新订阅。Windows 不订阅：系统代理状态由 [GUI 本地对账](system-proxy.md#windows)提供。

GUI 退出（`Model::quit`），由托盘、应用菜单或 ⌘Q 发起：

| 条件 | 处理 |
|---|---|
| 核心运行中（`Model::running`），`Settings.quit` 为 `ask` | 显示窗口和[退出对话框](ui/shell.md#退出) |
| 核心运行中，`Settings.quit` 为 `keep` | 不调用 `Suspend`，不恢复 GUI 写入的系统代理，直接退出；核心继续运行 |
| 核心运行中且 `Settings.quit` 为 `stop`，或核心未运行 | 已连接时调用 `Suspend`，成功后退出；失败时不退出，浮层第一行显示「退出失败」，第二行显示错误原文，并显示窗口。未连接时不调用 `Suspend`。退出前调用 `Helper::restore_system_proxy`，Windows 的恢复顺序与崩溃恢复见[系统代理](system-proxy.md#windows)，macOS 此调用为空操作 |

系统结束 GUI 进程（macOS 注销时的 `terminate:`、Windows 的 `WM_ENDSESSION`）不经过 `Model::quit`。GUI 崩溃或被系统结束时连接关闭，会话随之结束，核心继续运行，直到属主离开或 helperd 退出。

GUI 的「核心运行中」（`Model::running`）：`Connected` 且核心状态为 `Checking`、`Starting`、`Started`、`Replacing` 之一。
