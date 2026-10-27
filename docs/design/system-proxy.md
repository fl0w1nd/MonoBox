# 系统代理

helperd 设置和恢复 macOS 系统代理。实现：`crates/lifecycle/src/proxy.rs`（journal 事务）、`crates/lifecycle/src/system_proxy.rs`（对账）、`crates/helperd/src/macos/proxy_store.rs`（SCPreferences）。

系统代理生效 ⇔ 开关为开 ∧ 核心 `Started` ∧ 该代核心未进入停止流程。核心不写系统代理（[runtime-config.md](runtime-config.md)）。

## 状态文件

| 文件 | 内容 |
|---|---|
| `state/system-proxy.json` | 开关，`bool`；`SetSystemProxy` 先写此文件再生效 |
| `state/proxy-journal.json` | `Journal { version: 1, spec, entries: [{service_id, service_name, original, applied}] }`；存在即表示有未恢复的写入 |

## 写入内容

`ProxySpec::mixed(port)`：

| 键 | 值 |
|---|---|
| `HTTPEnable`/`HTTPProxy`/`HTTPPort` | `1` / `127.0.0.1` / `port` |
| `HTTPSEnable`/`HTTPSProxy`/`HTTPSPort` | 同上 |
| `SOCKSEnable`/`SOCKSProxy`/`SOCKSPort` | 同上 |
| `ProxyAutoConfigEnable`、`ProxyAutoDiscoveryEnable` | 原值为 1 时置 0 |
| `ExceptionsList` | 不变（`ProxySpec.exceptions` 为 `Some` 时整体替换） |

`port` 为 `Status.overrides.proxy_port`。其余键（PAC URL、认证等）不变。

## 服务范围

当前网络位置（`CurrentSet`）中满足全部条件的服务：未停用（`__INACTIVE__`）、接口类型 `Ethernet`（Wi-Fi、以太网、雷雳网桥、iPhone USB）、接口未标记 `HiddenConfiguration`。以服务 ID 标识。

## 设置组

比较和恢复以组为单位：

```
[HTTPEnable, HTTPProxy, HTTPPort]
[HTTPSEnable, HTTPSProxy, HTTPSPort]
[SOCKSEnable, SOCKSProxy, SOCKSPort]
[ProxyAutoConfigEnable]
[ProxyAutoDiscoveryEnable]
[ExceptionsList]
```

## 操作

### enable(spec)

1. journal 存在 → 返回 `RecoveryPending`。
2. 对范围内每个服务读原字典，计算 `applied`，写入 journal（fsync）。
3. 一次 SCPreferences 事务写入全部服务（加锁、提交、应用）。写入失败 → `restore`，返回错误。
4. 回读：任一服务的改动组不等于 `applied` → `restore`，返回 `NotApplied`。

### cover_new_services

journal 存在时，对范围内不在 journal 中的服务执行 enable 的第 2–4 步。

### restore

对 journal 中每个服务、每个被改动的组：

| 当前值 | 动作 |
|---|---|
| = `original` | 无 |
| = `applied` | 写回 `original`（`original` 中不存在的键删除） |
| 其他 | 不动，记为冲突 |

服务已不存在记为 `gone`。写入后回读校验，不一致则保留 journal 并返回错误（下次恢复重试）；成功后删除 journal。可重复执行。

## 对账（`SystemProxy`）

触发：核心 `Status` 变化、开关变化、每 5 s（`COVER_INTERVAL`）。

| 条件 | 动作 |
|---|---|
| 开关关，或核心非 `Started`，或该代已停止 | 有已应用的设置则 `restore` |
| 已为当前代应用 | `cover_new_services` |
| 当前（代、开关版本）已失败 | 不重试 |
| 其他 | `restore`（如有）→ `enable`；`RecoveryPending` 时先 `restore` 再 `enable` |

- 钩子 `core_going_down(reason, generation)` 记录该代为已停止并立即 `restore`。之后只有更高的代才会重新应用，防止对账把代理指回正在停止的核心。
- 失败按（代、开关版本）记录；再次设置开关（即使值相同）递增版本，触发重试。

## 恢复时机

| 事件 | 来源 |
|---|---|
| 开关关 | 对账 |
| 核心 `Stop`、替换、helperd 退出 | 钩子，进程停止前 |
| 核心自行退出、启动失败 | 钩子，进程退出后 |
| helperd 启动、退出 | [lifecycle.md](lifecycle.md#helperd-进程) |

helperd 被 SIGKILL 且不再启动时，系统代理保持 helperd 写入的值，直到下次 helperd 启动。

## 状态上报

`WatchSystemProxy` 推送 `SystemProxyState { requested, applied, error }`：`requested` 为开关；`applied` 为当前生效的服务名；`error` 为开启失败原因或恢复时的冲突。`SetSystemProxy` 在对账处理完开关（最长等待 5 s）后返回当时的状态。
