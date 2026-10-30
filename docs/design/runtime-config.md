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
| `strict_route` | bool | true |
| `dns_mode` | `disabled` / `native` / `hijack`，可不设置 | 不设置 |

开关为关：删除全部 tun 入站，每个记 `RemovedTun`。

开关为开：

| 对象 | 规则 | 记录 |
|---|---|---|
| 第一个 tun 入站 | 保留；没有 tun 入站时追加一个，tag `tun-in`（重名规则同 `api`） | — |
| 其余 tun 入站 | 删除 | 每个 `RemovedTun` |
| `auto_route` | 设为 true | 原值为 false 时 `TunField(EnabledAutoRoute)` |
| `strict_route` | 设为 `Overrides.tun.strict_route`，各平台均写入 | 原值存在且不同时 `TunField(ReplacedStrictRoute)` |
| `interface_name`、`platform`、`dns_address` | 删除 | 存在时 `TunField(RemovedInterfaceName)`、`TunField(RemovedPlatform)`、`TunField(RemovedDnsAddress)` |
| `address` | 设为 `Overrides.tun.address` | 原值非空且不同时 `TunField(ReplacedAddress)` |
| `route_exclude_address` | 与 `exclude_address` 取并集；`exclude_apns` 时再并入 `17.0.0.0/8` | — |
| `dns_mode` | 设置了 `Overrides.tun.dns_mode` 时写入 | 与原值不同时 `TunField(ReplacedDnsMode)` |
| `route.auto_detect_interface` | `route.default_interface` 未写或为空字符串时设为 true | 原值为 false 时 `EnabledAutoDetectInterface` |

运行事实 `TunFacts`（随 `Status.tun` 上报，见 [lifecycle.md](lifecycle.md)）：

