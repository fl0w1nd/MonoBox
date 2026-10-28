# 数据流

## 数据形态

| 名称 | 类型 | 所有者 | 传递 |
|---|---|---|---|
| 配置（profile） | sing-box JSON 文本（[configuration.md](configuration.md)） | GUI | `StartRequest.profile` |
| 首选覆写 | `Overrides`，端口为首选值（0 表示默认），`api.secret` 为 GUI 保存的值 | GUI | `StartRequest.overrides` |
| 实际覆写 | `Overrides`，端口为分配结果，`api.secret` 非空 | helperd | `Status.overrides` |
| 运行配置 | `rewrite::apply` 的输出（[runtime-config.md](runtime-config.md)） | helperd | 核心 `-c` 参数 |
| 改写记录 | `Vec<Rewrite>` | helperd | `Status.rewrites`（[改写记录](runtime-config.md#改写记录)文本） |
| tun 运行事实 | `TunFacts`（[runtime-config.md](runtime-config.md#tun-入站)） | helperd | `Status.tun` |
| 运行意图、last-good | `Intent`（[lifecycle.md](lifecycle.md#意图)） | helperd | — |
| 核心状态 | `supervisor::Status` | helperd | `WatchStatus` |
| 系统代理开关、journal | `bool`、`Journal`（[system-proxy.md](system-proxy.md#设置)） | helperd | `SetSystemProxy`；`WatchSystemProxy` |
| 系统 DNS journal | `Journal`（同上） | helperd | `WatchSystemDns` |
| 运行数据 | 流量、出站组、模式、连接、日志 | 核心 | StartedService |

启动流程见 [lifecycle.md](lifecycle.md#startprofile-overrides)。核心进入 `Started` 后，GUI 以 `Status.api` 建立新会话（见下）。

## GUI 内部

```
helper-api ──▶ app_state::Helper ──watch<Connection>──┬──▶ Model（app）──▶ 视图、托盘
                                ├─watch<SystemProxyState>┤
                                └─watch<SystemDnsState>──┘
                                      │
                                      ▼
                   app_state::core::Core（按 generation 建会话）
                        ├─ watch<Snapshot>     ──▶ Model ──▶ 视图
                        ├─ watch<Connections>  ──▶ 连接页
                        └─ watch<Logs>         ──▶ 日志页（≤ 30 次/s 通知）
```

- `Helper`、`Core` 运行在 tokio 运行时；视图只读取 watch 通道，或等待命令返回的 future。
- `Core` 的会话目标为 `(generation, port, secret)`，仅在 `Status` 为 `STARTED` 或 `CHECKING`（旧核心仍在运行）且 `api` 有值时存在。目标变化时：终止旧会话，清空 `Connections`，再建立新会话。
  - 目标消失且 `Status` 为 `REPLACING`、`STARTING`（换核心、回滚）时，`Snapshot`、`Logs`、`Delays` 保留，新会话的数据到达后逐项替换：策略组、模式（新核心没有模式时置空）、流量、启动时间；日志接在旧行之后。
  - 其余情况（停止、`FATAL`、Helper 断开）清空 `Snapshot`、`Logs`、`Delays`。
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

## 触发替换的 GUI 事件

核心运行中（[lifecycle.md](lifecycle.md#gui-连接app-statesrchelperrs)）时，GUI 对以下事件发送 `Start`（以当前选中配置和 `settings.json` 的 `overrides`）：

| 事件 | 来源 |
|---|---|
| 选中另一个配置 | `Model::pick_profile` |
| 保存选中配置的内容 | `Model::save_content` |
| 选中的远程配置更新后内容改变 | `Model::update_remote` |
| 切换虚拟网卡开关 | `Model::set_tun` |
| 虚拟网卡开关为开时修改地址、排除网段、排除 APNs、DNS 模式 | `Model::set_tun_overrides` |

开启虚拟网卡的替换失败时，GUI 把开关恢复为关并写回 `settings.json`。修改其他 `overrides` 只写 `settings.json`，不发送命令。
