# 数据流

## 数据形态

| 名称 | 类型 | 所有者 | 传递 |
|---|---|---|---|
| 配置（profile） | sing-box JSON 文本（[configuration.md](configuration.md)） | GUI | `ApplyRequest.profile` |
| 首选覆写 | `Overrides`，端口为首选值（0 表示默认），`api.secret` 为 GUI 保存的值 | GUI | `ApplyRequest.overrides` |
| 开关 | `Switches { system_proxy, tun }`，目标值 | helperd | `ApplyRequest.switches`；`Status.switches` |
| 实际覆写 | `Overrides`，端口为分配结果，`api.secret` 非空 | helperd | `Status.overrides` |
| 运行配置 | `rewrite::apply` 的输出（[runtime-config.md](runtime-config.md)） | helperd | 核心 `-c` 参数 |
| 改写记录 | `Vec<Rewrite>` | helperd | `Status.rewrites`（[改写记录](runtime-config.md#改写记录)文本） |
| tun 运行事实 | `TunFacts`（[runtime-config.md](runtime-config.md#tun-入站)） | helperd | `Status.tun` |
| 意图（开关、last-good） | `Intent`（[lifecycle.md](lifecycle.md#意图)） | helperd | — |
| 核心状态 | `supervisor::Status` | helperd | `WatchStatus` |
| 系统代理 journal | `Journal`（[system-proxy.md](system-proxy.md#设置)） | macOS helperd；Windows GUI | macOS `WatchSystemProxy`；Windows 本地状态，均含 `overwritten` 服务名 |
| 默认 resolver | [系统 DNS](system-proxy.md#系统-dns) | helperd | — |
| 运行数据 | 流量、出站组、模式、连接、日志 | 核心 | StartedService |

启动流程见 [lifecycle.md](lifecycle.md#apply)。核心进入 `Started` 后，GUI 以 `Status.api` 建立新会话（见下）。

## GUI 内部

```
helper-api ──▶ app_state::Helper ──watch<Connection>──┬──▶ Model（app）──▶ 视图、托盘
                                └─watch<SystemProxyState>┘
                                      │
                                      ▼
                   app_state::core::Core（按 generation 建会话）
                        ├─ watch<Snapshot>     ──▶ Model ──▶ 视图
                        ├─ watch<Connections>  ──▶ 连接页、显示中的概览页
                        └─ watch<Logs>         ──▶ 日志页（≤ 30 次/s 通知）
```

- `Helper`、`Core` 运行在 tokio 运行时；视图只读取 watch 通道，或等待命令返回的 future。
- 连接表变化只通知连接页和当前显示的概览页，不通知 Model 或托盘。概览活跃连接数取连接表与 `Snapshot.traffic.connections` 的较大值，已关闭数和流量排行取连接表；Snapshot 仍经 Model 发布。
- macOS 的 `WatchSystemProxy` 在 Helper 断开或订阅结束时发布 `None`；连接仍在时每 1 s 重订阅，正常结束和流错误均重试，`Unimplemented` 等待下次连接。Model 保留最后已知状态作为事件比较基线；本次 GUI 运行首次取得状态时与默认状态比较。
- `Core` 的会话目标为 `(generation, port, secret)`，仅在 `Status` 为 `STARTED` 或 `CHECKING`（旧核心仍在运行）且 `api` 有值时存在。目标变化时：取消并等待旧会话结束，清空 `Connections`，再建立新会话。
  - 目标消失且 `Status` 为 `REPLACING`、`STARTING`（换核心、回滚）时，`Snapshot`、`Logs`、`Delays` 保留，新会话的数据到达后逐项替换：策略组、模式（新核心没有模式时置空）、流量、启动时间；日志接在旧行之后。
  - 其余情况（停止、`FATAL`、Helper 断开）清空 `Snapshot`、`Logs`、`Delays`。
- Windows 本地系统代理对账遇到无法转换的 `Overrides` 时记录警告，并按断开处理：只将核心状态置为 `Stopped`，保留最后已知的开关与网络覆写。
- 连接失败每 1 s 重试（单次超时 3 s）。

## 运行数据（`app-state/src/core`）

| 数据 | 订阅/读取 | 操作 | GUI 侧状态 |
|---|---|---|---|
| 速率、累计流量、内存、连接数 | `SubscribeStatus` | — | `Snapshot.traffic`、`Snapshot.history` |
| 出站组 | `SubscribeGroups` | `SelectOutbound`、`URLTest`、`SetGroupExpand` | `Snapshot.groups`、`Delays` |
| 模式 | `GetClashModeStatus`、`SubscribeClashMode` | `SetClashMode` | `Snapshot.modes` |
| 启动时间 | `GetStartedAt` | — | `Snapshot.started_at` |
| 连接 | `SubscribeConnections` | `CloseConnection`、`CloseAllConnections` | `Connections` |
| 日志 | `SubscribeLog`、`GetDefaultLogLevel` | `ClearLogs` | `Logs` |

## 发送 `Apply` 的 GUI 事件

GUI 以 `settings.json` 的 `overrides` 和开关发送 `Apply`；开关取 `Status.switches`，只改被切换的一个。带上选中配置的内容（`profile`）的情形见下表；其余情形不带，helperd 沿用运行中或正在启动的配置内容。helperd 据此启动、替换或停止核心（[lifecycle.md](lifecycle.md#apply)）。

配置携带规则由 `app_state::helper::apply_needs_profile` 判断：两个开关皆关时不带；至少一个为开，且切换配置或核心未运行时带上。配置更新后的重载条件由 `app_state::remote::should_reload` 判断，Model 构造和发送请求。

GUI 等待退出时的 `Suspend` 期间，`Model::apply` 不发送请求，包括远程配置更新完成后触发的替换。清空工作目录时，先等待停止的 `Apply` 成功返回，再构造并发送 `CleanWorkingDirectory`；停止失败时不发送清空请求。

| 事件 | 条件 | `profile` | 来源 |
|---|---|---|---|
| 切换系统代理开关 | — | 核心未运行时带上 | `Model::set_system_proxy` |
| 切换虚拟网卡开关 | — | 同上 | `Model::set_tun` |
| 选中另一个配置 | 核心运行中（[lifecycle.md](lifecycle.md#gui-连接app-statesrchelperrs)） | 带上 | `Model::pick_profile` |
| 保存选中配置的内容 | 同上 | 带上 | `Model::save_content` |
| 选中的远程配置更新后内容改变 | 同上 | 带上 | `Model::update_remote` |
| 修改地址、排除网段、排除 APNs、DNS 模式 | 同上，且虚拟网卡开关为开 | 不带 | `Model::set_tun_overrides` |
| 清空工作目录（核心运行中） | — | 不带 | `Model::clean_work_dir`，两个开关皆关 |

失败后的开关由 helperd 决定（`Status.switches`），GUI 不保存开关。修改其他 `overrides` 只写 `settings.json`，不发送命令。
