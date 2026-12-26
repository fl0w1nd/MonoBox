# 数据流

## 数据形态

| 名称 | 所有者 | 传递 |
|---|---|---|
| 配置（profile）：sing-box JSON 文本；选中项 | GUI | 用户数据目录；选中配置的内容经 `StartRequest.config_json`（[启动配置](architecture.md#启动配置)），其标识经 `StartRequest.profile_id` |
| 运行中的配置标识 | helperd | `Status.profile_id`，与其他运行事实同时设置与清除（[lifecycle.md](lifecycle.md#状态)） |
| 覆写：端口（0 为默认值），`api.secret` 为 GUI 保存的值 | GUI | `settings.json`；`StartRequest.overrides` |
| 开关、自动运行（[lifecycle.md](lifecycle.md#开关)） | GUI | `settings.json`；`StartRequest.tun`、`StartRequest.system_proxy`，macOS 另有 `SetSystemProxy` |
| 实际覆写：端口为绑定的值，不含 API 端点与 Clash API secret | helperd | `Status.overrides`；端点在 `Status.api` |
| 运行配置（[runtime-config.md](runtime-config.md)） | helperd | 核心的 `-c` 参数 |
| tun 运行事实 | helperd | `Status.tun` |
| 核心状态 | helperd | `WatchStatus` |
| 系统代理状态、端口记录（[system-proxy.md](system-proxy.md)） | macOS helperd；Windows GUI | macOS `WatchSystemProxy`；端口记录不传递 |
| 系统 DNS 状态 | macOS helperd | `WatchSystemDns` |
| 运行数据：流量、出站组、节点、订阅源、模式、连接、日志、DNS 查询日志、Tailscale 端点 | 核心 | StartedService、ExtendedService |

## GUI 内部

```
helper-api ──▶ app_state::Helper ──watch<Connection>──┬──▶ Model（app）──▶ 视图、托盘
                                ├─watch<SystemProxyState>┤
                                ├─watch<SystemDnsState>──│──▶ Agent 服务
                                └─watch<StartupLog>  ──▶ 概览页（启动面板）、日志页
                                      │
                                      ▼
                   app_state::core::Core（按 invocation_id 建会话）
                        ├─ watch<Snapshot>     ──▶ Model ──▶ 视图
                        ├─ watch<Metrics>      ──▶ 主窗口、托盘
                        ├─ watch<Connections>  ──▶ 连接页、概览页
                        ├─ watch<Logs>         ──▶ 日志页
                        ├─ watch<Tailscale>    ──▶ Model ──▶ 侧边栏、Tailscale 页
                        └─ Live<T>（工具测试、DNS 查询与查询日志、Ping、收件箱、下载）──▶ 持有它的视图
```

- `Helper`、`Core` 运行在 tokio 运行时；视图只读取 watch 通道，或等待命令返回的 future。
- 每秒变化的数据（流量样本、连接）不镜像到 `Model`，也不触发 `Model` 通知，由显示它的界面直接订阅；快照只记录本会话是否已收到首个流量样本。策略组、出站、订阅源、模式、连接与日志各自记录是否已收到核心的首次上报，与正常的空结果区分。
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

日志页在会话的日志之前显示该进程的启动输出（helperd 的 `WatchStartupOutput`，[lifecycle.md](lifecycle.md#startcore)），清空日志时一并清除。清空经 `ClearLogs` 清除核心保存的日志，因此重新订阅不会重现，核心停止后该进程的启动输出也不再出现，Agent 与诊断的近期日志同样不再包含；日志文件与 `WatchStartupOutput` 不变。没有核心会话时不能清空。日志行只带距核心创建的秒数，时刻以 `Status.spawn_time_ms`（helperd 创建进程的时刻）为起点计算；`GetStartedAt` 是 API 开始服务的时刻，晚于创建一个启动耗时，只用于运行时长。

GUI 使用增强版内核的 ExtendedService RPC：

| 数据 | 订阅/读取 | 操作 |
|---|---|---|
| 订阅源状态、节点、延迟 | `SubscribeOutboundProviders` | `UpdateOutboundProvider`；节点测速调用 StartedService 的 `URLTest` |
| 内核能力 | `GetCapabilities` | — |
| DNS 查询（能力 `dns_query`） | `QueryDNS` | — |
| DNS 查询日志（能力 `dns_query_log`） | `GetDNSQueryLogStatus`、`QueryDNSQueryLog`、`SubscribeDNSQueryLog` | `ClearDNSQueryLog` |
| DNS 缓存（能力 `dns_cache`） | — | `ClearDNSCache` |
| Tailscale 强制中继（能力 `tailscale_force_relay`） | `SubscribeTailscaleForceRelayStatus` | `SetTailscaleForceRelay` |

## GUI 发往 helperd 的请求

请求在 GUI 的一个任务中按发出顺序逐个发送，不合并，不重发。何时发出由开关的规则决定（[lifecycle.md](lifecycle.md#开关)）。

| 请求 | 内容 |
|---|---|
| `StartCore` | 两个开关，以及发出时从磁盘读取的选中配置与覆写 |
| `SetSystemProxy`（macOS） | 系统代理开关 |
| `StopCore` | 停止；退出时发出的这一次成功后不再发送任何请求（[lifecycle.md](lifecycle.md#gui-连接)） |
| `ClearWorkingDirectoryContents` | [lifecycle.md](lifecycle.md#工作目录) |

配置的来源见[启动配置](architecture.md#启动配置)，正文的上限见 [configuration.md](configuration.md#校验)。
