# 网络页

实现：`crates/app/src/view/network.rs`。三张设置卡片（[components.md](components.md)），从上到下：虚拟网卡、系统代理、API。图标色：虚拟网卡绿、系统代理绿、API 紫。

三组设置都写入 `settings.json` 的 `overrides`，随每次 `Apply` 发送；改写规则见 [../runtime-config.md](../runtime-config.md)。

## 虚拟网卡

GUI 写入 tun 入站的值（[../runtime-config.md](../runtime-config.md#tun-入站)）。开关在页头胶囊和托盘（[shell.md](shell.md#页头)）。

| 行 | 内容 |
|---|---|
| 地址 | 上下两个输入框，等宽，宽 280 px：上为 IPv4 前缀（默认 `172.19.0.1/30`），下为 IPv6 前缀（默认 `fdfe:dcba:9876::1/126`）；两者按此顺序替换配置中的 `address` |
| 自动路由 | 开启且禁用的开关（`auto_route` 固定为 true） |
| 严格路由 | 仅 Windows 显示；开关，默认开启；命令执行中禁用。语义见 [../runtime-config.md](../runtime-config.md#windows-虚拟网卡) |
| 排除网段 | 输入框，逗号分隔的前缀，等宽，宽 280 px；并入 `route_exclude_address` |
| 排除 APNs | 仅 macOS 显示；开关；命令执行中禁用 |
| DNS 模式 | 下拉框：不设置、disabled、native、hijack；宽 220 px。不设置时不写 `dns_mode` |
| DNS 地址 | 由地址按 [../runtime-config.md](../runtime-config.md#tun-入站) 的规则算出，每行一个，等宽；DNS 模式为 disabled 或算不出时为「无」 |
| 系统 DNS | `SystemDnsState`：`error` 非空为红字原文；否则 `applied` 非空为服务名；`settled` 时为「无」；其余为「…」。仅 `Status.tun` 存在且 `dns_mode` ≠ `disabled` 时显示，Windows 上不显示（[../system-proxy.md](../system-proxy.md)） |

- 虚拟网卡开关为开且核心运行中时，修改地址、排除网段、排除 APNs、严格路由、DNS 模式立即替换。
- 地址、排除网段在回车或失焦时提交，文本随后显示已保存的值。不保存的情形：地址框不是对应协议的前缀，或两个地址框都为空；排除网段含非法前缀。
- 「运行中：<值>」只在 `Status.tun` 存在时显示：
  - 地址：`Status.tun.address` 与设置不同；
  - DNS 地址：`Status.tun.dns_address` 与算出的值不同（例如 DNS 模式不设置而配置写了 disabled）；
  - 排除网段、排除 APNs、严格路由：`Status.overrides.tun` 的值与设置不同；排除网段为空时显示「无」；
  - DNS 模式：设置了模式，且与 `Status.tun.dns_mode` 不同。

## 系统代理

helperd 注入的 mixed 入站（[../runtime-config.md](../runtime-config.md)）。

| 行 | 控件 |
|---|---|
| 地址 | `127.0.0.1:<端口>`；`proxy_lan` 时另一行本机局域网地址；各带复制 |
| 端口 | 输入框，默认 7890 |
| 允许局域网连接 | 开关 |

## API

`api` 服务的覆写值。

| 行 | 控件 |
|---|---|
| 地址 | `http://127.0.0.1:<端口>`；`api.lan` 时另一行局域网地址；各带复制 |
| 端口 | 输入框，默认 9090 |
| 密钥 | 等宽输入框；显示/隐藏、复制、重新生成；不能为空。首次启动 GUI 时生成（16 字节随机十六进制） |
| 允许局域网连接 | 开关 |
| 允许的来源 | 逗号分隔，对应 `access_control_allow_origin` |
| 允许私有网络访问 | 开关，对应 `access_control_allow_private_network` |

dashboard 不由 GUI 设置；用户在配置的 `api` 服务中写入，helperd 保留。

## 系统代理与 API 设置的生效

- 下次创建核心进程时生效（[../lifecycle.md](../lifecycle.md#apply)）；运行中修改不重启核心。
- 运行中的实际值（`Status.overrides`）与设置不同时，控件左侧显示「运行中：<值>」；密钥只显示末四位；开关显示「开」/「关」；来源为空时显示「无」。
- 端口、来源输入框宽 220 px，密钥框宽 280 px，等宽字体。输入时即保存；失焦或回车时非法值还原为已保存的值。

## 示例

输入框为空时显示灰色示例：

| 输入框 | 示例 |
|---|---|
| 虚拟网卡地址（IPv4） | `例如：172.19.0.1/30` |
| 虚拟网卡地址（IPv6） | `例如：fdfe:dcba:9876::1/126` |
| 排除网段 | `例如：192.168.0.0/16, 10.0.0.0/8` |
| 系统代理端口 | `例如：7890` |
| API 端口 | `例如：9090` |
| 允许的来源 | `例如：https://example.com` |
