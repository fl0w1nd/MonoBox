# 架构

## 进程

| 进程 | 二进制 | 权限 | 启动方 | 职责 |
|---|---|---|---|---|
| GUI | `gpui-box`（`crates/app`） | 登录用户 | 用户 | 配置管理、展示、发命令；Windows 上写系统代理 |
| helperd | `gpui-box-helper`（`crates/helperd`） | macOS root；Windows LocalSystem | macOS launchd `system/dev.gpuibox.helper`（`RunAtLoad`、`KeepAlive`）；Windows SCM 服务 `dev.gpuibox.helper`（自动启动、失败重启） | 核心生命周期、运行配置改写；macOS 上写系统代理和系统 DNS |
| 核心 | `sing-box run`（fork 构建） | 同 helperd | helperd 的子进程：macOS 在 helperd 的进程组内，Windows 在 helperd 的 Job Object 内 | 代理、`api` 服务 |

macOS：

```
GUI ──UDS gRPC gpuibox.helper.v1.Helper──▶ helperd ──fork/exec，同进程组──▶ sing-box run
 │        /var/run/gpui-box/helper.sock       │                                  ▲
 │                                            ├── SCPreferences（系统代理）       │
 │                                            └── SCDynamicStore（系统 DNS）      │
 └──h2c gRPC daemon.StartedService，127.0.0.1:<API 端口>，Bearer <secret>────────┘
```

Windows 上 GUI 经命名管道 `\\.\pipe\gpui-box-helper` 连接 helperd，自己通过 WinINet 写系统代理；其余相同。两个平台的组件与交互：[external-interactions.drawio](diagrams/external-interactions.drawio)。

## 通道

