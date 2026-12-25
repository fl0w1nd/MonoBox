# 运行配置

helperd 不直接运行用户的配置，而是运行由 `rewrite::apply`（`crates/singbox-config/src/rewrite/`）生成的运行配置。端口与 secret 的使用见 [lifecycle.md](lifecycle.md#端口)。

## 改写

- 配置以 serde 结构体建模，只对需要改写的部分建字段，其余原样输出。解析接受注释，输出不含注释。配置引用的本地文件不读取，相对路径由核心相对于工作目录解析。
- 各规则只改写自己负责的部分，按固定顺序各执行一次。
- 改写不移动保留或覆盖的键。
- 覆写分为固定项与可添加项。可添加项未添加时不改写，沿用配置的值，配置也没有时由核心取默认值。

| 对象 | 规则 |
|---|---|
| `api` 服务 | 第一个 `api` 服务的监听地址、端口与 secret 写入 GUI 的覆写值，删除 `tls`；没有时追加一个。访问控制与 `dashboard` 是可添加项：Web 面板的开关决定 `dashboard` 是否启用并保留其余字段，面板的下载选项只在面板启用时写入。运行中的面板启用状态随 [`Status.api`](lifecycle.md#状态) 发布 |
| 系统代理入站 | 追加一个 `mixed` 入站，监听 `127.0.0.1`（允许局域网时 `0.0.0.0`）与覆写的端口；系统代理指向它 |
| 其余入站 | 删除 `set_system_proxy` |
| tun 入站 | 见[tun 入站](#tun-入站) |
| `dns` 的缓存选项 | 可添加项。缓存模式对应核心互斥的 `disable_cache`、`disable_expire` 与 `optimistic`，三者一并改写，只保留所选模式的选项 |
| `experimental.cache_file` | `enabled` 固定为 true，其余字段是可添加项。缓存文件由各配置共用，除 DNS 缓存外还保存策略组选择、Clash 模式与远程规则集 |
| `experimental.unified_delay`、`experimental.clash_api` | 可添加项。`clash_api` 的监听端口参与[端口冲突判断](lifecycle.md#端口) |
| `experimental.dns_query_log` | 整体替换为 GUI 的覆写，配置中的值不生效；不写入 `path`，磁盘记录属于核心运行数据，固定在核心工作目录的 `dns_query_log/` |
| `log.output`、`log.timestamp` | 删除；核心日志写 stderr，由 helperd 读取，每行带距核心创建的秒数，与核心 API 的日志行一致 |

## tun 入站

由虚拟网卡开关和 GUI 的 tun 覆写决定，不由配置决定。

- 开关为关：删除全部 tun 入站。
- 开关为开：保留第一个 tun 入站（没有则追加），删除其余。`auto_route` 固定为 true；`address` 取自覆写；其余字段是可添加项；覆写的排除网段（排除 APNs 时另加 `17.0.0.0/8`）追加到配置原有的 `route_exclude_address` 之后，已在其中的不再追加；合并后的列表再挖去核心应答 DNS 的 tun 地址，否则发往它的查询不经过 tun，规则集排除的地址不在此列；删除 `interface_name`、`dns_address`，由核心选取与推导。未指定默认出站接口时开启 `route.auto_detect_interface`，避免出站流量回到 tun。

运行事实（`Status.tun`）报告实际的 tun 地址、DNS 模式与 DNS 地址；被删除的 tun 入站见[改写记录](#改写记录)。DNS 地址为 tun 地址各协议族的下一个地址，与核心取值相同；核心只在这些地址上应答 DNS，macOS 的系统 DNS 指向它们（[system-proxy.md](system-proxy.md#系统-dns)）。需要 DNS 而推导不出地址时，启动失败。

### Windows

- Windows 的核心内嵌 Wintun，不随包提供 `wintun.dll`。
- GUI 与 helperd 不写 Windows 的系统 DNS，也不修改物理网卡的 DNS；tun 网卡的 DNS 由核心设置。
- `strict_route` 在 Windows 上生效，macOS 核心不使用。开启时核心在 Windows 10 及以上添加 WFP 规则；只有 `dns_mode=hijack` 时才阻断其他接口的 53 端口，防止多宿主 DNS 泄露。
- 核心进程结束（含强制结束）时，Wintun 设备与 WFP 动态会话随之撤销，因此 Job Object 结束核心不会遗留 tun 路由与过滤规则。唯一例外是核心在自动路由期间关闭的其他接口的 `WeakHostSend`：只在正常停止时恢复。

## 改写记录

helperd 在日志中记录覆盖或删除用户写入的值的改写，每项为操作、指向用户配置原位置的 JSON Pointer 与新值；覆盖的 `api` 服务与 Clash API 的 secret 不记录新值。追加的服务与入站、写入原本没有的字段、并入列表不产生记录；删除 `set_system_proxy` 与 `api` 服务的访问控制字段时，值与改写后的效果相同则不记录。

## 预览

`GetRunningConfig` 返回 `Status.api` 所描述进程的配置：GUI 发送的配置原文、核心运行的配置与该进程的 `invocation_id`。GUI 将两者经同一序列化后逐行比较，注释、键序与排版不显示为改写。
