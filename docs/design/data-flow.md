# 数据流

## 数据形态

| 名称 | 所有者 | 传递 |
|---|---|---|
| 配置（profile）：sing-box JSON 文本；选中项 | GUI | 用户数据目录，helperd 启动核心时读取（[启动配置](architecture.md#启动配置)） |
| 首选覆写：端口为首选值，`api.secret` 为 GUI 保存的值 | GUI | `settings.json`，同上 |
| 开关：`Switches { system_proxy, tun }`（[lifecycle.md](lifecycle.md#开关)） | helperd | `ApplyRequest` 中要改变的开关；`Status.switches` |
| 实际覆写：端口为分配结果 | helperd | `Status.overrides` |
| 运行配置（[runtime-config.md](runtime-config.md)） | helperd | 核心的 `-c` 参数 |
| tun 运行事实 | helperd | `Status.tun` |
| 核心状态 | helperd | `WatchStatus` |
| 系统代理 journal（[system-proxy.md](system-proxy.md)） | macOS helperd；Windows GUI | 系统代理状态 |
| 运行数据：流量、出站组、节点、订阅源、模式、连接、日志、Tailscale 端点 | 核心 | StartedService、ExtendedService |

## GUI 内部

```
helper-api ──▶ app_state::Helper ──watch<Connection>──┬──▶ Model（app）──▶ 视图、托盘
                                └─watch<SystemProxyState>┘
                                      │
                                      ▼
                   app_state::core::Core（按 generation 建会话）
                        ├─ watch<Snapshot>     ──▶ Model ──▶ 视图
                        ├─ watch<Connections>  ──▶ 连接页、概览页
                        ├─ watch<Logs>         ──▶ 日志页
                        ├─ watch<Tailscale>    ──▶ Model ──▶ 侧边栏、Tailscale 页
                        └─ Live<T>（工具测试、Ping、收件箱、下载）──▶ 持有它的视图
```

- `Helper`、`Core` 运行在 tokio 运行时；视图只读取 watch 通道，或等待命令返回的 future。
- `Core` 在核心有 API 端点时按 `(generation, port, secret)` 建立会话。核心代号变化，以及停止、`Fatal`、Helper 断开时，清空全部进程级数据（延迟、日志、订阅源、出站组等）；新会话建立后重新订阅，不保留旧代数据。
- `Live<T>` 是视图按需发起的流：视图持有期间运行，丢弃或停止时取消 RPC，保留最后的结果。Taildrop 收件箱在换配置后接到新的核心上继续。Taildrop 发送不属于视图，记在 `Tailscale.sends`，离开页面后继续。

## 运行数据（`app-state/src/core`）

GUI 使用以下 StartedService RPC：

| 数据 | 订阅/读取 | 操作 |
|---|---|---|
| 速率、累计流量、内存、连接数 | `SubscribeStatus` | — |
| 出站组 | `SubscribeGroups` | `SelectOutbound`、`URLTest`、`SetGroupExpand` |
| 出站与端点节点、延迟 | `SubscribeOutbounds` | `URLTest` |
| 模式 | `GetClashModeStatus`、`SubscribeClashMode` | `SetClashMode` |
| 启动时间 | `GetStartedAt` | — |
| 连接 | `SubscribeConnections` | `CloseConnection`、`CloseAllConnections` |
| 日志 | `SubscribeLog`、`GetDefaultLogLevel` | `ClearLogs` |
| 网络质量、STUN 测试 | `StartNetworkQualityTest`、`StartSTUNTest` | — |
| Tailscale 端点、节点 | `SubscribeTailscaleStatus` | `SetTailscaleExitNode`、`TailscaleLogout` |
| Tailscale Ping | `StartTailscalePing` | — |
| Taildrop | `SubscribeTaildropInbox`、`DownloadTaildropFile` | `SendTaildropFiles`、`MarkTaildropInboxRead`、`DeleteTaildropFile`、`CancelTaildropReceiving` |

GUI 使用 fork 的 ExtendedService RPC：

| 数据 | 订阅/读取 | 操作 |
|---|---|---|
| 订阅源状态、节点、延迟 | `SubscribeOutboundProviders` | `UpdateOutboundProvider`；节点测速调用 StartedService 的 `URLTest` |
| 内核能力 | `GetCapabilities` | — |
| Tailscale 强制中继（能力 `tailscale_force_relay`） | `SubscribeTailscaleForceRelayStatus` | `SetTailscaleForceRelay` |

## 发送 `Apply` 的 GUI 事件

`Apply` 不携带配置与覆写。切换开关时只带被切换的一个；其余事件在写入完成后发送不带开关的 `Apply`，由 helperd 读取磁盘上的当前配置重新核对；核心未运行或配置未变时 helperd 不做任何事。GUI 重新连接 helperd 时也发送一次。GUI 不保存开关，不按请求结果回退设置；界面呈现 helperd 发布的 `Status`。

| 事件 | 条件 |
|---|---|
| 切换系统代理或虚拟网卡开关 | — |
| 选中另一个配置、保存选中配置的内容、选中的远程配置更新后内容改变 | 已连接 |
| 在概览确认切换局域网访问 | 已连接 |
| 重新连接 helperd | — |
| 清空工作目录 | 核心运行中；先以两个开关皆关停止核心，成功后再清空 |

核心运行时网络页的覆写不可修改；核心未运行时修改只写 `settings.json`，在下一次启动时生效。GUI 退出等待 `Suspend` 期间不发送 `Apply`。
