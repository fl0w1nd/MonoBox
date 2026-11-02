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

设置生效 ⇔ 生效条件成立 ∧ 核心 `Started`（已为当前代应用时含 `Checking`）∧ 该代核心未进入停止流程。

journal 格式：`Journal { version: 1, spec, entries: [{service_id, service_name, original, applied}] }`；存在即表示设置由 helperd 接管（`entries` 可为空，即范围内还没有服务），恢复前不再开启。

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

比较和恢复以组为单位：

| 设置 | 组 |
|---|---|
| 系统代理 | `[HTTPEnable, HTTPProxy, HTTPPort]`、`[HTTPSEnable, HTTPSProxy, HTTPSPort]`、`[SOCKSEnable, SOCKSProxy, SOCKSPort]`、`[ProxyAutoConfigEnable]`、`[ProxyAutoDiscoveryEnable]`、`[ExceptionsList]` |

## 操作

### enable(spec)

1. journal 存在 → 返回 `RecoveryPending`。
2. 写入空 journal（只有 `spec`）。范围内没有服务时到此为止，之后出现的服务由 `cover_new_services` 接管。
3. 对范围内每个服务读原字典，计算 `applied`，追加到 journal（fsync）。
4. 一次 SCPreferences 事务写入全部服务（加锁、提交、应用）。写入失败 → `restore`，返回错误。
5. 回读：任一服务的改动组不等于 `applied` → `restore`，返回 `NotApplied`。

### cover_new_services

journal 存在时，对范围内不在 journal 中的服务执行 enable 的第 3–5 步。

### restore

对 journal 中每个服务、每个被改动的组：

| 当前值 | 动作 |
|---|---|
| = `original` | 无 |
| = `applied` | 写回 `original`（`original` 中不存在的键删除） |
| 其他 | 不动，记为冲突 |

服务已不存在记为 `gone`。写入后回读校验，不一致则保留 journal 并返回错误（下次恢复重试）；成功后删除 journal。可重复执行。

## 对账（`SystemSetting`）

系统代理使用一个对账任务。触发：核心 `Status` 变化（含 `Apply` 改变的 `switches`、`requests`）、每 5 s（`COVER_INTERVAL`）。

| 条件 | 动作 |
|---|---|
| 核心非 `Started`（已为当前代应用时 `Checking` 视同 `Started`），或该代已停止，或生效条件不成立 | journal 存在则 `restore`；失败时下次触发再试 |
| 已为当前代应用 | `cover_new_services` |
| 当前（代、`Status.requests`）已失败 3 次（`ATTEMPTS`） | 不重试 |
| 其他 | `restore`（如有）→ `enable`；`RecoveryPending` 时先 `restore` 再 `enable` |

- 钩子 `core_going_down(reason, generation)` 记录该代为已停止，journal 存在则立即 `restore`。之后只有更高的代才会重新应用，防止对账把设置指回正在停止的核心。系统代理与默认 resolver 的钩子以元组组合（[lifecycle.md](lifecycle.md#钩子)）。
- `Checking` 时旧核心仍在运行；校验新配置期间，已为它应用的设置保留。首次启动的 `Checking` 不应用。
- 失败按（代、`Status.requests`）计次，每次触发对账时重试，3 次后停止；核心换代或下一次 `Apply`（即使开关不变）后重新计次。生效条件不再成立时清除开启失败的 `error`；恢复失败的 `error` 保留到恢复成功。

## 恢复时机

| 事件 | 来源 |
|---|---|
| 生效条件不再成立（系统代理开关关） | 对账 |
| 两个开关皆关、替换、`Suspend`、属主离开、helperd 退出 | 钩子，进程停止前 |
| 核心自行退出、启动失败 | 钩子，进程退出后 |
| helperd 启动、退出 | [lifecycle.md](lifecycle.md#helperd-进程) |

helperd 被 SIGKILL 且不再启动时，系统代理保持 helperd 写入的值，直到下次 helperd 启动。

## 状态上报

| RPC | 内容 |
|---|---|
| `WatchSystemProxy` | `SystemProxyState { applied, error, settled }`：`applied` 为当前生效的服务名；`error` 为最近一次开启失败的原因或恢复时的冲突；`settled` 为已为当前代应用（`applied` 可为空，即范围内没有服务）。开关在 `Status.switches` |

恢复时的冲突文案：`<服务名>的代理设置已被其他程序修改，未还原`；多个服务名以「、」连接，拉丁字符与中文之间加空格（`Wi-Fi 的代理设置`）。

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

设置组为 `[flags, server]` 和 `[bypass]`。启用方式与端点一起比较，绕过列表独立比较；其他程序改动其中一组时，恢复保留该组并报告冲突，仍恢复其他未被改动的组。PAC URL 始终保留当前值。

读设置优先查询 `INTERNET_PER_CONN_FLAGS_UI`，失败时回退 `INTERNET_PER_CONN_FLAGS`，同时读取 server、bypass、PAC URL。写设置每个连接一次，随后发送 `INTERNET_OPTION_SETTINGS_CHANGED` 与 `INTERNET_OPTION_REFRESH` 通知。写入与恢复均由通用 `Controller` 回读校验。

### 对账、恢复与状态

GUI 将已连接的 helperd 状态中的 state、generation、requests、switches、overrides 转为对账状态；未连接视为 `Stopped`。生效条件为系统代理开关开启且 overrides 存在。使用上述 `SystemSetting` 对账规则，包含 `Checking` 时保留当前代已应用的设置。

journal 位于 GUI 数据目录 `app_state::paths::data_dir()` 下的 `proxy-journal.json`。启动本地对账前先 `restore()`，之后按「先写 journal，再改设置」的事务规则写入。

系统代理开关关闭、核心停止或进入 `Fatal`、替换时进入 `Replacing`、与 helperd 断开均触发恢复。GUI 退出并停止核心时先等待 `Suspend` 成功，再停止本地对账并恢复，最后退出；未连接时也先停止本地对账并恢复。恢复失败记日志并退出，journal 保留。GUI 退出并保留核心、GUI 崩溃或被系统结束时不恢复，journal 留在磁盘，系统代理继续指向核心；此后核心停止时，系统代理保持指向已关闭的端口，直到下次 GUI 启动时恢复，连接后按对账重新写入。

`Helper::system_proxy()` 在 Windows 上返回本地 `SettingState` 转换的 `SystemProxyState { applied, error, settled }`，字段含义和冲突文案与上述状态上报相同，不订阅 helperd 的 `WatchSystemProxy`。
