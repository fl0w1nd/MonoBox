# MonoBox Agent 指南

MonoBox 是 sing-box 桌面客户端。Agent 服务通过 HTTP 提供核心的运行状态、流量、策略组、连接与日志，以及随 MonoBox 分发的 sing-box 配置文档与 JSON Schema。

接手任务时先读取 `GET /snapshot`，了解当前运行情况。

## 访问

- Base URL 形如 `http://127.0.0.1:18421/api/v1`，由用户提供。本文中的路径都相对于 Base URL。
- 每个请求都携带访问密钥：`Authorization: Bearer <访问密钥>`。
- 所有接口都是 `GET`。
- 服务由用户在 MonoBox 中开启，MonoBox 退出或重启后关闭。核心未运行时服务同样可用，但[运行数据](#运行数据)的部分接口返回 `503`。

```bash
curl -H "Authorization: Bearer $KEY" "$BASE/info"
```

返回 `401` 表示密钥缺失、错误或已被重置，需要向用户索取新的访问信息。访问密钥是凭据，不写入文件、日志或对外发送的内容。

## 权限

`GET /capabilities` 返回用户选择的访问权限和当前版本支持的能力：

```json
{ "access": "read_only", "capabilities": ["info", "docs", "schema", "status", "snapshot", "…"] }
```

`access` 为 `read_only`（只读）或 `full`（完全控制）。两者的区别只在于是否允许修改与控制：读取接口在两种权限下返回相同的数据。当前版本只有读取接口。

返回的数据保持原样，不做脱敏。错误文本与日志可能包含完整的订阅地址，连接记录包含访问过的域名与本机进程路径。这些内容只用于完成用户的任务。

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

`/info` 的 `bundled_core_version` 是 MonoBox 随包核心的版本，文档与 Schema 对应这个版本。值为 `null` 表示尚未读取到。

## 运行数据

- 单位写在字段名中：`_ms` 为毫秒，时间点是 Unix 时间戳；`_bytes` 为字节；`_bytes_per_second` 为字节每秒。
- `null` 表示没有这项数据或当前无法取得。
- 路径中的 `tag` 需要做 URL 编码，`/` 编码为 `%2F`。
- `/status` 与 `/snapshot` 始终可用。其余接口在 Helper 未连接、核心未运行或核心尚未上报数据时返回 `503`，原因见 `message`；返回 `200` 与空列表表示确实没有内容。核心刚启动时的 `503` 可稍后重试。
- 数据都属于当前这次启动的核心。`invocation_id` 标识一次启动，重启核心或切换配置后改变。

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
| 400 | `invalid_request` | 参数缺失或无效 |
| 401 | `unauthorized` | 访问密钥缺失或无效 |
| 404 | `not_found` | 接口、文档、策略组、Provider 或连接不存在 |
| 405 | `method_not_allowed` | 不支持的请求方法 |
| 500 | `internal` | 读取失败 |
| 503 | `unavailable` | 核心未运行、数据尚未就绪，或此版本未随包提供 |
