# 运行配置

helperd 不直接运行用户的配置（profile），而是运行由它生成的运行配置。实现：`crates/singbox-config/src/lib.rs` 的 `Config::into_runtime`；端口与 secret 的分配见 [lifecycle.md](lifecycle.md#端口分配)。

## 模型

`Config` 只对需要改写的部分建模：`log.output`、`inbounds[].{type, tag, set_system_proxy}`、`services[].{type, tag}`、`experimental.cache_file.path`。其余字段存入各层的 `rest`，原样输出。解析接受注释，输出不含注释。配置引用的本地文件不读取；相对路径由核心相对于工作目录解析。

## 改写规则

| 对象 | 规则 | 记录 |
|---|---|---|
| 第一个 `type: api` 的服务 | 删除 `listen`、`listen_port`、`secret`、`access_control_allow_origin`、`access_control_allow_private_network`，写入 `Overrides.api` 的值；删除 `tls`；其余字段保留 | 删除 `tls` 时 `RemovedApiTls` |
| 无 `api` 服务 | 追加一个，tag `gpui-box-api`，重名时为 `gpui-box-api-2`、`-3`… | — |
| 其余 `api` 服务 | 不变 | — |
| `type: tun` 的入站 | 全部删除 | 每个 `RemovedTun` |
| 其余入站的 `set_system_proxy` | 删除字段 | 原值为 true 时 `DisabledSetSystemProxy` |
| 系统代理入站 | 追加 `type: mixed`，tag `system-proxy`（重名规则同上），`listen` 为 `127.0.0.1`（`proxy_lan` 时 `0.0.0.0`），`listen_port` 为分配的端口 | — |
| `log.output` | 删除；核心日志写 stderr，由 helperd 读取 | `RemovedLogOutput` |
| `experimental.cache_file.path` | 存在 `cache_file` 时设为 `<工作目录>/cache.db` | 值改变时 `MovedCacheFile` |

`Overrides.api` 写入的键：`listen`（`127.0.0.1`，`api.lan` 时 `0.0.0.0`）、`listen_port`、`secret`；`allow_origin` 非空时 `access_control_allow_origin`；`allow_private_network` 为 true 时 `access_control_allow_private_network: true`。

规则中引用被删除入站 tag 的配置仍能通过 `sing-box check`。

## 改写记录

`Status.rewrites` 每项是一条 JSON Patch（RFC 6902）操作，JSON Pointer 指向用户配置中的原位置（索引为用户配置的索引）：

| `Rewrite` | 输出 |
|---|---|
| `RemovedApiTls { service }` | `remove /services/<service>/tls` |
| `RemovedTun { inbound }` | `remove /inbounds/<inbound>` |
| `DisabledSetSystemProxy { inbound }` | `remove /inbounds/<inbound>/set_system_proxy` |
| `RemovedLogOutput` | `remove /log/output` |
| `MovedCacheFile { from, to }` | `replace /experimental/cache_file/path "<to>"`；`from` 为空时 `add` |

GUI 的覆写（`api` 服务的键、追加的服务和入站）不产生记录。
