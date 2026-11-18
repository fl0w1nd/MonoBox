# 数据流

## 数据形态

| 名称 | 所有者 | 传递 |
|---|---|---|
| 配置（profile）：sing-box JSON 文本 | GUI | `ApplyRequest.profile` |
| 首选覆写：端口为首选值，`api.secret` 为 GUI 保存的值 | GUI | `ApplyRequest.overrides` |
| 开关：`Switches { system_proxy, tun }` | helperd | `ApplyRequest.switches`、`Status.switches` |
| 实际覆写：端口为分配结果 | helperd | `Status.overrides` |
| 运行配置（[runtime-config.md](runtime-config.md)） | helperd | 核心的 `-c` 参数 |
| tun 运行事实 | helperd | `Status.tun` |
| 意图（[lifecycle.md](lifecycle.md#意图)） | helperd | — |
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
- `Core` 在核心有 API 端点时按 `(generation, port, secret)` 建立会话。换配置与回滚期间保留已有的运行数据，由新会话逐项替换；停止、`Fatal`、Helper 断开时清空。
- `Live<T>` 是视图按需发起的流：视图持有期间运行，丢弃或停止时取消 RPC，保留最后的结果。Taildrop 收件箱在换配置、回滚后接到新的核心上继续。Taildrop 发送不属于视图，记在 `Tailscale.sends`，离开页面后继续。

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

GUI 每次以 `settings.json` 的覆写和开关发送 `Apply`；开关取自 `Status.switches`，只改被切换的一个。GUI 不保存开关，失败后的开关由 helperd 决定。两个开关皆关时不带配置；否则切换配置或核心未运行时带上选中配置的内容，其余情形 helperd 沿用运行中的配置。

| 事件 | 条件 |
|---|---|
| 切换系统代理或虚拟网卡开关 | — |
| 选中另一个配置、保存选中配置的内容、选中的远程配置更新后内容改变 | 核心运行中 |
| 修改虚拟网卡的覆写 | 核心运行中且虚拟网卡开关为开 |
| 清空工作目录 | 核心运行中；先以两个开关皆关停止核心，成功后再清空 |

修改其他覆写只写 `settings.json`，在下一次创建核心进程时生效。GUI 退出等待 `Suspend` 期间不发送 `Apply`。
