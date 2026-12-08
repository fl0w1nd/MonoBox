# 系统代理与系统 DNS

系统代理在 macOS 上由 helperd 写入（SCPreferences），在 Windows 上由 GUI 写入当前用户的 WinINet 设置。两个平台共用 `lifecycle` 中的 journal 事务与对账规则（`service_settings`、`system_setting`）；平台只提供读写与写入内容（macOS `proxy`，Windows `wininet`）。系统 DNS 只在 macOS 上由 helperd 写入。核心不写系统代理和系统 DNS（[runtime-config.md](runtime-config.md)）。

## 所有权

- 写入内容：代理指向 `127.0.0.1:<Status.overrides.proxy_port>`（helperd 注入的入站），关闭 PAC 与自动发现，在原有绕过列表后追加缺少的项。macOS 设置 HTTP、HTTPS、SOCKS 三组，排除 APNs 时追加 `push.apple.com`；Windows 写入单个代理服务器，追加本地与私有网段的默认绕过列表。其余设置不变。
- 范围：每个网络服务（macOS：当前网络位置中启用的物理接口服务；Windows：局域网默认连接与 RAS 连接）。运行中出现的新服务同样接管。
- 每次写入前先在 journal 中记下待写值，写入成功且回读一致后记为写入值。journal 保存每个服务的原值、写入值与待写值；原值按设置组记录，为该组第一次写入前的值；从未写入的组不改写，恢复时以当前设置为准。无法读取的 journal 不改写系统设置。
- 在所有改动过的设置组上，当前值等于写入值或待写值的服务属于自己。接管期间（含换配置），其他程序修改过的服务上报为被修改，不写回，也不停止核心；当前值改回写入值或待写值后重新跟随核心。
- 恢复时不论服务是否被其他程序修改，一律写回 journal 中的原值。

服务的归属变化：[proxy-ownership.drawio](diagrams/proxy-ownership.drawio)。

## 恢复

`restore` 把 journal 中的每个服务写回原值；已消失的服务不重建，从 journal 删除。执行时机：系统代理请求为关、停止钩子、核心 `Stopping`、`Stopped`、`Failed`、接管失败、helperd 启动与退出、Windows GUI 启动与已连接 Helper 时退出、macOS 卸载。

恢复时，原值中指向 `127.0.0.1` 且端口与本应用写入的端口相同的手动代理改为关闭（Windows 上只清除已启用的手动代理，PAC 与自动检测不变），不恢复成指向本应用。写入失败时保留这次写入涉及的全部记录，下次恢复时重写，包括回读已是原值的服务；写入成功且回读一致的服务从 journal 删除，其余保留供重试；全部恢复后删除 journal。

## 对账

状态变化时与每 5 s 执行：

| 条件 | 动作 |
|---|---|
| 系统代理请求为关（优先于核心状态） | journal 存在时 `restore` |
| 请求为开，核心 `Stopping`、`Stopped`、`Failed` | journal 存在时 `restore` |
| 请求为开，核心 `Replacing`、`CheckingConfig`、`Starting` | 保持现状：换配置不撤销接管 |
| 核心 `Running`，尚未接管 | 接管 |
| 已接管 | 检测外部修改、更新端口、接管新服务 |

系统代理请求：macOS 为 `StartRequest.system_proxy` 与 `SetSystemProxy`，Windows 为 GUI 的系统代理开关。接管失败时恢复全部服务，按（核心代号、请求次数）计次，共尝试 3 次（含首次）后等待核心换代或下一次请求。已接管后更新端口或接管新服务失败只上报，保留归属，下次对账重试。接管时，上次恢复未完成而留在 journal 中的服务沿用其中的原值。已停止的代迟到的 `Running` 不接管。

helperd 被强制结束且不再启动时，系统代理保持写入值，直到下次 helperd 启动时恢复。

## 状态上报

`SystemProxyState { applied, settled }`：仍属于自己的服务、是否已完成接管。macOS 经 `WatchSystemProxy` 提供；Windows 由 GUI 本地对账提供。被其他程序修改的服务与设置失败只作为写入者[事件记录](lifecycle.md#事件记录)中的条目上报，GUI 的展示见 [ui.md](ui.md#结果与异常)。

## 系统 DNS

macOS 上，虚拟网卡运行且核心应答 DNS 时（`Status.tun` 的 `dns_mode` 不是 `disabled` 且有 DNS 地址），helperd 在 SCDynamicStore 中写入一个不属于任何网络服务的默认 resolver，指向 `Status.tun.dns_address`。

- 每代核心写入一次，停止钩子中删除；成功后才记录。写入与删除的失败分别作为[事件](lifecycle.md#事件记录)上报，在下一次状态变化时与每 5 s 重试，直到成功或不再需要。键为 session key，helperd 进程结束时由 configd 删除。
- 不另行刷新系统解析缓存：写入和删除后，mDNSResponder 自行丢弃缓存中的答案。
- 物理网络服务的 DNS 不变；核心的 `local` DNS 服务器仍读取网络下发的 DNS。

## Windows

GUI 在用户会话中写入当前用户的连接设置（HKCU），不需要提权；helperd 以 LocalSystem 运行，不写用户的系统代理。journal 位于 GUI 数据目录。

- 本地对账以 GUI 的系统代理开关为请求，以 helperd 的 `Status` 为核心状态。未连接 Helper 时按 `Stopped` 处理：会话结束时 helperd 已停止核心。
- GUI 启动时先按 journal 恢复。
- GUI 已连接 Helper 时退出：`StopCore` 成功后恢复，再退出；本次连接中，已停止的核心不再接管。恢复失败时不退出，本地对账照常进行，再次退出时重试。
- 卸载 Helper 不另做处理：服务停止使连接断开，按 `Stopped` 恢复。
- GUI 崩溃或被系统结束：不恢复。会话随之结束，核心停止，代理指向已关闭的端口，直到下次 GUI 启动时恢复。
