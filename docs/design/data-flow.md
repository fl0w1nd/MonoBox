# 数据流

## 数据形态

| 名称 | 所有者 | 传递 |
|---|---|---|
| 配置（profile）：sing-box JSON 文本；选中项 | GUI | 用户数据目录；选中配置的内容经 `ApplyRequest.config_json`（[启动配置](architecture.md#启动配置)），其标识经 `ApplyRequest.profile_id` |
| 运行中的配置标识 | helperd | `Status.profile_id`，与其他运行事实同时设置与清除（[lifecycle.md](lifecycle.md#状态)） |
| 首选覆写：端口为首选值，`api.secret` 为 GUI 保存的值 | GUI | `settings.json`；`ApplyRequest.overrides` |
| 开关（[lifecycle.md](lifecycle.md#开关)） | helperd | `ApplyRequest` 中要改变的开关；`Status.desired_switches` |
| 实际覆写：端口为分配结果，不含 API 端点 | helperd | `Status.overrides`；端点在 `Status.api` |
| 运行配置（[runtime-config.md](runtime-config.md)） | helperd | 核心的 `-c` 参数 |
| tun 运行事实 | helperd | `Status.tun` |
| 核心状态 | helperd | `WatchStatus` |
| 系统代理 journal（[system-proxy.md](system-proxy.md)） | macOS helperd；Windows GUI | 系统代理状态 |
| 运行数据：流量、出站组、节点、订阅源、模式、连接、日志、Tailscale 端点 | 核心 | StartedService、ExtendedService |

## GUI 内部

```
helper-api ──▶ app_state::Helper ──watch<Connection>──┬──▶ Model（app）──▶ 视图、托盘
                                ├─watch<SystemProxyState>┘
                                └─watch<StartupLog>  ──▶ 概览页（启动面板）、日志页
                                      │
                                      ▼
                   app_state::core::Core（按 invocation_id 建会话）
                        ├─ watch<Snapshot>     ──▶ Model ──▶ 视图
                        ├─ watch<Metrics>      ──▶ 主窗口、托盘
                        ├─ watch<Connections>  ──▶ 连接页、概览页
                        ├─ watch<Logs>         ──▶ 日志页
                        ├─ watch<Tailscale>    ──▶ Model ──▶ 侧边栏、Tailscale 页
                        └─ Live<T>（工具测试、Ping、收件箱、下载）──▶ 持有它的视图
```

- `Helper`、`Core` 运行在 tokio 运行时；视图只读取 watch 通道，或等待命令返回的 future。
- 每秒变化的数据（流量样本、连接）不镜像到 `Model`，也不触发 `Model` 通知，由显示它的界面直接订阅；快照只记录本会话是否已收到首个流量样本。
- `Core` 在核心状态为 `Running` 或 `CheckingConfig` 且有 `Status.api` 时按 `(invocation_id, pid, port, secret)` 与该进程建立会话；会话号由 GUI 分配，不复用。这一目标变化或消失时（换进程、停止、`Failed`、Helper 断开），立即清空全部进程级数据（延迟、日志、订阅源、出站组、Tailscale 等），替换期间不显示旧进程的数据；新会话建立后重新订阅。
- 各通道的数据标明所属会话。命令与 `Live<T>` 指定其所操作数据的会话；该会话不是当前连接的会话时不执行，结果为 `Superseded`，界面不作为失败显示。
- 界面上依附会话的状态与操作属于以会话为身份的页面（Tailscale 页以会话与端点为身份）：身份变化时页面重建，只保留用户的输入与筛选；页面只显示本会话的数据，命令带本会话。没有会话状态的界面（概览、策略组、托盘菜单）随所呈现的快照带上其会话。
- `Live<T>` 是视图按需发起的流：视图持有期间运行，丢弃或停止时取消 RPC，保留最后的结果。Taildrop 发送不属于视图，记在 `Tailscale.outgoing_transfers`，离开页面后继续。

## 运行数据（`app-state/src/core`）

GUI 使用以下 StartedService RPC：

| 数据 | 订阅/读取 | 操作 |
|---|---|---|
| 速率、累计流量、内存、连接数 | `SubscribeStatus` | — |
| 出站组 | `SubscribeGroups` | `SelectOutbound`、`URLTest` |
| 出站与端点节点、延迟 | `SubscribeOutbounds` | `URLTest` |
| 模式 | `GetClashModeStatus`、`SubscribeClashMode` | `SetClashMode` |
| 运行时长 | `GetStartedAt` | — |
| 连接 | `SubscribeConnections` | `CloseConnection`、`CloseAllConnections` |
| 日志 | `SubscribeLog`、`GetDefaultLogLevel` | `ClearLogs` |
| 网络质量、STUN 测试 | `StartNetworkQualityTest`、`StartSTUNTest` | — |
| Tailscale 端点、节点 | `SubscribeTailscaleStatus` | `SetTailscaleExitNode`、`TailscaleLogout` |
| Tailscale Ping | `StartTailscalePing` | — |
| Taildrop | `SubscribeTaildropInbox`、`DownloadTaildropFile` | `SendTaildropFiles`、`MarkTaildropInboxRead`、`DeleteTaildropFile`、`CancelTaildropReceiving` |

日志页在会话的日志之前显示该进程的启动输出（helperd 的 `WatchStartupOutput`，[lifecycle.md](lifecycle.md#apply)），清空日志时一并清除。日志行只带距核心创建的秒数，时刻以 `Status.spawn_time_ms`（helperd 创建进程的时刻）为起点计算；`GetStartedAt` 是 API 开始服务的时刻，晚于创建一个启动耗时，只用于运行时长。

GUI 使用 fork 的 ExtendedService RPC：

| 数据 | 订阅/读取 | 操作 |
|---|---|---|
| 订阅源状态、节点、延迟 | `SubscribeOutboundProviders` | `UpdateOutboundProvider`；节点测速调用 StartedService 的 `URLTest` |
| 内核能力 | `GetCapabilities` | — |
| Tailscale 强制中继（能力 `tailscale_force_relay`） | `SubscribeTailscaleForceRelayStatus` | `SetTailscaleForceRelay` |

## GUI 发往 helperd 的请求

改变 helperd 状态的请求（`Apply`、`StopCore`、`ResetFailed`、`ClearWorkingDirectoryContents`）与配置发布进入 GUI 中同一个任务的队列，按发出顺序发送。相邻的配置发布只发最后一个。打开开关的请求带上此时读取的配置，取代此前尚未发出的配置发布。连接上 helperd 后，当前配置在已排队的请求之后重发。GUI 不保存开关，不按请求结果回退设置；界面呈现 helperd 发布的 `Status`。

当前配置是选中配置的内容加覆写，由 GUI 在一处计算，只在变化时发布：读取设置之后，配置库的每次写入（成功与否）之后，改变选中配置或覆写的设置更新之后。读取失败时显示错误，不发布，helperd 保留上次接受的配置。

| 事件 | 请求 |
|---|---|
| 连接上 helperd、当前配置变化 | 只带配置的 `Apply` |
| 打开系统代理或虚拟网卡开关 | 被切换的开关与此时从磁盘读取的选中配置加覆写；读取失败时显示错误，不发送 |
| 关闭开关 | 被切换的开关，不带配置 |
| 清空工作目录 | `ClearWorkingDirectoryContents`（[lifecycle.md](lifecycle.md#工作目录)） |
| 退出（[lifecycle.md](lifecycle.md#gui-连接)） | 已连接时发 `StopCore`（helperd 保存两个开关皆关），成功后不再发送任何请求 |

只带配置的 `Apply` 失败时显示错误（打开开关失败后在同一连接上发出的那一次只记日志，界面显示开关的错误），不重试，下一次配置变化、打开开关或重新连接时再发。配置正文的上限见 [configuration.md](configuration.md#校验)。
