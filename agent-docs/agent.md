# MonoBox Agent 指南

MonoBox 是 sing-box 桌面客户端。Agent 服务通过 HTTP 提供核心的运行状态、流量、策略组、连接、日志与 DNS 查询历史，用户的配置与 MonoBox 的设置，以及随 MonoBox 分发的 sing-box 配置文档与 JSON Schema，并可以校验配置、诊断网络、经核心查询 DNS 与测速；用户允许完全控制时，还可以修改配置、更新远程配置、切换配置、修改自动运行与覆写、启动与停止核心、切换节点与模式、更新 Provider、断开连接、清空运行日志与 DNS 缓存，以及创建备份。

接手任务时先读取 `GET /snapshot`，了解当前运行情况。

## 访问

- Base URL 形如 `http://127.0.0.1:18421/api/v1`，由用户提供。本文中的路径都相对于 Base URL。
- 每个请求都携带访问密钥：`Authorization: Bearer <访问密钥>`。
- 读取使用 `GET`，校验使用 `POST /config/check`，诊断与测速见[诊断](#诊断)与[测速](#测速)，修改使用[修改配置](#修改配置)、[修改设置](#修改设置)、[控制核心](#控制核心)、[控制运行中的核心](#控制运行中的核心)与[备份](#备份)中的接口。
- 服务由用户在 MonoBox 中开启，MonoBox 退出或重启后关闭。核心未运行时服务同样可用，但[运行数据](#运行数据)的部分接口和[核心使用的配置](#核心使用的配置)返回 `503`。

```bash
curl -H "Authorization: Bearer $KEY" "$BASE/info"
```

返回 `401` 表示密钥缺失、错误或已被重置，需要向用户索取新的访问信息。访问密钥是凭据，不写入文件、日志或对外发送的内容。

## 权限

`GET /capabilities` 返回用户选择的访问权限和当前版本支持的能力：

```json
{ "access": "read_only", "capabilities": ["info", "docs", "schema", "status", "profiles", "…"] }
```

`access` 为 `read_only`（只读）或 `full`（完全控制）。读取、校验、诊断与测速在两种权限下都可以调用，行为相同；修改与控制接口在只读权限下返回 `403`，需要用户在 MonoBox 的 Agent 服务中改为完全控制。用户改变权限后，后续请求立即按新的权限处理，已开始的修改会执行完。

当前版本不能恢复备份。设置中只有自动运行、覆写，以及系统代理与虚拟网卡两个开关可以修改。

返回的数据保持原样，不做脱敏。配置包含节点凭据与订阅地址，错误文本与日志可能包含完整的订阅地址，连接记录与 DNS 查询历史包含访问过的域名与本机进程路径。这些内容只用于完成用户的任务。

## 接口

| 路径 | 内容 |
|---|---|
| `/info` | MonoBox 版本、随包核心版本、操作系统、架构 |
| `/capabilities` | 访问权限与支持的能力 |
| `/agent.md` | 本指南 |
| `/docs` | 文档目录 |
| `/docs/search` | 搜索文档 |
| `/docs/{path}` | 一份文档的 Markdown 原文 |
| `/schema.json` | sing-box 配置的完整 JSON Schema |
| `/snapshot` | 当前运行情况的摘要 |
| `/status` | Helper 与核心的状态 |
| `/traffic` | 实时速率、累计流量、连接数、内存占用 |
| `/outbounds` | 全部出站及延迟 |
| `/groups`、`/groups/{tag}` | 策略组、当前选择、成员及延迟 |
| `/mode` | 当前与可选的 Clash 模式 |
| `/providers`、`/providers/{tag}` | Provider 的更新状态与订阅用量；详情包含节点 |
| `/connections`、`/connections/{id}` | 连接 |
| `/logs` | 核心运行日志 |
| `/logs/startup` | 核心启动日志 |
| `/dns/queries` | 核心的 DNS 查询历史 |
| `/profiles`、`/profiles/{id}` | 用户的配置列表，选中与正在运行的配置 |
| `/profiles/{id}/content` | 配置原文 |
| `/config/source` | 核心启动时使用的配置原文 |
| `/config/runtime` | 核心实际运行的配置 |
| `/settings` | 系统代理与虚拟网卡开关、覆写 |
| `/system-proxy` | 系统代理的应用状态 |

以下接口用于校验、诊断与测速，只读权限即可调用：

| 接口 | 作用 |
|---|---|
| `POST /config/check` | 校验配置 |
| `POST /diagnostics/network` | 诊断本机网络 |
| `POST /diagnostics/dns` | 经当前核心查询 DNS |
| `POST /outbounds/{tag}/test` | 对一个节点或策略组测速 |
| `POST /groups/actions/test` | 对全部策略组测速 |
| `POST /providers/{tag}/test` | 对 Provider 的全部节点测速 |

以下接口需要完全控制权限：

| 接口 | 作用 |
|---|---|
| `POST /profiles` | 创建本地或远程配置 |
| `PATCH /profiles/{id}` | 修改配置名称、远程配置的地址与自动更新 |
| `POST /profiles/{id}/update` | 更新远程配置 |
| `PUT /profiles/{id}/content` | 保存本地配置的原文 |
| `POST /profiles/{id}/duplicate` | 复制为本地配置 |
| `POST /profiles/{id}/select` | 切换到该配置 |
| `DELETE /profiles/{id}` | 删除配置 |
| `PATCH /settings` | 修改自动运行与覆写 |
| `PUT /core/switches` | 设置系统代理与虚拟网卡开关，启动或停止核心 |
| `POST /core/restart` | 重新启动核心 |
| `PUT /groups/{tag}/selection` | 切换策略组的节点 |
| `PUT /mode` | 切换 Clash 模式 |
| `POST /providers/{tag}/update` | 更新 Provider |
| `DELETE /connections/{id}` | 断开一个连接 |
| `POST /connections/actions/close-all` | 断开全部连接 |
| `POST /logs/actions/clear` | 清空核心运行日志 |
| `DELETE /dns/cache` | 清除核心的 DNS 缓存 |
| `POST /backups` | 创建备份 |

`/info` 的 `bundled_core_version` 是 MonoBox 随包核心的版本，文档与 Schema 对应这个版本。值为 `null` 表示尚未读取到。

## 运行数据

- 单位写在字段名中：`_ms` 为毫秒，时间点是 Unix 时间戳；`_bytes` 为字节；`_bytes_per_second` 为字节每秒。
- `null` 表示没有这项数据或当前无法取得。
- 路径中的 `tag` 需要做 URL 编码，`/` 编码为 `%2F`。
- `/status` 与 `/snapshot` 始终可用。其余接口在 Helper 未连接、核心未运行或核心尚未上报数据时返回 `503`，原因见 `message`；返回 `200` 与空列表表示确实没有内容。核心刚启动时的 `503` 可稍后重试。
- 除 [DNS 查询历史](#dns-查询历史)外，数据都属于当前这次启动的核心。`invocation_id` 标识一次启动，重启核心或切换配置后改变。

### 摘要

`GET /snapshot` 的 `helper` 与 `core` 同 [`/status`](#状态)（`last_exit` 不含 `output`），另有：

```json
{
  "monobox_version": "1.0.0",
  "system_proxy": { "applied": ["Wi-Fi"] },
  "problems": [{ "kind": "system_proxy_overwritten", "operation": null, "since_ms": 1766500000000, "services": ["Wi-Fi"], "detail": "" }],
  "traffic": { "upload_bytes_per_second": 1200, "download_bytes_per_second": 56000, "upload_total_bytes": 90000, "download_total_bytes": 4100000, "active_connections": 12, "memory_bytes": 52000000 },
  "mode": { "current": "Rule", "available": ["Rule", "Global"] },
  "groups": [{ "tag": "Proxy", "type": "selector", "selected": "HK 01", "delay_ms": 82 }],
  "providers": [{ "tag": "sub", "updated_at_ms": 1766500000000, "updating": false, "error": null, "node_count": 120 }],
  "recent_errors": [{ "seq": 4294967409, "time_ms": 1766500000000, "elapsed_seconds": 12, "level": "error", "text": "…" }]
}
```

- `system_proxy.applied`：系统代理当前指向 MonoBox 的网络服务，空列表表示没有。
- `problems`：正在发生的系统设置问题。`kind` 为 `system_proxy_overwritten`（被其他程序修改）、`system_proxy_failed`、`system_dns_failed`；后两者的 `operation` 为 `apply` 或 `clear`。
- `recent_errors`：最近 5 条错误日志，核心 API 尚未连接时取自启动日志。
- 核心不可用时 `traffic`、`mode`、`groups`、`providers` 为 `null`。错误与日志文本超过 500 字时截断并以 `…` 结尾，全文见对应接口。

### 状态

```json
{
  "helper": { "state": "connected", "error": null },
  "core": {
    "state": "running",
    "version": "1.15.0",
    "pid": 4312,
    "invocation_id": 7,
    "profile_id": "6f1c…",
    "started_at_ms": 1766500000000,
    "uptime_ms": 360000,
    "listen": { "proxy": { "port": 7890, "allow_lan": false }, "api": { "port": 9090, "allow_lan": false } },
    "tun": { "address": ["172.19.0.1/30"], "dns_mode": "hijack", "dns_address": ["172.19.0.2"] },
    "failure": null,
    "last_exit": null
  }
}
```

- `helper.state`：`connected`、`connecting`、`not_installed`、`unreachable`、`version_mismatch`。未连接时核心状态未知，`core` 为 `null`。
- `core.state`：`stopped`、`checking_config`、`starting`、`running`、`replacing`、`stopping`、`failed`。
- `listen`：MonoBox 添加的代理入站与核心 API。配置中自带的其他入站不在其中。
- `tun`：未启用时为 `null`。
- `failure`：只在 `failed` 时有值，包含 `reason`、`message` 与 `unavailable_ports`。`reason` 为 `config_invalid`、`config_check_failed`、`start_failed`、`exited_unexpectedly`、`port_unavailable`。
- `last_exit`：失败时核心进程的退出码、信号与最后的输出。

### 出站、策略组与 Provider

```bash
curl -H "Authorization: Bearer $KEY" "$BASE/groups/Proxy"
```

```json
{ "tag": "Proxy", "type": "selector", "selectable": true, "selected": "HK 01", "delay_ms": 82, "members": [{ "tag": "HK 01", "type": "vless", "delay_ms": 82 }] }
```

- `/outbounds` 返回 `{ "outbounds": [...] }`，包含策略组、Provider 的节点与 endpoint，每项的字段同 `members`。
- `/groups` 返回 `{ "groups": [...] }`，每项同上。成员是策略组时，延迟取它当前选择的节点。`delay_ms` 为 `null` 表示没有测速结果或正在测速。
- `/mode` 返回 `{ "current": "Rule", "available": ["Rule", "Global"] }`。没有可切换的模式时为 `null` 与空列表。
- `/providers` 每项在摘要的字段之外有 `subscription`：`upload_bytes`、`download_bytes`、`quota_bytes`、`expires_at_ms`，订阅未提供用量时为 `null`。`/providers/{tag}` 另有 `nodes`，字段同 `members`。

### 连接

```bash
curl -H "Authorization: Bearer $KEY" "$BASE/connections?process=safari&domain=example.com&state=all"
```

| 参数 | 匹配 |
|---|---|
| `domain` | 域名；连接没有域名时匹配目标主机 |
| `process` | 进程路径或包名 |
| `inbound` | 入站的标签或类型 |
| `outbound` | 出站的标签、类型，或出站链中的任一标签 |
| `destination` | 目标地址，形如 `93.184.216.34:443` |
| `network` | `tcp`、`udp` 或 `icmp` |
| `state` | `active`（默认）、`closed`、`all` |
| `limit` | 返回的最大条数，默认 50 |

前五项不区分大小写，包含即匹配。给出多个参数时返回全部满足的连接。

```json
{ "total": 132, "connections": [{ "id": "…", "created_at_ms": 1766500000000, "closed_at_ms": null, "network": "tcp", "source": "127.0.0.1:52341", "destination": "93.184.216.34:443", "domain": "example.com", "rule": "…", "outbound": "HK 01", "chain": ["Proxy", "HK 01"], "…": "…" }] }
```

`total` 是匹配总数，结果从新到旧排列。`/connections/{id}` 返回其中一条，字段相同。`rule` 为空表示没有命中规则，使用默认出站。已关闭的连接最多保留 1000 条。

### 日志

```bash
curl -H "Authorization: Bearer $KEY" "$BASE/logs?level=warn&keyword=dns"
curl -H "Authorization: Bearer $KEY" "$BASE/logs?after=4294967420"
```

| 参数 | 含义 |
|---|---|
| `level` | 最低级别：`trace`、`debug`、`info`、`warn`、`error`、`fatal` |
| `keyword` | 关键词，不区分大小写；以空格分隔的多个词需全部出现 |
| `limit` | 返回的最大条数，默认 100 |
| `after` | 只返回序号大于它的日志 |

```json
{ "invocation_id": 7, "total": 12, "next_after": 4294967420, "missed": false, "lines": [{ "seq": 4294967409, "time_ms": 1766500000000, "elapsed_seconds": 12, "level": "warn", "text": "…" }] }
```

- `total` 是匹配总数，`lines` 从旧到新排列。省略 `after` 时返回最新的一批，给出 `after` 时从它之后最早的一批开始。
- 继续读取时，以上一次的 `next_after` 作为 `after`，其他条件保持不变。`next_after` 为 `null` 时省略 `after`。
- `missed` 为 `true` 表示 `after` 之后有日志已被清理，无法取得。
- `elapsed_seconds` 是距核心启动的秒数。核心启动失败后没有启动时刻，`time_ms` 为 `null`。
- MonoBox 重启后 `/logs` 的序号重新开始，`after` 超出现有序号时返回 `400`，此时省略 `after` 重新读取。
- `/logs` 保留最近 3000 条，核心停止后清空。
- `/logs/startup` 保留核心进程从创建到启动完成输出的最近 1000 行，序号在每次启动时从 0 开始，`invocation_id` 改变后省略 `after` 重新读取。
- 失败原因为 `start_failed` 或 `exited_unexpectedly` 时，`/logs/startup` 仍可读取。`config_invalid`、`config_check_failed`、`port_unavailable` 时没有创建核心进程，`/logs/startup` 返回 `503`，错误信息见 `/status` 的 `failure`。
- 日志文本开头方括号中的连接编号与 `/connections` 的 `id` 不是同一编号。

### DNS 查询历史

核心处理过的 DNS 查询，用于回查应用实际发起的请求：

```bash
curl -H "Authorization: Bearer $KEY" "$BASE/dns/queries?search=example.com&status=error"
```

| 参数 | 匹配 |
|---|---|
| `search` | 域名、来源、进程、目标或应答，不区分大小写，包含即匹配 |
| `query_type` | 记录类型，如 `AAAA`，每次一种 |
| `status` | 处理状态：`upstream`（上游应答）、`cached`、`optimistic`（过期缓存，后台刷新）、`fakeip`、`rejected`（规则拒绝）、`predefined`、`strategy`（解析策略排除）、`local`（核心直接应答）、`error` |
| `method` | `exchange`（收到的查询）、`lookup`（核心内部解析）、`background`（后台刷新） |
| `server`、`inbound` | DNS 服务器或入站的标签，区分大小写，完全一致才匹配；`server` 匹配实际查询过的上游 |
| `since_ms`、`until_ms` | 查询开始的时间范围，包含两端 |
| `before` | 只返回 `id` 小于它的记录 |
| `limit` | 返回的最大条数，`1`–`200`，默认 50 |

```json
{
  "invocation_id": 7,
  "storage": "persistent",
  "next_before": 4152,
  "entries": [{
    "id": 4201, "time_ms": 1766500000000, "duration_ms": 12.482, "method": "exchange",
    "domain": "www.example.com", "query_type": "A",
    "status": "upstream", "cached": false, "optimistic": false, "rejected": false,
    "rcode": "NXDOMAIN", "answers": [{ "type": "CNAME", "value": "gone.example.com." }], "ttl_seconds": 57, "error": null,
    "rules": [{ "index": 3, "rule": "domain_suffix=example.com", "action": "route(remote)", "action_type": "route" }],
    "upstreams": [{ "server": "remote", "type": "https", "address": "https://dns.google/dns-query", "detour": "Proxy", "query_type": "A", "duration_ms": 11.902, "rcode": "NXDOMAIN", "answers": [{ "type": "CNAME", "value": "gone.example.com." }], "error": null, "rejected": false }],
    "process": "/Applications/Safari.app/Contents/MacOS/Safari", "source": "172.19.0.1:52194", "user": null, "inbound": "tun-in", "inbound_type": "tun", "outbound": null, "destination": null
  }]
}
```

- `storage`：`disabled` 表示日志未启用，`entries` 为空；`memory` 只有当前核心内存中仍保留的记录；`persistent` 还包括已写入磁盘的记录，它们可以来自之前的启动，也可以来自其他配置，不能都归到当前配置。
- 记录从新到旧排列。读取更早的一页时，以 `next_before` 作为 `before`，其他条件保持不变；`null` 表示没有更早的记录。`id` 不保证连续，不能用来推算数量或位置。
- `invocation_id` 改变后省略 `before` 重新读取：记录可能重新编号。
- `rcode` 是最终的响应码，可以与 `answers` 同时存在；`upstreams` 是每次上游交换各自的结果。`rejected` 表示有上游应答被规则的地址条件拒绝，与 `status` 为 `rejected` 不同。
- `ttl_seconds` 为 `null` 表示没有应答或核心没有提供，例如 `method` 为 `lookup` 的记录。
- `detour` 是 DNS 服务器配置的出站，不一定是最终使用的节点。

日志由用户决定是否启用。未启用时先用 [`POST /diagnostics/dns`](#dns-查询)排查解析；需要捕获应用实际的请求时，向用户说明需要启用 `dns_query_log`（见[修改设置](#修改设置)）并重现问题。`memory` 不必改为 `persistent`。

## 诊断

### 网络诊断

`POST /diagnostics/network` 检查运行 MonoBox 的电脑的网络，没有请求体。核心停止、启动失败或 Helper 未连接时同样可用。四项检查依次执行，网络异常时约需 20 秒，客户端的超时不应少于 30 秒。

```json
{
  "uplink": { "interface": "Wi-Fi (en0)", "ipv4": "192.168.1.23", "ipv6": null, "gateway": "192.168.1.1", "dns": ["192.168.1.1"] },
  "system_dns": ["172.19.0.2"],
  "checks": {
    "gateway": { "status": "ok", "delay_ms": 0.643 },
    "dns": { "status": "ok", "delay_ms": 12.4 },
    "direct": { "status": "sign_in_required", "delay_ms": null },
    "proxy": { "status": "core_not_running", "delay_ms": null }
  }
}
```

- `uplink`：物理网卡，没有可用的物理网络时为 `null`。`system_dns` 是系统当前使用的 DNS，虚拟网卡开启时可以与 `uplink.dns` 不同。
- `gateway` 测网关；`dns` 用系统 DNS 解析；`direct` 从物理网卡直接访问，不经过虚拟网卡与系统代理；`proxy` 经过本地代理访问。
- `status`：`ok`、`timeout`、`failed`、`sign_in_required`（网络要求登录）、`no_network`、`not_applicable`、`core_not_running`（核心已停止或启动失败）、`unavailable`（无法取得核心状态，或核心正在切换状态）。后两种没有检测代理，`unavailable` 不表示核心已停止。网关可能不响应探测，仅 `gateway` 为 `timeout` 不代表网络异常。

### DNS 查询

`POST /diagnostics/dns` 经当前核心的 DNS 规则、缓存与上游查询一种记录，日志未启用时同样可用：

```bash
curl -H "Authorization: Bearer $KEY" -H "Content-Type: application/json" -d '{ "domain": "example.com", "query_type": "A" }' "$BASE/diagnostics/dns"
```

- `query_type` 默认为 `A`，每次一种。不能指定服务器，也不会改用系统 DNS。
- 返回一条记录，字段同 [DNS 查询历史](#dns-查询历史)。日志启用时核心同时记录这次查询，`id` 与历史相同；未启用时 `id` 为 `null`。
- 异常响应码、规则拒绝、空应答与上游超时都返回 `200`，结果见 `status`、`rcode`、`error` 与 `upstreams`。
- 查询没有应用的进程、来源与入站，依赖这些条件的规则可能不会命中，结果可能与应用的请求不同。
- 耗时取决于核心配置的 DNS 超时与尝试的上游数量。

## 配置

### 配置如何生效

核心运行的不是用户配置的原文，而是在原文上应用 MonoBox 覆写后得到的运行配置。同一时刻存在三份内容：

| 内容 | 含义 | 接口 |
|---|---|---|
| 用户配置 | 磁盘上保存的原文。可以有多份，其中一份被选中，核心启动时使用选中的那份 | `/profiles/{id}/content` |
| 启动原文 | 当前核心启动时读到的用户配置原文 | `/config/source` |
| 运行配置 | 启动原文加上启动时的覆写，核心实际使用 | `/config/runtime` |

覆写属于 MonoBox 的设置，当前值见 [`/settings`](#设置)。它们优先于用户配置，只作用于运行配置，不修改用户配置：

| 位置 | 处理 |
|---|---|
| 第一个 `type` 为 `api` 的 `services` 项 | 监听地址、端口、`secret`、`access_control_allow_origin`、`access_control_allow_private_network` 以覆写为准，删除 `tls`；没有 `api` 服务时追加一个。`web_dashboard` 开启时启用 `dashboard`，关闭时保留原样。其余 `api` 服务不变 |
| `inbounds` | 追加一个 `mixed` 入站供系统代理使用，监听 `overrides.proxy_port`；其余入站删除 `set_system_proxy` |
| `tun` 入站，虚拟网卡关闭时 | 全部删除 |
| `tun` 入站，虚拟网卡开启时 | 保留第一个，没有则追加一个。`auto_route` 为 `true`；`address`、`strict_route` 以覆写为准；`dns_mode` 在覆写有值时以覆写为准；`route_exclude_address` 追加覆写的网段；删除 `interface_name`、`dns_address` |
| `route.auto_detect_interface` | 虚拟网卡开启且没有设置 `default_interface` 时为 `true` |
| `experimental.dns_query_log` | 整体替换为覆写，配置中的值（包括 `path`）不生效；磁盘记录固定存放在核心工作目录的 `dns_query_log`。`experimental` 的其余字段不变 |
| `log.output`、`log.timestamp` | 删除 |

核心运行时，修改选中的配置、切换配置、修改覆写或切换虚拟网卡，核心会以新的配置重新启动，`invocation_id` 随之改变。绕过 MonoBox 直接修改磁盘文件不会触发重启。

### 修改为什么没有生效

依次确认：

1. `/profiles` 的 `selected` 是不是修改的那份配置。
2. 核心是否在运行，`running` 是否与 `selected` 相同。核心失败时原因见 `/status` 的 `failure`。
3. `/profiles/{id}/content` 与 `/config/source` 的 `content` 是否相同。不同表示核心启动之后配置又有改动，尚未应用。
4. 相关字段在 `/config/source` 与 `/config/runtime` 中是否相同。先确认两次响应的 `invocation_id` 和 `profile_id` 都一致，不一致表示读取期间核心重新启动过，需要重新读取两者。不同表示被覆写，需要[修改设置](#修改设置)，而不是修改配置。运行配置不保留注释与格式，应按 JSON 内容比较，不逐行比较文本。
5. 以上都一致时，配置已经生效，对照配置文档与 `/logs` 检查配置本身。

### 配置列表与原文

`GET /profiles`：

```json
{
  "selected": "6f1c…",
  "running": "6f1c…",
  "profiles": [{
    "id": "6f1c…",
    "name": "机场",
    "type": "remote",
    "size_bytes": 20480,
    "modified_at_ms": 1766500000000,
    "remote": {
      "url": "https://example.com/sub?token=…",
      "auto_update": true,
      "interval_minutes": 60,
      "updated_at_ms": 1766500000000,
      "subscription": { "upload_bytes": 1, "download_bytes": 2, "quota_bytes": 3, "expires_at_ms": null },
      "updating": false,
      "error": null,
      "failed_at_ms": null
    }
  }]
}
```

- `running` 是核心正在运行的配置，核心未运行或 Helper 未连接时为 `null`。
- `type`：`builtin`（MonoBox 内置，只读）、`local`、`remote`（内容来自 `remote.url`，更新时整份替换）。只有 `remote` 类型有 `remote`，字段见[远程配置](#远程配置)。
- `size_bytes` 与 `modified_at_ms` 是 MonoBox 最近一次读取列表时的文件信息，内容以 `/profiles/{id}/content` 为准。
- `/profiles/{id}` 返回其中一项。

`GET /profiles/{id}/content` 以 `text/plain` 返回原文，保留注释与格式。

### 核心使用的配置

`GET /config/source`：

```json
{ "invocation_id": 7, "profile_id": "6f1c…", "content": "{\n  // …\n}" }
```

`GET /config/runtime`：

```json
{ "invocation_id": 7, "profile_id": "6f1c…", "config": { "inbounds": ["…"], "services": ["…"] } }
```

- 各自属于 `invocation_id` 标识的那次启动，核心未运行时返回 `503`。
- `/config/runtime` 省略了第一个 `api` 服务的 `secret`：核心使用的是 MonoBox 写入的密钥，不是用户配置中的值。其余 `secret` 字段保持原样。

### 校验

`POST /config/check` 以配置原文作为请求体，返回校验结果：

```bash
curl -H "Authorization: Bearer $KEY" --data-binary @config.json "$BASE/config/check?target=both"
```

| 参数 | 含义 |
|---|---|
| `target` | `source` 校验提交的原文，`runtime` 校验应用当前覆写后的配置，`both`（默认）两者都校验 |
| `tun` | `true` 或 `false`，应用覆写时虚拟网卡是否开启；省略时取当前开关 |

```json
{
  "tun": false,
  "source": { "valid": true, "error": null },
  "runtime": { "valid": false, "error": "the proxy port 7890 is already used in the configuration" }
}
```

- `source` 失败而 `runtime` 通过，表示问题所在的字段会被覆写；MonoBox 保存配置时要求 `source` 通过。`source` 通过而 `runtime` 失败，表示应用覆写后的配置未通过检查，原因可能是配置与覆写冲突，也可能是覆写的参数本身有问题（例如虚拟网卡的地址），具体见 `error`。
- `runtime` 使用当前的覆写，配置自身的监听端口与代理端口或 API 端口相同时不通过。不检查端口是否被其他程序占用。
- 校验通过不保证核心能够启动。校验只检查配置能否加载，不监听端口、不创建虚拟网卡、不下载远程资源；实际启动由 Helper 以系统权限在它自己的工作目录中进行，端口占用、文件权限、相对路径与网络都可能不同。部分已废弃的写法也只在启动时报错。启动失败的原因见 `/status` 的 `failure` 与 `/logs/startup`。
- 核心启动失败后 MonoBox 会关闭系统代理与虚拟网卡两个开关。排查虚拟网卡开启时的失败，使用 `tun=true`；开关关闭时，省略 `tun` 的 `runtime` 校验不包含虚拟网卡入站。
- 内容无效时状态码仍为 `200`，结果见 `valid`。随包核心不可用返回 `503`，核心无法执行返回 `500`，此时没有校验结论。内容上限 16 MiB，超出返回 `413`。
- 使用 `--data-binary` 提交，`-d` 会去掉换行并破坏 `//` 注释。
- 校验使用随包核心，在临时目录中以当前用户的权限执行，不启动核心，不影响正在运行的核心，核心停止或 Helper 未连接时同样可用。配置中以相对路径引用的本地文件（规则集、证书等）在临时目录中不存在，会报告找不到文件；需要引用本地文件时使用绝对路径。

### 修改配置

先阅读[操作规范](#操作规范)。

| 接口 | 请求体 | 成功时返回 |
|---|---|---|
| `POST /profiles` | 可省略，或 `name`、`remote` | `201`，新配置 |
| `PATCH /profiles/{id}` | `name`、`remote`，至少一项 | `200`，修改后的配置，以及 `content_changed` 与 `restart_requested` |
| `POST /profiles/{id}/update` | 无 | `200`，`changed` 与 `restart_requested` |
| `PUT /profiles/{id}/content` | 配置原文 | `200`，`changed` 与 `restart_requested` |
| `POST /profiles/{id}/duplicate` | 无 | `201`，新配置 |
| `POST /profiles/{id}/select` | 无 | `200`，`changed` 与 `restart_requested` |
| `DELETE /profiles/{id}` | 无 | `204` |

返回的配置与 `/profiles/{id}` 的字段相同。JSON 请求体必须是对象，需要 `Content-Type: application/json`，不接受未列出的字段，否则返回 `400`。

- 没有 `remote` 时创建本地配置，使用 MonoBox 的默认模板。`remote` 见[远程配置](#远程配置)。创建后不会自动切换过去。
- 名称重复时自动追加序号，以返回的 `name` 为准。
- 复制得到的总是本地配置，与来源不再关联。
- 内置配置只能读取、复制和切换。远程配置不能保存原文，需要修改时先复制。
- 正在使用的配置不能删除，返回 `409`。删除不可撤销。核心停止时可以删除选中的配置，此后选中的是内置配置。
- 保存要求原文通过 `/config/check` 的 `source` 校验，未通过时返回 `422`；随包核心不可用返回 `503`，核心无法执行返回 `500`。这些情况下原文件不变。注释、格式与换行按提交的内容保存，上限 16 MiB。

```bash
curl -H "Authorization: Bearer $KEY" -X PUT --data-binary @config.json "$BASE/profiles/$ID/content"
```

```json
{ "changed": true, "restart_requested": true }
```

- `changed`：内容或选中的配置是否改变。提交相同的内容、切换到已选中的配置时为 `false`，核心不会重启。`PATCH` 返回的 `content_changed` 只表示配置原文是否改变，名称与自动更新的改动不计入。
- `restart_requested`：MonoBox 是否已请求核心以新的配置启动。只有选中的配置内容改变或切换配置，并且核心正在使用（任一开关开启、Helper 已连接）时为 `true`。它不表示启动成功。

请求返回时核心通常还在启动，按[确认启动结果](#确认启动结果)判断；切换配置时同时确认 `core.profile_id`。

### 远程配置

远程配置的内容由 MonoBox 从 `remote.url` 下载，每次更新整份替换，更新状态在 `/profiles` 的 `remote` 中。它与核心的 Provider 不同：Provider 写在配置里，由核心下载，只提供节点，状态在 `/providers` 中，不受这里的接口影响。

`POST /profiles` 创建远程配置：

```json
{ "name": "机场", "remote": { "url": "https://example.com/sub", "auto_update": true, "interval_minutes": 60 } }
```

- `url` 必填，只支持 `http` 与 `https`。`auto_update` 默认为 `true`，`interval_minutes` 默认为 `60`，最小为 `15`，更小的值按 `15` 处理，`0` 按 `60` 处理。
- 省略 `name` 时使用订阅提供的标题，没有标题时使用 `url` 的主机名。
- 允许重复的 `url`。下载或校验失败时不创建。

`PATCH /profiles/{id}` 的 `remote` 接受相同的字段，至少提供一项，只修改提供的字段：

```json
{ "remote": { "url": "https://example.com/new" } }
```

- `url` 与当前不同时，MonoBox 下载并校验新的内容，成功后所有字段一起生效；失败时全部不变。其他改动不下载，也不重启核心。
- 下载期间 `url` 被其他操作修改时返回 `409`，这次修改不生效。
- 本地与内置配置没有 `remote`，提供时返回 `409`。不能在本地与远程之间转换。
- 开启自动更新后，如果距离上次更新已经超过间隔，MonoBox 会在一分钟内更新，选中的配置内容改变时核心会重启。

`POST /profiles/{id}/update` 立即更新一份，完成下载、校验与保存后返回：

```json
{ "changed": true, "restart_requested": true }
```

- `changed` 只表示配置内容是否改变。更新时间与订阅用量的变化不计入，也不重启核心。
- 出现 `warning` 表示内容已经保存，但更新时间与订阅用量没有保存成功。
- 正在更新时返回 `409`。更新期间配置的 `url` 被修改、配置被删除或开始恢复备份时，更新取消并返回 `409`。
- 失败时原内容不变。

`/profiles` 中 `remote` 的状态：

- `updated_at_ms` 与 `subscription`：最近一次成功更新的时间与用量，订阅未提供用量时 `subscription` 为 `null`。
- `updating`：是否正在更新。
- `error` 与 `failed_at_ms`：最近一次更新失败的原因与时间，没有失败、之后更新成功或 `url` 修改成功时为 `null`。只在 MonoBox 本次运行期间保留。

下载最多 30 秒，之后还要校验，客户端的超时不应少于 60 秒。断开连接不会取消操作：创建远程配置超时后，先读取 `/profiles` 确认，再决定是否重试。

需要下载的操作在随包核心不可用时返回 `503`。

更新选中的配置与切换配置一样可能中断网络，适用[操作规范](#操作规范)。远程配置的原文不能写回，需要保留当前内容时，先复制一份再更新或修改 `url`。

### 操作规范

修改可能中断用户的网络，也可能中断 Agent 自身的网络。

1. 默认先复制，在副本上修改。用户明确要求修改原配置时，按用户的要求修改，并在修改前保留原文。
2. 保存前用 `/config/check` 校验 `source` 与 `runtime`，并对照配置文档确认改动的含义。
3. 切换配置、修改或更新正在使用的配置前，告知用户以下风险与恢复方式，并取得同意。用户已经明确授权时，告知后直接执行，无需重复确认。
   - 已有连接会中断。
   - 新配置启动失败时，原来的核心也已停止，系统代理与虚拟网卡两个开关会被关闭，网络不再经过 MonoBox。
   - 恢复方式：选回原配置（告知其名称），再打开之前使用的开关。修改的是原配置时，先恢复保留的原文。Agent 无法继续操作时，由用户在 MonoBox 中完成。
4. 执行前记录选中配置的 `id`、`/settings` 的 `system_proxy` 与 `tun`，以及 `core.invocation_id`。
5. 执行后读取 `/status` 确认启动结果，再用 `/connections`、`/logs` 或实际访问确认改动生效。
6. 启动失败时读取 `failure` 与 `/logs/startup`，把原因告知用户。切回原配置只会改变选择，`restart_requested` 为 `false`：开关已关闭，再用 [`PUT /core/switches`](#控制核心) 提交记录的开关组合。
7. 需要多个步骤且可能中断 Agent 自身的网络时，按[可能断网的操作](#可能断网的操作)执行。
8. 不再需要的副本，在切换到其他配置之后删除。删除用户原有的配置需要用户明确授权。

用户在 MonoBox 的编辑器中打开着同一份配置时，后保存的一方会覆盖先保存的一方。

### 备份

`POST /backups` 把备份保存到用户的下载目录，两个字段都必须提供，至少一个为 `true`：

```bash
curl -H "Authorization: Bearer $KEY" -H "Content-Type: application/json" -d '{ "settings": true, "profiles": true }' "$BASE/backups"
```

```json
{ "path": "/Users/me/Downloads/MonoBox-2026-01-01-120000.zip", "size_bytes": 20480, "settings": true, "profiles": true }
```

- `settings`：应用选项。`profiles`：全部本地与远程配置，不含内置配置。
- 不会覆盖已有文件。`path` 是运行 MonoBox 的电脑上的路径。
- 备份以明文包含配置与设置中的凭据，不要上传或发送。
- 由用户在 MonoBox 中恢复。

### 设置

`GET /settings`：

```json
{
  "system_proxy": true,
  "tun": false,
  "auto_run": false,
  "overrides": {
    "proxy_port": 7890,
    "allow_lan": false,
    "api": { "port": 9090, "allow_lan": false, "allow_origin": [], "allow_private_network": false, "web_dashboard": false, "web_dashboard_url": "" },
    "tun": { "address": ["172.19.0.1/30", "fdfe:dcba:9876::1/126"], "route_exclude_address": [], "exclude_apns": false, "strict_route": true, "dns_mode": null },
    "dns_query_log": { "enabled": true, "memory_only": true, "memory_size": 1000, "retention_hours": 24, "max_size_mib": 64, "flush_interval_seconds": 30 }
  }
}
```

- `system_proxy`、`tun`：用户的开关。任一开启时 MonoBox 运行核心，都关闭时停止。
- `auto_run`：MonoBox 启动时恢复上次的开关。
- `overrides`：当前保存的覆写，`allow_lan` 为 `true` 时监听 `0.0.0.0`。`exclude_apns` 为 `true` 时另外排除 `17.0.0.0/8`。`dns_mode` 为 `null` 表示使用配置中的值。正在运行的核心使用启动时的覆写，实际值见 `/config/runtime`。

`GET /system-proxy`：

```json
{ "enabled": true, "state": "applied", "applied": ["Wi-Fi"], "problems": [] }
```

- `state`：`off`（开关关闭）、`applied`（已指向 MonoBox）、`waiting`（开关开启但尚未应用）。
- `applied` 是系统代理当前指向 MonoBox 的网络服务，状态未知时为 `null`。
- `problems` 的字段同[摘要](#摘要)，只包含系统代理的问题，文本不截断。

### 修改设置

`PATCH /settings` 的请求体与 `GET /settings` 的结构相同，只包含要修改的字段：

```bash
curl -H "Authorization: Bearer $KEY" -H "Content-Type: application/json" -X PATCH -d '{ "overrides": { "tun": { "route_exclude_address": ["192.168.0.0/16"] } } }' "$BASE/settings"
```

```json
{ "changed": true, "restart_requested": false }
```

- 可以修改 `auto_run` 与 `overrides` 中的全部字段。不接受顶层的 `system_proxy`、`tun`（使用 [`PUT /core/switches`](#控制核心)），以及 `GET /settings` 中没有的字段。
- 未提供的字段保持原值，数组整体替换。任一字段无效时返回 `400`，全部不生效。空对象无效，除 `dns_mode` 外不接受 `null`。
- `changed`：设置是否改变。`restart_requested`：是否已请求核心以新的覆写启动，含义同[修改配置](#修改配置)。

| 字段 | 要求与含义 |
|---|---|
| `proxy_port`、`api.port` | `1`–`65535` |
| `allow_lan` | 本地代理监听 `0.0.0.0`。本地代理没有认证，局域网内的设备都可以使用 |
| `api.allow_lan` | 核心 API 监听 `0.0.0.0`，访问需要密钥。它与 Agent 服务的局域网访问是两项独立的设置 |
| `api.allow_origin` | 允许访问核心 API 的网页来源，每项一个，不能为空或包含逗号。空数组时核心使用 `*`，允许所有来源，不是禁止访问 |
| `api.allow_private_network` | 允许公网网页访问私有网络中的核心 API |
| `api.web_dashboard` | 启用 Web 面板。`false` 不会关闭配置自身启用的面板 |
| `api.web_dashboard_url` | Web 面板的下载地址，`http` 或 `https`，空字符串表示默认地址 |
| `tun.address` | 虚拟网卡的地址，至少一个，IPv4 与 IPv6 各最多一个，格式为 `地址/前缀长度` |
| `tun.route_exclude_address` | 追加到配置中的排除网段，可以为空数组 |
| `tun.exclude_apns` | 排除 `17.0.0.0/8`。两个平台都生效，只在 macOS 的 MonoBox 界面中显示 |
| `tun.strict_route` | 严格路由。在 Windows 上生效，在 macOS 上可以保存但没有作用；只在 Windows 的 MonoBox 界面中显示 |
| `tun.dns_mode` | `disabled`、`native`、`hijack` 覆盖配置中的值；`null` 取消覆写，使用配置中的值 |
| `dns_query_log.enabled` | 核心记录 DNS 查询。`false` 时其余 `dns_query_log` 字段只保存，不生效 |
| `dns_query_log.memory_only` | 记录只保存在内存。`true` 时 `retention_hours`、`max_size_mib`、`flush_interval_seconds` 只保存，不生效 |
| `dns_query_log.memory_size` | 内存中的记录数量，`1`–`100000` |
| `dns_query_log.retention_hours` | 记录的保留时间，单位小时，`1`–`8760` |
| `dns_query_log.max_size_mib` | 存储容量上限，单位 MiB，`1`–`4294967295` |
| `dns_query_log.flush_interval_seconds` | 写入间隔，单位秒，`1`–`4294967295` |

运行限制与 MonoBox 界面相同，按值是否实际改变判断：

- `auto_run` 随时可以修改，不影响核心。
- `core.state` 为 `running` 时，覆写中只能修改本地代理的 `allow_lan`，保存后核心重新启动。
- 核心启动或运行期间，请求中有其他覆写实际改变时返回 `409`，全部不生效。需要先[停止核心](#控制核心)，修改后再启动。
- 核心停止或 Helper 未连接时只保存，下次启动时使用。
- 关闭 DNS 查询日志或改为只保存在内存时，已写入磁盘的记录不会删除。

修改覆写的步骤：

1. 优先用 `POST /backups` 创建只包含应用选项的备份：`{ "settings": true, "profiles": false }`，把 `path` 告知用户。
2. 记录 `/settings` 的原值，包括 `system_proxy` 与 `tun`。
3. 告知用户影响与恢复方式并取得同意，要求同[操作规范](#操作规范)。开启 `allow_lan` 或 `api.allow_lan` 前说明局域网内的访问范围。需要停止核心时，把余下的步骤按[可能断网的操作](#可能断网的操作)写成一个脚本。
4. 修改后读取 `/settings` 确认。
5. 用 `/config/check` 的 `target=runtime` 校验选中配置的原文，它使用已保存的覆写。修改 `tun` 下的字段后必须指定 `tun=true`：核心停止时虚拟网卡开关通常关闭，省略 `tun` 时不会校验虚拟网卡入站。

   ```bash
   curl -H "Authorization: Bearer $KEY" "$BASE/profiles/$ID/content" -o config.json
   curl -H "Authorization: Bearer $KEY" --data-binary @config.json "$BASE/config/check?target=runtime&tun=true"
   ```

6. 校验未通过或效果不符合预期时，按下面的方式写回记录的原值。
7. 核心原先在运行时，用 `PUT /core/switches` 提交记录的开关组合，并[确认启动结果](#确认启动结果)。

恢复方式：

- 用 `PATCH /settings` 只提交本次修改过的字段的原值。不能把 `GET /settings` 的完整响应直接提交：其中的 `system_proxy` 与顶层的 `tun` 不能用此接口修改，整个请求会返回 `400`。
- 核心停止时写回原值即可。核心运行时先停止核心；只恢复本地代理的 `allow_lan` 时不需要。
- 核心启动失败后两个开关会关闭。写回原值后，用 `PUT /core/switches` 提交记录的开关组合。
- 无法写回时，由用户在 MonoBox 中恢复备份。这会还原全部应用选项，并停止核心、重新启动 MonoBox。

## 控制核心

系统代理与虚拟网卡两个开关决定核心是否运行：任一开启时运行，都关闭时停止。核心启动失败或意外退出后，两个开关都会关闭。当前的开关见 [`/settings`](#设置)。

### 设置开关

`PUT /core/switches` 提交两个开关的完整目标，两个字段都必须提供：

```bash
curl -H "Authorization: Bearer $KEY" -H "Content-Type: application/json" -X PUT -d '{ "system_proxy": true, "tun": false }' "$BASE/core/switches"
```

```json
{ "action": "start" }
```

| `action` | 执行的操作 |
|---|---|
| `none` | 与当前的开关相同，没有执行操作 |
| `start` | 以选中的配置与当前的覆写启动核心 |
| `restart` | 虚拟网卡开关改变，重新启动核心 |
| `system_proxy` | 虚拟网卡保持开启，只改变系统代理，核心不重新启动 |
| `stop` | 停止核心。核心处于 `failed` 时清除失败，状态变为 `stopped` |

- 一次请求最多执行一项操作。核心启动期间也可以提交，进行中的启动随之结束；只改变系统代理时不影响启动。
- `system_proxy` 只表示请求已受理。系统代理是否已写入，以 [`/system-proxy`](#设置) 的 `state` 与 `problems` 为准。

没有成功时，读取 `/settings` 与 `/status` 确认实际状态：

- `409`：正在恢复备份，没有执行操作；或只改变系统代理时核心已经退出。
- `503`：Helper 未连接或 MonoBox 正在退出，没有执行操作。执行期间与 Helper 的连接中断也返回 `503`，此时核心随之停止，两个开关都会关闭。
- `500`：配置无法读取或设置无法保存时没有执行操作。操作失败时，刚打开的开关恢复为关闭，刚关闭的开关在核心仍运行时恢复为开启。停止核心后清理系统代理或系统 DNS 失败也返回 `500`，此时核心已经停止，开关保持关闭，未清理的设置见 `/snapshot` 的 `problems`。

### 重新启动

`POST /core/restart` 以选中的配置与当前的覆写重新启动核心，没有请求体，返回 `{ "action": "restart" }`。只在 `core.state` 为 `running` 且至少一个开关开启时可用，否则返回 `409`。保存或切换选中的配置、运行中修改 `allow_lan` 时核心会自动重新启动，不需要再调用。

### 确认启动结果

启动请求被受理后即返回，不等待核心启动。停止请求在核心进程结束后返回，核心没有响应时等待约 12 秒后强制结束。客户端的超时不应少于 30 秒，断开连接不会取消操作。

1. 操作前记录 `/status` 的 `core.invocation_id`。Helper 运行后尚未启动过核心时为 `null`，按 0 比较。
2. 请求返回后等待 1 秒，再每隔 1 秒读取 `/status`。请求刚返回时读到的可能仍是操作前的状态。
3. `core.state` 为 `running` 且 `core.invocation_id` 大于记录的值时启动成功。`action` 为 `none` 或 `system_proxy` 时核心没有重新启动，`invocation_id` 不变。
4. `core.state` 为 `failed` 时启动失败，原因见 `failure` 与 `/logs/startup`。

- `invocation_id` 在每次创建核心进程前加 1，创建失败也计入。配置无效、校验未通过或端口不可用时没有创建进程，`invocation_id` 不变，因此不能只根据它判断失败。
- 从 `failed` 状态重新启动时，短时间内可能仍读到上一次的失败。此时再读取 `/settings`：两个开关都已关闭，是这一次启动失败；仍有开关开启，继续等待。
- 首次启动可能需要下载规则集等远程资源，没有时限，耗时取决于网络。需要放弃时提交两个 `false`。

启动失败后，先排除原因再重新提交开关组合。端口不可用时，`failure.unavailable_ports` 列出建议的端口，可以用 `PATCH /settings` 改用。

### 可能断网的操作

- 停止核心后，网络不再经过 MonoBox。
- 只关闭系统代理时核心继续运行：依赖系统代理的应用不再使用它，但虚拟网卡仍开启，流量仍可能经过 MonoBox。
- 启动与重新启动会中断已有连接。开启虚拟网卡会接管系统的路由与 DNS。
- Agent 自身的网络经过 MonoBox，或经局域网访问 Agent 服务时，操作后可能无法继续执行后面的步骤。无法在运行 MonoBox 的电脑上执行脚本时，操作前告知用户，可能需要由用户在 MonoBox 中恢复。

需要“停止、修改、启动”多个步骤时，写成一个脚本，在运行 MonoBox 的电脑上一次执行，不要在步骤之间等待 Agent 的下一次响应：

1. 执行前告知用户影响与恢复方式，取得同意，并记录原来的配置、设置与开关组合。
2. 脚本独立于 Agent 在后台运行，把执行结果、错误与恢复所需的原值写入文件，不需要保存每一步的完整响应。
3. 每一步都确认实际结果，不能只依据 HTTP 状态码。任何一步没有达到预期时，停止后续步骤；已经停止核心或作出修改的，转到恢复步骤。
   - 停止：读取 `/status`，`core.state` 为 `stopped` 后再修改。
   - 修改：读取 `/settings` 或配置原文，确认已经改变。
   - 校验：内容无效时 `/config/check` 仍返回 `200`。原文检查 `source.valid`，应用覆写后的配置检查 `runtime.valid`，必须为 `true`；`tun` 参数与启动时虚拟网卡开关的目标一致。
   - 启动：按[确认启动结果](#确认启动结果)判断，并为等待设置上限。目标包含系统代理时，再确认 `/system-proxy` 的 `state` 为 `applied`。
4. 恢复：停止核心并确认 `stopped`，写回修改过的原值，再提交原来的开关组合并确认启动结果，只尝试一次。
5. 恢复仍然失败时，脚本提交两个 `false` 并确认 `stopped`。此时网络不经过 MonoBox，由用户按记录的原因处理。
6. Agent 恢复响应后读取脚本记录的结果，再用 `/status` 与 `/settings` 核对当前状态。

MonoBox 不会自动恢复原来的配置、设置或开关。脚本中断或 Agent 服务无法访问时，由用户在 MonoBox 中选回原配置、改回设置，再打开之前使用的开关。

## 控制运行中的核心

以下操作直接作用于正在运行的核心，不修改配置，不重新启动核心。测速只需要只读权限，其余需要完全控制。

| 接口 | 请求体 | 成功时返回 |
|---|---|---|
| `PUT /groups/{tag}/selection` | `{ "selected": "HK 01" }` | `204` |
| `PUT /mode` | `{ "current": "Global" }` | `204` |
| `POST /outbounds/{tag}/test` | 无 | `202` |
| `POST /groups/actions/test` | 无 | `202` |
| `POST /providers/{tag}/test` | 无 | `202` |
| `POST /providers/{tag}/update` | 无 | `204` |
| `DELETE /connections/{id}` | 无 | `204` |
| `POST /connections/actions/close-all` | 无 | `204` |
| `POST /logs/actions/clear` | 无 | `204` |
| `DELETE /dns/cache` | 无 | `204` |

```bash
curl -H "Authorization: Bearer $KEY" -H "Content-Type: application/json" -X PUT -d '{ "selected": "HK 01" }' "$BASE/groups/Proxy/selection"
```

- 只在 `core.state` 为 `running` 时受理，`POST /diagnostics/dns` 相同。核心正在切换状态时返回 `409`，核心未运行时返回 `503`。
- 操作期间核心停止或重新启动时返回 `409` 或 `503`，结果未知，重新读取后再决定是否重试。

### 切换节点与模式

- `selected` 必须是该策略组的成员，否则返回 `404`。`selectable` 为 `false` 的策略组不能切换，返回 `409`。
- `current` 必须是 [`/mode`](#出站策略组与-provider) 的 `available` 中的一项，否则返回 `400`。没有可切换的模式时返回 `409`。
- 返回后读取 `/groups/{tag}` 或 `/mode` 确认，数据可能短暂滞后。

切换会改变用户的网络出口，也可能中断 Agent 自身的网络。执行前记录原来的 `selected` 或 `current`，需要恢复时用同一接口切换回去。

### 测速

`/outbounds/{tag}/test` 的 `tag` 是策略组时，测它的全部成员。

`202` 只表示核心已受理，测速在后台进行，没有完成信号。结果见 `/groups/{tag}`、`/outbounds` 或 `/providers/{tag}` 的 `delay_ms`，`null` 表示没有结果：尚未完成或测速失败。

### 更新 Provider

下载并应用完成后才返回，客户端的超时不应少于 60 秒。

- 正在更新时返回 `409`。
- 更新失败时返回 `502`，原因见 `message`。部分节点可能已经更新，读取 `/providers/{tag}` 确认。

### 断开连接与清理

- 断开连接会中断正在进行的传输，全部断开时包括 Agent 自己经过代理的连接。连接不存在或已关闭时同样返回 `204`。
- 清空的运行日志无法恢复，`/logs/startup` 不受影响。

## 查询文档

文档分为两部分：`sing-box/` 是核心的配置文档，`monobox/` 是 MonoBox 自有文档。核心是增强版 sing-box，配置项可能与官方版本不同，以这里的文档和 Schema 为准。

### 目录

`GET /docs` 返回全部文档：

```json
{ "documents": [{ "path": "sing-box/configuration/inbound/tun.zh.md", "language": "zh", "title": null }] }
```

`language` 为 `en`、`zh`，MonoBox 自有文档为 `null`；文档没有一级标题时 `title` 为 `null`。`.zh.md` 是中文版，同名的 `.md` 是英文版。

### 搜索

`GET /docs/search?q=auto_route&lang=zh&limit=50`

| 参数 | 含义 |
|---|---|
| `q` | 关键词，不区分大小写，按整个字符串匹配单行内容 |
| `lang` | 可选，`en` 或 `zh`；省略时搜索两种语言 |
| `limit` | 可选，返回的最大条数，默认 50 |

```json
{ "total": 22, "results": [{ "path": "sing-box/configuration/inbound/tun.zh.md", "line": 93, "text": "\"auto_route\": true," }] }
```

`total` 是匹配总数，大于 `results` 的条数时表示结果被截断。结果按路径排列，不按相关性排序；匹配过多时使用更具体的关键词。

### 阅读

`GET /docs/{path}` 接受目录或搜索结果中的 `path`，也接受文档正文中的链接：

- 以 `/` 开头的链接直接接在 `/docs` 之后，例如 `/zh/configuration/route/` 对应 `/docs/zh/configuration/route/`。
- 相对链接整体做 URL 编码（`/` 编码为 `%2F`），并用 `from` 指明所在文档：`/docs/..%2Frule_action%2F?from=sing-box/configuration/route/rule.md`。

响应头 `Content-Location` 是所返回文档的规范地址。

## 使用 Schema

`GET /schema.json` 返回完整的 JSON Schema，体积约 200 KB。先保存到本地，再按需提取所需部分：

```bash
curl -H "Authorization: Bearer $KEY" "$BASE/schema.json" -o schema.json
jq 'keys' schema.json
```

Schema 用于确认字段名、类型与可选值，文档说明字段的含义与用法。

## 错误

出错时返回对应的 HTTP 状态码和统一的 JSON：

```json
{ "error": { "code": "not_found", "message": "no such document: sing-box/absent.md" } }
```

| 状态码 | `code` | 含义 |
|---|---|---|
| 400 | `invalid_request` | 参数缺失或无效，包括无效的 `url`、域名、记录类型、设置与模式 |
| 401 | `unauthorized` | 访问密钥缺失或无效 |
| 403 | `forbidden` | 当前为只读权限 |
| 404 | `not_found` | 接口、文档、策略组、节点、Provider、连接或配置不存在 |
| 405 | `method_not_allowed` | 不支持的请求方法 |
| 409 | `conflict` | 此类型的配置不允许此修改、配置正在使用或正在更新、操作期间配置已改变、核心运行时不能修改的设置、核心的状态不允许此操作、操作期间核心停止或重新启动、策略组或模式不能切换、Provider 正在更新，或正在恢复备份 |
| 413 | `too_large` | 提交或下载的内容超出上限 |
| 422 | `invalid_config` | 配置未通过校验，没有保存 |
| 500 | `internal` | 读取、写入或执行失败 |
| 502 | `download_failed` | 远程配置下载失败：无法连接、超时、服务器返回错误或传输中断；或 Provider 更新失败 |
| 503 | `unavailable` | 核心未运行、Helper 未连接、数据尚未就绪、MonoBox 正在退出，核心不支持此功能，或此版本未随包提供 |
