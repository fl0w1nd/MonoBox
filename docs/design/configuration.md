# 配置库

GUI 管理用户的 sing-box 配置（profile），只接受 sing-box 原生 JSON。实现：`crates/app-state/src/profiles.rs`、`crates/app-state/src/remote.rs`。

## 存储

配置库位于用户数据目录（[architecture.md](architecture.md#数据所有权)）：索引 `profiles.json`、内容 `profiles/<id>.json`、GUI 设置 `settings.json`。

- 配置分本地、远程、内置三种。内置配置的内容在代码中，只读，始终排在第一。
- 文件以原子替换写入。索引无法解析时备份为 `profiles.json.bad`，以空索引继续，内容文件保留。
- `settings.json` 不存在时使用默认值。文件无法读取或不是 JSON 对象时，本次运行使用默认值并一直显示错误，不写入该文件（不生成 API 密钥，设置的修改不保存），文件保持原样；错误提供查看该文件与重置为默认值两个操作。是 JSON 对象时忽略未知字段；值无法解析的字段（包括 `overrides` 下的嵌套字段）单独取默认值并记入日志，其余字段保留。
- `settings.json` 以明文保存 GitHub Token（[distribution.md](distribution.md#应用内更新)）。
- 核心运行的配置（`Status.profile_id`），以及核心启动或运行中时的选中配置，不能删除。
- 导入、新建、复制不改变选中配置。核心启动或运行中（`CheckingConfig`、`Starting`、`Running`、`Replacing`）时，在主窗口切换选中配置先确认，托盘菜单的「配置」不可用；其余状态直接切换。

## 校验

| 层级 | 内容 | 用于 |
|---|---|---|
| 大小 | 不超过 16 MiB（`helper_api::MAX_CONFIG_BYTES`）；helperd 的接收上限为它的两倍，覆写在余量之内 | 所有写入 |
| 解析 | JSON（允许注释）可解析为配置模型 | 所有写入 |
| check | app 包内的 `sing-box check` | 保存内容、新建或更新远程配置；失败时不写入 |

GUI 校验的是用户配置；运行配置由 helperd 在启动前另行校验（[lifecycle.md](lifecycle.md#startcore)）。check 结果按内容哈希缓存在内存中。

## 远程配置

- 订阅下载和 provider 用量请求依次尝试运行中核心的系统代理入站、系统代理、直连，共用 30 秒总超时。
- 系统代理按目标地址从环境变量和系统设置解析，和核心代理指向同一主机及端口时跳过。不支持 PAC 或 WPAD；macOS 仅读取系统的 HTTP/HTTPS 代理，忽略 SOCKS 和例外列表；Windows 的 `ProxyServer` 仅支持单个 `host:port`。环境变量可指定 SOCKS 代理。没有适用的系统代理时继续直连。
- 自动更新只在 GUI 运行时进行，按各配置的间隔检查（最少 15 分钟）；失败记录在内存中。内容未变时不写文件。
- 一次更新以内容文件写入为准。更新时间与流量信息随后写入索引；索引保存失败单独报告，不算更新失败。
- 修改 URL 或删除配置时，该配置进行中的更新取消。
- 选中的远程配置内容改变且核心运行中时，替换核心（[data-flow.md](data-flow.md#gui-发往-helperd-的请求)）。

## 流量信息

流量与到期取自响应头 `subscription-userinfo`，每份只归属于产生它的 URL，不合并、不互相替代：

| 来源 | 请求方 | 存放 |
|---|---|---|
| 远程配置的 URL | GUI，随配置下载 | 索引，每次下载成功后替换 |
| 配置中远程 provider 的 URL | GUI，按 provider 的 `url`、`user_agent`、`headers` 请求，只读响应头；与核心是否运行无关 | 内存 |
| 运行中核心的 provider | 核心（fork），经 `ExtendedService` 上报 | 核心 |

概览的配置卡中，选中远程配置自身 URL 的值显示在配置一层，没有订阅源时显示在静态节点上；provider 只显示核心上报的值。配置页显示 GUI 请求所得的值。
