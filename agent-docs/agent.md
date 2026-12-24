# MonoBox Agent 指南

MonoBox 是 sing-box 桌面客户端。Agent 服务通过 HTTP 提供随 MonoBox 分发的 sing-box 配置文档与 JSON Schema。

## 访问

- Base URL 形如 `http://127.0.0.1:18421/api/v1`，由用户提供。本文中的路径都相对于 Base URL。
- 每个请求都携带访问密钥：`Authorization: Bearer <访问密钥>`。
- 所有接口都是 `GET`。
- 服务由用户在 MonoBox 中开启，MonoBox 退出或重启后关闭。核心未运行时接口同样可用。

```bash
curl -H "Authorization: Bearer $KEY" "$BASE/info"
```

返回 `401` 表示密钥缺失、错误或已被重置，需要向用户索取新的访问信息。访问密钥是凭据，不写入文件、日志或对外发送的内容。

## 权限

`GET /capabilities` 返回用户选择的访问权限和当前版本支持的能力：

```json
{ "access": "read_only", "capabilities": ["info", "docs", "schema"] }
```

`access` 为 `read_only`（只读）或 `full`（完全控制）。当前版本只有读取接口，两种权限可用的接口相同。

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

`/info` 的 `bundled_core_version` 是 MonoBox 随包核心的版本，文档与 Schema 对应这个版本。值为 `null` 表示尚未读取到。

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
| 404 | `not_found` | 接口或文档不存在 |
| 405 | `method_not_allowed` | 不支持的请求方法 |
| 500 | `internal` | 读取失败 |
| 503 | `unavailable` | 内容尚未加载，或此版本未随包提供 |
