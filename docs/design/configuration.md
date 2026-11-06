# 配置库

GUI 管理用户的 sing-box 配置（profile）。实现：`crates/app-state/src/profiles.rs`（存储）、`crates/app-state/src/remote.rs`（下载、更新状态与到期选择）、`crates/app/src/model/profiles.rs`（校验任务、更新定时器与下载任务接线）、`crates/app/src/model/preview.rs`（预览、摘要缓存）。只接受 sing-box 原生 JSON。

## 存储

数据目录：`~/Library/Application Support/gpui-box`，Windows 上为 `%APPDATA%\gpui-box`（`GPUI_BOX_DATA_DIR` 覆盖）。

| 文件 | 内容 |
|---|---|
| `profiles.json` | `Index { next_id, profiles: [Entry { id, name, source }] }`，顺序即列表顺序 |
| `profiles/<id>.json` | 配置内容 |
| `settings.json` | `Settings { selected, overrides, quit, menu_bar_rate, tray_selection }`；`quit` 为 `ask`（默认）、`stop`、`keep`，见 [ui/shell.md](ui/shell.md#退出)；`menu_bar_rate`、`tray_selection` 见 [ui/system.md](ui/system.md#菜单栏) |

- `source`：`{"type": "local"}` 或 `{"type": "remote", url, auto_update, interval_minutes, last_updated}`。
- `profiles.json` 无法解析时，重命名为 `profiles.json.bad`（替换旧备份），记录警告并使用空索引。内容文件保留；打开配置库时，下一个 id 不低于现有 `profiles/<id>.json` 中最大 id 加一。
- 文件写入调用 `lifecycle::state_file::write_atomic`：写临时文件、`sync_all`、重命名，再同步父目录；Windows 使用带 `MOVEFILE_WRITE_THROUGH` 的替换，不同步目录。临时文件后缀为 `.json.tmp`，Unix 创建权限为默认的 0666，经 umask 过滤。
- 内置配置 `DEFAULT`：id 0，内容在代码中（`DEFAULT_CONFIG`：`direct` 出站；DNS 服务器为 `dhcp`，同时是 `route.default_domain_resolver`），不可编辑、改名、删除、移动；列表中始终第一。
- 名称重复时追加 ` 2`、` 3`…。
- `selected` 以 id 为键。

## 写入路径与校验

两级校验：

- **解析**：`profiles::validate`，JSON（允许注释）可解析为 `Config`。`Profiles` 的所有写入方法都执行。
- **check**：`Model::checker`：先以 `profiles::check_content` 解析（允许前置注释），再用 app 包内 sing-box 执行 `sing-box check`（无 app 包时跳过）。解析失败且首个非空白、非注释字符不是 `{` 时返回「不是 sing-box 配置」；对象内容保留解析错误。校验的是用户配置，不是运行配置；运行配置由 helperd 在启动前另行 check。

| 操作 | 方法 | 写入前的校验 |
|---|---|---|
| 新建本地（空白） | `create`，内容为 `DEFAULT_CONFIG` | 解析 |
| 新建本地（从文件）、导入、拖入文件 | `import` | 解析 |
| 新建远程 | 下载 → `create` | check |
| 编辑名称、来源设置 | `edit` | URL 改变时下载并 check |
| 保存内容 | `write` | check |
| 远程更新 | 下载 → `store_download` | check |
| 复制为新配置 | `duplicate` → `create` | 解析 |

远程配置在创建时下载；下载或校验失败则不创建。

## 预览与校验缓存

- 配置内容的读取、哈希、outline 与摘要计算在后台线程完成；每次刷新中每个配置只读取一次，选中配置的同一份内容用于预览与摘要。刷新序号只允许最新批次回填。
- 选中配置：用 app 包内 sing-box 的 `sing-box schema` 生成 `Schema`，`Schema::outline` 解析出 `Outline`（[ui/preview.md](ui/preview.md)）；解析成功后异步执行 check。
- check 结果按配置 id 缓存，键为内容哈希；内容不变不重跑。缓存只在内存中，不含核心版本。
- 摘要（`Digest { hash, summary }`）：所有配置的 `Outline::summary()`，内容哈希不变则跳过；选中配置取自同批次预览的 outline。摘要不执行 check。

## 远程下载

- 核心状态为 `Started` 时，经 `http://127.0.0.1:<proxy_port>`（helperd 注入的系统代理入站，与系统代理开关无关）下载；失败后直连重试。否则直连。直连不读取系统代理设置。
- 整次下载共用 30 s 超时，含经代理失败后的直连回退；非 2xx 为失败。
- User-Agent：`gpui-box/<GUI 版本> (sing-box <核心版本>)`；核心版本未知时为 `(sing-box)`。
- URL 必须是 http/https 且有主机名。名称留空时取 URL 的主机名。

## 自动更新

`app_state::remote::Updates` 保存正在更新的 id 与 `UpdateError { at, text }`，同 id 不重复启动；`due` 复用 `Remote::due` 选择到期且未在更新中的配置。Model 负责定时器、下载与校验任务、存储调用和界面反馈。

- GUI 启动 5 s 后开始，每 60 s 检查一次。
- 到期条件：`auto_update` 为 true，且距 `max(last_updated, 上次失败时间)` 不少于间隔。
- 间隔：对话框只解析分钟数，空值保存为 0，非法值报错；默认值与下限由 `Remote::interval` 统一处理：0 取 60，非零且小于 15 取 15。
- `Profiles::store_download` 判断内容是否改变；未变不写文件，`last_updated` 照常更新。`remote::should_reload` 只允许内容已变、配置被选中且核心运行中时重载。
- 失败记录在内存（时间、原因），在列表行显示；手动更新失败时另以浮层显示操作与错误原文。
- GUI 未运行时不更新。

## 运行中的配置变更

见 [data-flow.md](data-flow.md#发送-apply-的-gui-事件)。