| 通道 | 协议 | 认证 | 内容 |
|---|---|---|---|
| GUI → helperd | gRPC，`crates/helper-api/proto/helper.proto`；macOS 为 UDS，Windows 为命名管道 | macOS：socket 0600，属主为 owner UID，每个连接校验 peer UID ∈ {owner, 0}。Windows：管道 DACL 只允许 owner SID、SYSTEM、Administrators（[windows-helper.md](windows-helper.md#管道)） | 开关（`Apply`）、会话（`Session`、`Suspend`）、状态流、工作目录；macOS 另有系统代理状态流 |
| GUI → 核心 | gRPC over h2c，`crates/core-client/proto/started_service.proto` | `authorization: Bearer <secret>` | 流量、出站组、模式、连接、日志、启动时间 |
| helperd → 核心 | 同上，只调用 `GetVersion` | 同上 | 就绪探测 |

GUI 连接核心的端口和 secret 取自 helperd 的 `Status.api`。

## crate

```
app ─┬─▶ app-state ─┬─▶ core-client
     │              ├─▶ helper-api ──▶ singbox-config
     │              ├─▶ lifecycle ──▶ singbox-config
     │              └─▶ singbox-config
     ├─▶ helper-api
     └─▶ logfile
helperd ─┬─▶ lifecycle
         ├─▶ singbox-config
         ├─▶ core-client
         ├─▶ helper-api
         └─▶ logfile
```

`winres` 是 `app` 与 `helperd` 的 build-dependency。`app` 以外的 crate 都不依赖 GUI。

| crate | 内容 |
|---|---|
| `singbox-config` | 配置的 serde 模型；`rewrite::apply` 生成运行配置（[runtime-config.md](runtime-config.md)）；`outline` 按 `sing-box schema` 解析配置结构 |
| `core-client` | StartedService 客户端 |
| `helper-api` | Helper 服务 proto、本地端点 `ENDPOINT` 与连接；`Overrides` 与 proto 的双向转换及校验 |
| `lifecycle` | `supervisor`：核心状态机（[lifecycle.md](lifecycle.md)）。`service_settings`、`system_setting`：网络服务设置的 journal 与对账；`proxy`、`wininet`：macOS 与 Windows 的系统代理内容；`dns`：默认 resolver（[system-proxy.md](system-proxy.md)）。`state_file`：共用原子文件写入与 JSON 状态文件 |
| `helperd` | 进程入口、gRPC 服务、核心启动器；macOS 的 SCPreferences 与 SCDynamicStore 读写；Windows 的 SCM 服务、命名管道、安装子命令 |
| `app-state` | 配置库、远程更新状态与到期选择、Apply 配置携带规则、退出选择、helperd 连接、Helper 安装、核心运行数据与连接搜索、事件判定、格式化、用户目录与 LAN 地址探测（`paths`）；Windows 的 WinINet 读写与系统代理对账 |
| `logfile` | GUI 与 helperd 的[日志文件](#日志)写入 |
| `winres` | [Windows exe 资源](ui/icons.md#windows-exe-资源)生成 |
| `app` | GPUI 视图、托盘、`Model`（app-state 到视图的映射） |

`crates/app/src/model/` 按职责组织同一个 `Model` 的实现：

| 文件 | 内容 |
|---|---|
| `mod.rs` | 结构体与辅助类型、初始化与订阅、事件与浮层、派生状态、异步工具 |
| `profiles.rs` | 配置列表与选择、CRUD、导入导出、校验任务、远程更新定时器与任务、显示与复制 |
| `preview.rs` | schema 加载、预览与摘要缓存 |
| `helper.rs` | 工作目录、退出与 Apply 接线、开关、核心命令转发、Helper 安装管理与版本比较 |

`app-state::helper::apply_needs_profile` 判断 Apply 是否携带配置，`profiles::quit_choice` 决定退出动作；`remote::Updates` 保存更新状态并选择到期配置。连接搜索位于 `core::connections::Connection::matches`，连接文本位于 `format`。`Model` 保留 GPUI 接线、任务启动、对话框与浮层。LAN 地址由 `paths::lan_ip` 在 Model 启动时获取并缓存，随后每 10 s 在后台执行器重新探测；仅在值变化时更新字段并通知视图。视图只在对应的 LAN 开关开启时读取缓存。

`lifecycle` 通过 trait 访问进程与系统，测试使用替身：

| trait | 用途 | macOS 实现 | Windows 实现 |
|---|---|---|---|
| `CoreLauncher`、`CoreProcess` | 核心进程 | `helperd/src/core.rs`（`SingBox`） | 同左，进程放入 Job Object |
| `SettingsStore`、`JournalStore` | 网络服务设置与 journal | `helperd/src/macos/settings_store.rs`（SCPreferences）、`state_file::JsonFile` | `app-state/src/system_proxy/windows.rs`（WinINet）、`state_file::JsonFile` |
| `DefaultResolver` | 系统 DNS | `helperd/src/macos/dns.rs`（SCDynamicStore） | — |

Helper 的安装与重启：macOS 为 `app-state/src/installer/macos.rs`（osascript、`helper.sh`），Windows 为 `app-state/src/installer/windows.rs`（`runas`）与 `helperd/src/windows/`。

## 文件

macOS：

| 路径 | 属主 | 写入方 | 内容 |
|---|---|---|---|
| `~/Library/Application Support/gpui-box/`：`profiles.json`、`profiles/<id>.json`、`settings.json` | 用户 | GUI | 配置库（[configuration.md](configuration.md#存储)） |
| `~/Library/Logs/gpui-box/app.*.log` | 用户 | GUI | GUI [日志](#日志) |
| `~/Library/Logs/gpui-box/last-panic.txt` | 用户 | GUI panic hook | 上次 panic（[ui/events.md](ui/events.md#事件来源)） |
| `/Library/Application Support/gpui-box/bin/` | root | `helper.sh` | `gpui-box-helper`、`sing-box` |
| `/Library/Application Support/gpui-box/state/`（0700） | root | helperd | `intent.json`（[lifecycle.md](lifecycle.md#意图)）、`proxy-journal.json`（[system-proxy.md](system-proxy.md#设置)） |
| `/Library/Application Support/gpui-box/state/core/`（0700） | root | helperd、核心 | 核心工作目录：`check.json`、`running.json`（0600）、`cache.db` |
| `/Library/Logs/gpui-box/helper.*.log` | root | helperd | helperd [日志](#日志) |
| `/Library/Logs/gpui-box/helper.stderr.log` | root | launchd | helperd 初始化日志之前的 stderr |
| `/Library/LaunchDaemons/dev.gpuibox.helper.plist` | root | `helper.sh` | launchd 任务（[macos-helper.md](macos-helper.md#plist)） |
| `/var/run/gpui-box/helper.sock` | owner，0600 | helperd | GUI 控制面 |

Windows：GUI 数据目录为 `%APPDATA%\gpui-box`，另含 `proxy-journal.json`（[系统代理](system-proxy.md#windows)）；GUI 日志目录（含 `last-panic.txt`）为 `%LOCALAPPDATA%\gpui-box\Logs`。helperd 的文件见 [windows-helper.md](windows-helper.md#标识)。

`GPUI_BOX_DATA_DIR` 覆盖 GUI 数据目录。helperd 不读用户目录；配置内容由 GUI 读取后放进 `ApplyRequest.profile`。

## 日志

GUI 与 helperd 使用 `logfile::Daily`（包装 tracing-appender）：按 UTC 日界线轮转，各保留 7 个日期文件，文件名为 `app.YYYY-MM-DD.log`、`helper.YYYY-MM-DD.log`。打开日志文件时只清理符合 `<prefix>.YYYY-MM-DD.log` 的日期文件，保留最新 7 个，不清理 `helper.stderr.log`。每次写入前检查当天的文件路径；日期变化时重新打开并清理旧日志；文件不存在或不可访问时关闭旧句柄，在原路径重新创建；创建失败时本次写入返回错误，下次写入重新检查。文件继承日志目录的权限。`install.log` 与 `last-panic.txt` 不使用此写入器。
