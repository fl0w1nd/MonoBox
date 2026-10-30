# 系统代理与系统 DNS

helperd 设置和恢复 macOS 网络服务的两种设置：系统代理（`Proxies`）和系统 DNS（`DNS`）。两者共用同一套 journal 事务与对账，只在写入内容和生效条件上不同。实现：

| 文件 | 内容 |
|---|---|
| `crates/lifecycle/src/service_settings.rs` | `Setting` trait、journal 事务（`Controller`） |
| `crates/lifecycle/src/system_setting.rs` | 对账（`SystemSetting`）、钩子 |
| `crates/lifecycle/src/proxy.rs` | `Proxies`：写入内容与生效条件 |
| `crates/lifecycle/src/dns.rs` | `Dns`：写入内容与生效条件 |
| `crates/helperd/src/macos/settings_store.rs` | SCPreferences 读写 |

核心不写系统代理和系统 DNS（[runtime-config.md](runtime-config.md)）。

## 设置

| | 系统代理 | 系统 DNS |
|---|---|---|
| SCPreferences 实体 | `/NetworkServices/<id>/Proxies` | `/NetworkServices/<id>/DNS` |
| 生效条件（`want`） | `Status.switches.system_proxy` ∧ `Status.overrides` 存在 | `Status.tun` 存在 ∧ `dns_mode` ≠ `disabled` ∧ `dns_address` 非空 |
| journal | `state/proxy-journal.json` | `state/dns-journal.json` |
| 写入后 | — | 刷新解析缓存：`dscacheutil -flushcache`、`killall -HUP mDNSResponder`；失败只记日志 |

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

### 系统 DNS

`ServerAddresses` 设为 `Status.tun.dns_address`。其余键（`SearchDomains` 等）不变。

写入的是服务的设置，物理网卡的 scoped resolver 也随之指向 `dns_address`；配置中读取系统 DNS 的 `local` 服务器因此不可用（[runtime-config.md](runtime-config.md#tun-入站) 的 `local_dns`）。

## 服务范围

当前网络位置（`CurrentSet`）中满足全部条件的服务：未停用（`__INACTIVE__`）、接口类型 `Ethernet`（Wi-Fi、以太网、雷雳网桥、iPhone USB）、接口未标记 `HiddenConfiguration`。以服务 ID 标识。

## 设置组

比较和恢复以组为单位：

| 设置 | 组 |
|---|---|
| 系统代理 | `[HTTPEnable, HTTPProxy, HTTPPort]`、`[HTTPSEnable, HTTPSProxy, HTTPSPort]`、`[SOCKSEnable, SOCKSProxy, SOCKSPort]`、`[ProxyAutoConfigEnable]`、`[ProxyAutoDiscoveryEnable]`、`[ExceptionsList]` |
| 系统 DNS | `[ServerAddresses]` |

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

每种设置一个对账任务。触发：核心 `Status` 变化（含 `Apply` 改变的 `switches`、`requests`）、每 5 s（`COVER_INTERVAL`）。

| 条件 | 动作 |
|---|---|
| 核心非 `Started`（已为当前代应用时 `Checking` 视同 `Started`），或该代已停止，或生效条件不成立 | journal 存在则 `restore`；失败时下次触发再试 |
| 已为当前代应用 | `cover_new_services` |
| 当前（代、`Status.requests`）已失败 3 次（`ATTEMPTS`） | 不重试 |
| 其他 | `restore`（如有）→ `enable`；`RecoveryPending` 时先 `restore` 再 `enable` |

- 钩子 `core_going_down(reason, generation)` 记录该代为已停止，journal 存在则立即 `restore`。之后只有更高的代才会重新应用，防止对账把设置指回正在停止的核心。两种设置的钩子以元组组合（[lifecycle.md](lifecycle.md#钩子)）。
- `Checking` 时旧核心仍在运行；校验新配置期间，已为它应用的设置保留。首次启动的 `Checking` 不应用。
- 失败按（代、`Status.requests`）计次，每次触发对账时重试，3 次后停止；核心换代或下一次 `Apply`（即使开关不变）后重新计次。生效条件不再成立时清除开启失败的 `error`；恢复失败的 `error` 保留到恢复成功。

## 恢复时机

| 事件 | 来源 |
|---|---|
| 生效条件不再成立（系统代理开关关、替换为无 tun 入站的进程） | 对账 |
| 两个开关皆关、替换、`Suspend`、最后一个会话结束、helperd 退出 | 钩子，进程停止前 |
| 核心自行退出、启动失败 | 钩子，进程退出后 |
| helperd 启动、退出 | [lifecycle.md](lifecycle.md#helperd-进程) |

helperd 被 SIGKILL 且不再启动时，两种设置保持 helperd 写入的值，直到下次 helperd 启动。

## 状态上报

| RPC | 内容 |
|---|---|
| `WatchSystemProxy` | `SystemProxyState { applied, error, settled }`：`applied` 为当前生效的服务名；`error` 为最近一次开启失败的原因或恢复时的冲突；`settled` 为已为当前代应用（`applied` 可为空，即范围内没有服务）。开关在 `Status.switches` |
| `WatchSystemDns` | `SystemDnsState { applied, error, settled }`：含义同上 |

恢复时的冲突文案：`<服务名>的代理设置已被其他程序修改，未还原`、`<服务名>的 DNS 设置已被其他程序修改，未还原`；多个服务名以「、」连接，拉丁字符与中文之间加空格（`Wi-Fi 的 DNS 设置`）。
