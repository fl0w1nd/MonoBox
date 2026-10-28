# 运行配置

helperd 不直接运行用户的配置（profile），而是运行由它生成的运行配置。实现：`crates/singbox-config/src/rewrite/`；端口与 secret 的分配见 [lifecycle.md](lifecycle.md#端口分配)。

## 改写流程

`rewrite::apply(config, &Context) -> Output`：

- `Context`：本次启动的 `Overrides`（端口已分配、secret 已设置）和 `cache_file` 路径。
- 规则按固定顺序各执行一次：`api`、`inbounds`、`tun`、`route`、`log`、`cache_file`。每条规则只改写自己负责的部分，规则之间不互相调用。
- `Output`：运行配置、改写记录（`Report.rewrites`）、运行事实（`Report.facts`）。

`inbounds` 先于 `tun` 执行；两者的记录都使用用户配置中的入站索引。

## 模型

`Config` 只对需要改写的部分建模：`log.output`、`inbounds[].{type, tag, set_system_proxy}`、`services[].{type, tag}`、`route.{default_interface, auto_detect_interface}`、`experimental.cache_file.path`。tun 入站的其余字段在 `rest` 中改写。其余字段存入各层的 `rest`，原样输出。解析接受注释，输出不含注释。配置引用的本地文件不读取；相对路径由核心相对于工作目录解析。

## 改写规则

| 对象 | 规则 | 记录 |
|---|---|---|
| 第一个 `type: api` 的服务 | 删除 `listen`、`listen_port`、`secret`、`access_control_allow_origin`、`access_control_allow_private_network`，写入 `Overrides.api` 的值；删除 `tls`；其余字段保留 | 删除 `tls` 时 `RemovedApiTls` |
| 无 `api` 服务 | 追加一个，tag `gpui-box-api`，重名时为 `gpui-box-api-2`、`-3`… | — |
| 其余 `api` 服务 | 不变 | — |
| `type: tun` 的入站 | 见[tun 入站](#tun-入站) | |
| 其余入站的 `set_system_proxy` | 删除字段 | 原值为 true 时 `DisabledSetSystemProxy` |
| 系统代理入站 | 追加 `type: mixed`，tag `system-proxy`（重名规则同上），`listen` 为 `127.0.0.1`（`proxy_lan` 时 `0.0.0.0`），`listen_port` 为分配的端口 | — |
| `log.output` | 删除；核心日志写 stderr，由 helperd 读取 | `RemovedLogOutput` |
| `experimental.cache_file.path` | 存在 `cache_file` 时设为 `<工作目录>/cache.db` | 值改变时 `MovedCacheFile` |

`Overrides.api` 写入的键：`listen`（`127.0.0.1`，`api.lan` 时 `0.0.0.0`）、`listen_port`、`secret`；`allow_origin` 非空时 `access_control_allow_origin`；`allow_private_network` 为 true 时 `access_control_allow_private_network: true`。

规则中引用被删除入站 tag 的配置仍能通过 `sing-box check`。

## tun 入站

由虚拟网卡开关（`Switches.tun`，`rewrite::Context.tun`）和 `Overrides.tun` 决定，不由配置决定。

| 字段 | 类型 | 默认 |
|---|---|---|
| `address` | 一个 IPv4 前缀、一个 IPv6 前缀，或两者（IPv4 在前） | `172.19.0.1/30`、`fdfe:dcba:9876::1/126` |
| `exclude_address` | 前缀列表（`10.0.0.0/8`） | 空 |
| `exclude_apns` | bool | false |
| `dns_mode` | `disabled` / `native` / `hijack`，可不设置 | 不设置 |

开关为关：删除全部 tun 入站，每个记 `RemovedTun`。

开关为开：

| 对象 | 规则 | 记录 |
|---|---|---|
| 第一个 tun 入站 | 保留；没有 tun 入站时追加一个，tag `tun-in`（重名规则同 `api`） | — |
| 其余 tun 入站 | 删除 | 每个 `RemovedTun` |
| `auto_route` | 设为 true | 原值为 false 时 `TunField(EnabledAutoRoute)` |
| `interface_name`、`platform`、`dns_address` | 删除 | 存在时 `TunField(RemovedInterfaceName)`、`TunField(RemovedPlatform)`、`TunField(RemovedDnsAddress)` |
| `address` | 设为 `Overrides.tun.address` | 原值非空且不同时 `TunField(ReplacedAddress)` |
| `route_exclude_address` | 与 `exclude_address` 取并集；`exclude_apns` 时再并入 `17.0.0.0/8` | — |
| `dns_mode` | 设置了 `Overrides.tun.dns_mode` 时写入 | 与原值不同时 `TunField(ReplacedDnsMode)` |
| `route.auto_detect_interface` | `route.default_interface` 未写或为空字符串时设为 true | 原值为 false 时 `EnabledAutoDetectInterface` |

运行事实 `TunFacts`（随 `Status.tun` 上报，见 [lifecycle.md](lifecycle.md)）：

- `tag`、`address`：运行配置中 tun 入站的值。
- `removed`：被删除的其余 tun 入站，各为用户配置中的索引和 tag（无 tag 时为空）。
- `local_dns`：`dns.servers` 中有 `type: local`，或没有 `dns.servers`（核心此时使用 `local`）。`local` 在 macOS 上按默认网卡读取系统 DNS；系统 DNS 被接管（[system-proxy.md](system-proxy.md#系统-dns)）后读到的是 `dns_address`，核心自己的查询从物理网卡发往该地址，得不到应答。运行配置不改写 DNS 服务器。
- `dns_mode`：运行配置中 tun 入站的 `dns_mode`，未写时为核心默认的 `hijack`。
- `dns_address`：`dns_mode` 为 `disabled` 时为空；否则为 `address` 中第一个 IPv4 前缀和第一个 IPv6 前缀各自的下一个地址（前缀容纳不下时省略），与核心的取值相同。核心只在这些地址上应答 DNS。

`dns_mode` 不是 `disabled` 而 `dns_address` 为空时，启动返回「配置无效：虚拟网卡地址没有可用的 DNS 地址」，在校验和停止旧核心之前。

## 改写记录

`Status.rewrites` 每项是一行改写记录：操作、指向用户配置中原位置的 JSON Pointer（索引为用户配置的索引，不随之前的删除调整）、新值（如有）。记录不是可顺序执行的 patch。

| `Rewrite` | 输出 |
|---|---|
| `RemovedApiTls { service }` | `remove /services/<service>/tls` |
| `RemovedTun { inbound }` | `remove /inbounds/<inbound>` |
| `TunField { inbound, EnabledAutoRoute }` | `replace /inbounds/<inbound>/auto_route true` |
| `TunField { inbound, RemovedInterfaceName }` | `remove /inbounds/<inbound>/interface_name` |
| `TunField { inbound, RemovedPlatform }` | `remove /inbounds/<inbound>/platform` |
| `TunField { inbound, ReplacedAddress(address) }` | `replace /inbounds/<inbound>/address [...]` |
| `TunField { inbound, ReplacedDnsMode(mode) }` | `replace /inbounds/<inbound>/dns_mode "<mode>"` |
| `TunField { inbound, RemovedDnsAddress }` | `remove /inbounds/<inbound>/dns_address` |
| `EnabledAutoDetectInterface` | `replace /route/auto_detect_interface true` |
| `DisabledSetSystemProxy { inbound }` | `remove /inbounds/<inbound>/set_system_proxy` |
| `RemovedLogOutput` | `remove /log/output` |
| `MovedCacheFile { from, to }` | `replace /experimental/cache_file/path "<to>"`；`from` 为空时 `add` |

GUI 的覆写（`api` 服务的键、追加的服务和入站、写入原本没有的字段、并入列表）不产生记录；只有覆盖或删除用户写入的值时记录。
