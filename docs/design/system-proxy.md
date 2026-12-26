# 系统代理与系统 DNS

系统代理在 macOS 上由 helperd 写入（SCPreferences），在 Windows 上由 GUI 写入当前用户的 WinINet 设置。两个平台共用 `lifecycle` 中的写入与清除规则；平台只提供读写与写入内容（macOS `proxy`，Windows `wininet`）。系统 DNS 只在 macOS 上由 helperd 写入。核心不写系统代理和系统 DNS（[runtime-config.md](runtime-config.md)）。

## 写入与清除

- 范围：每个网络服务（macOS：当前网络位置中启用的物理接口服务；Windows：局域网默认连接与 RAS 连接）。
- 写入：代理指向 `127.0.0.1:<Status.overrides.proxy_port>`（helperd 注入的入站），关闭 PAC 与自动发现，绕过列表写为本应用的列表，不保留原有条目。macOS 设置 HTTP、HTTPS、SOCKS 三组，排除 APNs 时绕过列表含 `push.apple.com`；Windows 写入单个代理服务器。
- 清除：macOS 关闭 HTTP、HTTPS、SOCKS 三组；Windows 将连接设为直连。不还原写入前的设置。
- 不论当前由谁设置，写入与清除都直接覆盖。

## 轮次

核心 `Running` 且系统代理请求为开时开始一轮，以（核心代号、请求次数）区分：打开开关、换配置、核心重启各开始新的一轮。每轮写入一次，不检查系统代理此后是否被其他程序修改。开始写入即算写入过，写入失败也算。清除结束本轮；清除成功后不再算写入过，清除失败时仍算。

系统代理请求：macOS 为 `StartRequest.system_proxy` 与 `SetSystemProxy`，Windows 为 GUI 的系统代理开关。

## 触发

只在核心状态或系统代理请求变化时执行，不轮询：

| 条件 | 动作 |
|---|---|
| 系统代理请求为关（优先于核心状态），或核心 `Stopping`、`Stopped`、`Failed` | 写入过时清除 |
| 请求为开，核心 `Replacing`、`CheckingConfig`、`Starting` | 保持现状：换配置期间不清除 |
| 核心 `Running`，本轮尚未写入 | 写入 |

- 系统接口返回成功即为成功，不回读。运行中新出现的服务在下一轮写入。
- 写入或清除失败后不自动重试。清除失败后，下一次停止核心（macOS 停止钩子）或 Windows GUI 的停止、退出再次清除。
- 已停止的代迟到的 `Running` 不写入。

## 端口记录与遗留清理

每轮读取系统设置成功后、写入前把端口存入端口记录，存不下时不改写系统设置，作为写入失败上报；清除成功后删除。端口记录用于清理清除失败或断电、崩溃、强制结束后遗留的系统代理：

- 时机：macOS helperd 启动、macOS 卸载（`clear-system-proxy`）、Windows GUI 启动。
- 端口记录存在时，把仍指向 `127.0.0.1:<记录的端口>` 的代理关闭，指向别处的不动；成功后删除端口记录。
- 清除失败时端口记录保留，下次遗留清理时再执行，失败作为遗留清理失败上报。
- 端口记录无法读取时不改写系统设置；清除成功后端口记录删除失败不影响清除的结果。两者只记入日志；卸载时端口记录无法读取视为清理失败。

helperd 被强制结束且不再启动时，系统代理保持写入值，直到下次 helperd 启动时清理。

## 状态上报

`SystemProxyState` 为写入者的实时状态：本轮写入的服务，以及写入失败、清除失败、遗留清理失败的原始错误。macOS 经 `WatchSystemProxy` 提供，Windows 由 GUI 本地提供。`SystemDnsState` 为默认 resolver 的写入失败与删除失败，经 `WatchSystemDns` 提供，只在 macOS 上有。

- 写入失败：下一次写入成功或本轮结束时消失。
- 清除失败：下一次清除成功或开始新的一轮时消失。
- 遗留清理失败：不属于任何一轮，与开关无关。用户关闭提示（macOS 为 `DismissLeftoverProxyError`），或下一次写入、清除成功时消失；没有写入过时的清除不影响它。关闭提示不改动端口记录，下次启动时仍会清理。

GUI 的展示见 [ui.md](ui.md#结果与异常)。

## 系统 DNS

macOS 上，虚拟网卡运行且核心应答 DNS 时（`Status.tun` 的 `dns_mode` 不是 `disabled` 且有 DNS 地址），helperd 在 SCDynamicStore 中写入一个不属于任何网络服务的默认 resolver，指向 `Status.tun.dns_address`。

- 每代核心写入一次，停止钩子中删除；成功后才记录。写入或删除失败时，在核心状态下一次变化时重试，直到成功或不再需要。键为 session key，helperd 进程结束时由 configd 删除。
- 不另行刷新系统解析缓存：写入和删除后，mDNSResponder 自行丢弃缓存中的答案。
- 物理网络服务的 DNS 不变；核心的 `local` DNS 服务器仍读取网络下发的 DNS。

## Windows

GUI 在用户会话中写入当前用户的连接设置（HKCU），不需要提权；helperd 以 LocalSystem 运行，不写用户的系统代理。端口记录位于 GUI 数据目录。

- 以 GUI 的系统代理开关为请求，以 helperd 的 `Status` 为核心状态。未连接 Helper 时按 `Stopped` 处理：会话结束时 helperd 已停止核心。
- GUI 启动时先做遗留清理。
- GUI 已连接 Helper 时退出：`StopCore` 成功后清除，再退出；本次连接中，已停止的核心不再写入。清除失败时不退出，再次退出时重试。
- 卸载 Helper 不另做处理：服务停止使连接断开，按 `Stopped` 清除。
- GUI 崩溃或被系统结束：不清除。会话随之结束，核心停止，代理指向已关闭的端口，直到下次 GUI 启动时清理。
