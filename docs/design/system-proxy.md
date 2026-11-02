# 系统代理与系统 DNS

helperd 在 macOS 上通过 SCPreferences 写入网络服务的系统代理（journal、对账），通过 SCDynamicStore 写入默认 resolver 作为系统 DNS（[系统 DNS](#系统-dns)）。Windows 的 GUI 系统代理见 [Windows](#windows)。实现：

| 文件 | 内容 |
|---|---|
| `crates/lifecycle/src/service_settings.rs` | `Setting` trait、journal 事务（`Controller`） |
| `crates/lifecycle/src/system_setting.rs` | 对账（`SystemSetting`）、钩子 |
| `crates/lifecycle/src/proxy.rs` | `Proxies`：写入内容与生效条件 |
| `crates/lifecycle/src/dns.rs` | `Dns`：跟随核心代际的默认 resolver |
| `crates/helperd/src/macos/settings_store.rs` | SCPreferences 读写 |
| `crates/helperd/src/macos/dns.rs` | SCDynamicStore 默认 resolver、解析缓存刷新 |

macOS 上核心不写系统代理和系统 DNS（[runtime-config.md](runtime-config.md)）。

## 设置

| 项目 | 系统代理 |
|---|---|
| SCPreferences 实体 | `/NetworkServices/<id>/Proxies` |
| 生效条件（`want`） | `Status.switches.system_proxy` ∧ `Status.overrides` 存在 |
| journal | `state/proxy-journal.json` |

首次接管条件：生效条件成立、核心 `Started`、尚未接管、该代核心未进入停止流程。已接管状态不与核心代际绑定。

journal 格式：`Journal { version: 1, spec, released, entries: [{service_id, service_name, original, applied, overwritten}] }`。每个条目保存最初原值、最近写入值及持久化的覆盖标记；`released` 表示 journal 由 `release` 留下，条目均为未标记的外部设置；空 journal 表示已接管但范围内没有服务。

加载时版本不等于 `JOURNAL_VERSION` 按 journal 不可读处理：返回恢复记录错误，保留文件，不改写系统设置。

## 写入内容

### 系统代理

`ProxySpec::mixed(port)`，`port` 为 `Status.overrides.proxy_port`：

| 键 | 值 |
|---|---|
| `HTTPEnable`/`HTTPProxy`/`HTTPPort` | `1` / `127.0.0.1` / `port` |
| `HTTPSEnable`/`HTTPSProxy`/`HTTPSPort` | 同上 |
| `SOCKSEnable`/`SOCKSProxy`/`SOCKSPort` | 同上 |
| `ProxyAutoConfigEnable`、`ProxyAutoDiscoveryEnable` | 原值为 1 时置 0 |
| `ExceptionsList` | 原列表之后追加 `ProxySpec.exceptions` 中尚未存在的项；`Status.overrides.tun.exclude_apns` 时 `exceptions` 为 `push.apple.com`，否则为空，列表不变 |

其余键（PAC URL、认证等）不变。

## 服务范围

当前网络位置（`CurrentSet`）中满足全部条件的服务：未停用（`__INACTIVE__`）、接口类型 `Ethernet`（Wi-Fi、以太网、雷雳网桥、iPhone USB）、接口未标记 `HiddenConfiguration`。以服务 ID 标识。

## 设置组

归属按服务整体判断：在原值到写入值改动过的全部组上，当前值均等于写入值才仍属于自己。组内键一起比较：

| 设置 | 组 |
|---|---|
| 系统代理 | `[HTTPEnable, HTTPProxy, HTTPPort]`、`[HTTPSEnable, HTTPSProxy, HTTPSPort]`、`[SOCKSEnable, SOCKSProxy, SOCKSPort]`、`[ProxyAutoConfigEnable]`、`[ProxyAutoDiscoveryEnable]`、`[ExceptionsList]` |

## 操作

### enable(spec)

1. 读取 journal，无 journal 时创建空记录；`released` 置为假。
2. 已有条目用其中的最初原值计算写入值，跳过标记为已被覆盖的条目；无条目的服务读取当前字典为原值。
3. 写入 journal（fsync），再按批次事务写入服务设置，回读校验。失败时尝试恢复并返回错误。
4. 范围内没有服务时保留空 journal，之后覆盖新服务。

### 覆盖新服务

`enable` 与 `reconcile` 对范围内不在 journal 中的服务保存原值、写 journal、写设置并回读校验。

### restore

`restore()` 用于停止钩子、helperd 启动和退出、GUI 停止；`release()` 用于已知系统代理开关关闭。两者共用恢复实现，按服务处理，已不存在的服务删除记录：

| 条件 | 动作 |
|---|---|
| 已标记为被覆盖 | 保留设置和原值；`restore` 保留标记，`release` 清除标记 |
| 未标记，当前值在全部改动组上等于写入值 | 写回过滤后的原值，删除条目 |
| 未标记，当前值在全部改动组上等于原值 | 不写，删除条目 |
| 其他 | 不写，保留原值；`restore` 在未释放的 journal 上标记为被覆盖，在已释放的 journal 上与 `release` 相同，保留为未标记 |

写回前，原值中主机为 `127.0.0.1` 且端口等于 journal spec 端口的 HTTP、HTTPS、SOCKS 组关闭。Windows 改为直连。未改动的其他键保留当前值。写后回读校验；写入或校验失败保留 journal，供重试。成功后保留外部设置的原值；`release` 保留条目时将 `released` 置为真。仅在条目被删除、标记或 `released` 变化时保存 journal，空则删除 journal。`restore` 仅报告本次新标记的冲突，重复恢复不写 journal、不重复记日志。`release` 不报告冲突。冲突只记 `tracing::warn!`，不产生 `error`。

## 对账（`SystemSetting`）

每个服务的归属变化：[proxy-ownership.drawio](diagrams/proxy-ownership.drawio)。

状态变化和每 5 s 触发：

| 条件 | 动作 |
|---|---|
| 已知系统代理开关关闭，`want` 为 None（优先于所有核心状态） | `release`，恢复自己的服务，保留外部设置的原值并清除标记 |
| 开关开启，核心 `Stopping`、`Stopped`、`Fatal` | journal 存在时 `restore` |
| 开关开启，核心 `Replacing`、`Checking`、`Starting`，或该代已进入停止流程 | 不接管、不恢复 |
| 核心 `Started` 且生效条件成立，尚未接管 | `enable` |
| 已接管 | 检测外部覆盖、更新 spec、覆盖新服务 |

运行中在全部改动组上等于写入值为仍属于自己，并撤除覆盖标记；任何其他值（包括原值）均标记为被覆盖并上报。被覆盖的服务不写回、不停止核心。写入内容变化时，仅更新仍属于自己的服务，保留最初原值并同步 journal 写入值及 spec。被覆盖的服务变回旧写入值时撤除标记，再按当前 spec 更新。

spec 更新的系统写入失败或回读校验不一致时：当前仍等于旧写入值的条目将 journal 的写入值恢复为旧值，spec 也恢复旧值；已经等于新写入值的条目保留新值。保存 journal，返回错误，下次对账重试。

接管失败按（代、`Status.requests`）计次，每次触发重试，3 次后等待核心换代或下一次 `Apply`。核心替换不清除已接管状态。钩子记录停止的代，迟到的 `Started` 不接管。

## 恢复时机

| 事件 | 来源 |
|---|---|
| 已知系统代理开关关闭 | 对账调用 `release`，优先于所有核心状态 |
| `Stop`、`Exited`、`Shutdown` | 钩子，条件同上；`Replace` 不恢复 |
| helperd 启动、退出 | 崩溃恢复、退出恢复；保留覆盖标记 |
| 卸载 `restore` 子命令 | 恢复仍属于自己的服务，跳过被覆盖的服务，最后删除 journal |

`release` 留下的 journal 已释放：此后的 `restore`（`Apply` 先发布开启的开关而核心仍为 `Stopped`、停止钩子、helperd 启动与退出、Windows GUI 启动与退出）不标记其中的条目，下次 `enable` 用最初原值重新接管。

替换失败且无核心运行时，supervisor 将开关皆关，由对账恢复并清除标记。回滚成功时按运行中规则对账。属主回来、helperd 重启时开关仍开，自动接管跳过持久化标记的服务。用户关再开时重新接管全部服务，已有条目仍使用最初原值。

helperd 被 SIGKILL 且不再启动时，系统代理保持写入值，直到下次 helperd 启动。

## 状态上报

`WatchSystemProxy` 返回 `SystemProxyState { applied, error, settled, overwritten }`：

- `applied`：仍属于自己的服务名。
- `overwritten`：接管期间已被其他程序修改的服务名；恢复后清空，不从恢复冲突列表生成。
- `settled`：已完成接管，服务列表可以为空。
- `error`：最近设置操作失败，不含恢复冲突。

开关取自 `Status.switches`。GUI 的状态展示见[事件](ui/events.md#事件来源)、[浮层](ui/shell.md#浮层)和[系统代理胶囊](ui/shell.md#页头)。

## 系统 DNS

helperd 在 SCDynamicStore 中写入一个默认 resolver，键为 `State:/Network/Service/C216FE0B-EC1C-4C07-906C-1B2DF90B4A3C/DNS`（不对应任何网络服务）：

| 键 | 值 |
|---|---|
| `SearchOrder` | `100000` |
| `ServerAddresses` | `Status.tun.dns_address` |
| `SupplementalMatchDomains` | `[""]` |

- 生效条件：`Status.tun` 存在 ∧ `dns_mode` ≠ `disabled` ∧ `dns_address` 非空。
- 写入：每代核心首次 `Started` 且生效条件成立时写入一次；失败只记日志，该代不再写入。
- 删除：钩子 `core_going_down` 删除为该代写入的键，该代之后不再写入。键为 session key，helperd 进程结束（含 SIGKILL）时由 configd 删除。
- 写入和删除后刷新解析缓存：`dscacheutil -flushcache`、`killall -HUP mDNSResponder`，各限 2 s；失败只记日志。

物理网络服务的 DNS 与 scoped resolver 不变；核心的 `local` DNS 服务器读取网络下发的 DNS。
## Windows

系统代理由 GUI 在用户会话中通过 WinINet 写入当前用户的连接设置（HKCU），不需要提权。helperd 以 LocalSystem 运行，不写用户的系统代理。系统 DNS 不在此流程内，Windows 虚拟网卡的 DNS 行为见 [runtime-config.md](runtime-config.md#windows-虚拟网卡)。

实现：`lifecycle/src/wininet.rs` 定义设置内容，`app-state/src/system_proxy/windows.rs` 读写 WinINet，`app-state/src/system_proxy.rs` 接入 journal 与对账。

### 连接与写入内容

范围为局域网默认连接（WinINet connection name 为 NULL，journal ID 为空串，显示名称为「局域网」），加上 `RasEnumEntriesW` 枚举的 RAS 电话簿连接（ID 与名称均为条目名）。运行中每 5 s 覆盖新连接，已删除的连接按 `gone` 处理。

| 字典键 | WinINet 选项 | 写入内容 |
|---|---|---|
| `flags` | `INTERNET_PER_CONN_FLAGS` | `PROXY_TYPE_DIRECT \| PROXY_TYPE_PROXY`，清除 PAC 与自动检测位 |
| `server` | `INTERNET_PER_CONN_PROXY_SERVER` | `127.0.0.1:<Status.overrides.proxy_port>` |
| `bypass` | `INTERNET_PER_CONN_PROXY_BYPASS` | 保留原有分号分隔条目，追加默认列表中尚未存在的项 |
| `autoconfig_url` | `INTERNET_PER_CONN_AUTOCONFIG_URL` | 只读，不写入 |

默认绕过列表采用 [clash-verge-rev 的 Windows 默认值](https://github.com/clash-verge-rev/clash-verge-rev/blob/dev/src-tauri/src/core/sysopt.rs)：

```text
localhost;127.*;192.168.*;10.*;172.16.*;172.17.*;172.18.*;172.19.*;172.20.*;172.21.*;172.22.*;172.23.*;172.24.*;172.25.*;172.26.*;172.27.*;172.28.*;172.29.*;172.30.*;172.31.*;*.local;<local>
```

设置组为 `[flags, server]` 和 `[bypass]`。启用方式与端点一起比较；任一改动组不再等于写入值，整个服务视为被覆盖。PAC URL 始终保留当前值。

读设置优先查询 `INTERNET_PER_CONN_FLAGS_UI`，失败时回退 `INTERNET_PER_CONN_FLAGS`，同时读取 server、bypass、PAC URL。写设置每个连接一次，随后发送 `INTERNET_OPTION_SETTINGS_CHANGED` 与 `INTERNET_OPTION_REFRESH` 通知。写入与恢复均由通用 `Controller` 回读校验。

### 对账、恢复与状态

GUI 启动时先恢复 journal；恢复失败且尚未首次连接 Helper 时，每 1 s 重试 `restore()`，成功后停止重试，不执行 `release`。在首次连接 Helper 后启动 `setting.spawn(status)`。已连接状态中的 state、generation、requests、switches、overrides 转为对账状态；之后断开时只将状态 watch 的 state 改为 `Stopped`，保留最后已知的 switches、overrides、generation。生效条件为系统代理开关开启且 overrides 存在。使用上述 `SystemSetting` 对账规则，核心替换及 `Checking`、`Starting` 期间保留已接管的设置。

journal 位于 GUI 数据目录 `app_state::paths::data_dir()` 下的 `proxy-journal.json`。启动本地对账前先 `restore()`，之后按「先写 journal，再改设置」的事务规则写入。

已知系统代理开关关闭时，共用对账优先执行 `release`。开关开启时，`Stopping`、`Stopped`、`Fatal` 按上述条件触发 `restore`，`Replacing`、`Checking`、`Starting` 保留设置。断开不视为关闭开关，通过保留最后已知开关的 `Stopped` 状态触发恢复，保留覆盖标记。状态发布订阅 `SettingState` 变化。GUI 退出并停止核心时先等待 `Suspend` 成功，再停止本地对账并恢复，最后退出；未连接时也先停止本地对账并恢复。恢复失败记日志并退出，journal 保留。GUI 退出并保留核心、GUI 崩溃或被系统结束时不恢复，journal 留在磁盘，系统代理继续指向核心；此后核心停止时，系统代理保持指向已关闭的端口，直到下次 GUI 启动时恢复，连接后按对账重新写入。

`Helper::system_proxy()` 在 Windows 上返回本地 `SettingState` 转换的 `SystemProxyState { applied, error, settled, overwritten }`，字段含义与上述状态上报相同，不订阅 helperd 的 `WatchSystemProxy`。