- `tag`、`address`：运行配置中 tun 入站的值。
- `removed`：被删除的其余 tun 入站，各为用户配置中的索引和 tag（无 tag 时为空）。
- `local_dns`：`dns.servers` 中有 `type: local`，或没有 `dns.servers`（核心此时使用 `local`）。`local` 在 macOS 上按默认网卡读取系统 DNS；系统 DNS 被接管（[system-proxy.md](system-proxy.md#系统-dns)）后读到的是 `dns_address`，核心自己的查询从物理网卡发往该地址，得不到应答。运行配置不改写 DNS 服务器。Windows 的读取规则见 [Windows 虚拟网卡](#windows-虚拟网卡)。
- `dns_mode`：运行配置中 tun 入站的 `dns_mode`，未写时为核心默认的 `hijack`。
- `dns_address`：`dns_mode` 为 `disabled` 时为空；否则为 `address` 中第一个 IPv4 前缀和第一个 IPv6 前缀各自的下一个地址（前缀容纳不下时省略），与核心的取值相同。核心只在这些地址上应答 DNS。

`dns_mode` 不是 `disabled` 而 `dns_address` 为空时，启动返回「配置无效：虚拟网卡地址没有可用的 DNS 地址」，在校验和停止旧核心之前。

### Windows 虚拟网卡

核心使用 fork 的 `go.mod` 所指定的 sing-tun。其 `internal/wintun/dll_windows_arm64.go` 通过 `go:embed arm64/wintun.dll` 内嵌 Wintun 0.14.1（版本见该目录 `README.md`），`dll_windows.go` 的 `lazyDLL.Load` 用 `memmod.LoadLibrary(dllContent)` 在内存中加载。Windows ARM64 核心无需随包提供独立的 `wintun.dll`。

改写规则不区分平台：

- 删除 `interface_name` 后，核心在 `protocol/tun/inbound.go` 中调用 `tun.CalculateInterfaceName("")`，Windows 自动选取 `tunN`。
- `route.auto_detect_interface` 在 Windows 上受支持，用于绑定核心出站到默认物理接口，避免流量回到 tun；显式非空的 `route.default_interface` 仍保留。
- `exclude_apns` 仍将 `17.0.0.0/8` 并入排除路由；这是 IP 网段排除，不改变 Windows 的系统代理绕过列表。
- 删除 `dns_address` 后，核心按 `address` 推导 DNS 地址。sing-tun 的 `tun_windows.go` 在 `configure()` 中为 wintun 网卡设置对应协议族的地址与 DNS；`dns_mode=disabled` 时清空该网卡对应协议族的 DNS。GUI 与 helperd 不写 Windows 系统 DNS，不修改物理网卡的 DNS。

Windows 的 `local` DNS 使用 fork 的 `dns/transport/local/systemconfig/source_windows.go`：通过 `GetAdaptersAddresses` 枚举已启用、有网关且不是 `IF_TYPE_TUNNEL` 的接口，从 `FirstDnsServerAddress` 读取 DNS；跳过核心登记的接口（`MyInterfaces()`，含当前 tun）、忽略系统占位的 `fec0::` 地址，去重后使用。没有可用服务器时回退到 `127.0.0.1:53` 与 `[::1]:53`。`local_shared.go` 通过核心自己的 UDP/TCP transport 发起查询，不交由 Windows DNS Client 代发。因此 `TunFacts.local_dns` 在 Windows 上不代表 macOS 接管物理网卡 DNS 后的不可用状态。

`strict_route` 的作用限于 Linux 与 Windows，macOS 核心不使用该值。网络页只在 Windows 显示此开关。Windows 10 及以上且 `auto_route=true` 时，sing-tun 的 `NativeTun.Start()` 添加 WFP 规则：

- 按当前可执行文件的 `ALE_APP_ID` 放行 IPv4、IPv6 出站（权重 13，`CLEAR_ACTION_RIGHT`），核心自身的 DNS 查询在此放行。
- 按 tun 接口索引放行对应协议族（权重 11）。没有 IPv6 tun 地址时阻断 IPv6（权重 12），保留邻居发现等 NDP 例外；该版本的无 IPv4 地址阻断分支被注释，不产生规则。
- 仅 `dns_mode=hijack` 时，阻断其他接口发往端口 53 的流量（权重 10），防止 Windows 多宿主 DNS 解析从其他接口泄露。`native` 与 `disabled` 不添加这组 DNS 阻断规则；关闭 `strict_route` 也不添加。该功能不阻断其他端口上的加密 DNS。

严格路由可能影响 VirtualBox 等应用，见 fork 的 `docs/configuration/inbound/tun.md`。默认开启不等于所有 DNS 模式都阻止多宿主 DNS 泄露。

进程结束时：

- Wintun 0.14.1 的 [`api/adapter.c`](https://github.com/WireGuard/wintun/blob/0.14.1/api/adapter.c) 用 `SwDeviceCreate` 创建设备并持有 `HSWDEVICE`，未延长设备生存期。[软件设备的默认生存期随句柄](https://learn.microsoft.com/en-us/windows/win32/api/swdevice/nf-swdevice-swdevicesetlifetime)。进程退出关闭句柄后设备停止枚举，其活动接口、接口路由和 DNS 不再生效；驱动包和设备的历史记录不因此卸载。
- `tun_windows.go` 用 `FWPM_SESSION_FLAG_DYNAMIC` 打开 WFP 会话，未设置持久过滤器。[WFP 会话在进程终止时结束，动态会话的对象随之删除](https://learn.microsoft.com/en-us/windows/win32/fwp/object-management)。因此 `TerminateProcess` 和 Job Object 结束核心均撤销这组 WFP 规则，无需执行 Go 的 `Close()`。
- 物理接口的其他改动不属于上述资源：`tun_bind_windows.go` 在自动路由期间将其他接口已开启的 `WeakHostSend` 设为 false，正常停止时由 `NativeTun.Close()` 调用 `restoreWeakHostSend()` 恢复。超时强杀、helperd 被强制结束或核心崩溃时不执行该恢复，修改过的接口保留 false。停止流程见[核心进程](windows-helper.md#核心进程)。默认物理接口开启 forwarding 时核心只记警告，不关闭 forwarding；Windows 可能忽略接口绑定并把出站送回 tun。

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
| `TunField { inbound, ReplacedStrictRoute(value) }` | `replace /inbounds/<inbound>/strict_route <true/false>` |
| `TunField { inbound, ReplacedDnsMode(mode) }` | `replace /inbounds/<inbound>/dns_mode "<mode>"` |
| `TunField { inbound, RemovedDnsAddress }` | `remove /inbounds/<inbound>/dns_address` |
| `EnabledAutoDetectInterface` | `replace /route/auto_detect_interface true` |
| `DisabledSetSystemProxy { inbound }` | `remove /inbounds/<inbound>/set_system_proxy` |
| `RemovedLogOutput` | `remove /log/output` |
| `MovedCacheFile { from, to }` | `replace /experimental/cache_file/path "<to>"`；`from` 为空时 `add` |

GUI 的覆写（`api` 服务的键、追加的服务和入站、写入原本没有的字段、并入列表）不产生记录；只有覆盖或删除用户写入的值时记录。
