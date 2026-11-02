# 架构

## 进程

| 进程 | 二进制 | 权限 | 启动方 | 职责 |
|---|---|---|---|---|
| GUI | `gpui-box`（`crates/app`） | 登录用户 | 用户 | 配置管理、展示、发命令；Windows [系统代理](system-proxy.md#windows) |
| helperd | `gpui-box-helper`（`crates/helperd`） | root；Windows 为 LocalSystem | launchd，`system/dev.gpuibox.helper`，`RunAtLoad` + `KeepAlive`；Windows 为 SCM 服务 `dev.gpuibox.helper`，自动启动、失败重启 | 核心生命周期、运行配置改写、系统代理、系统 DNS（Windows 上不含后两项） |
| 核心 | `sing-box run`（fork 构建） | root；Windows 为 LocalSystem | helperd，子进程，同进程组；Windows 上在 helperd 的 Job Object 内 | 代理、`api` 服务 |

```
GUI ──UDS gRPC gpuibox.helper.v1.Helper──▶ helperd ──fork/exec，同进程组──▶ sing-box run
 │        /var/run/gpui-box/helper.sock       │                                  ▲
 │                                            ├── SCPreferences（系统代理）       │
 │                                            └── SCDynamicStore（系统 DNS）      │
 └──h2c gRPC daemon.StartedService，127.0.0.1:<API 端口>，Bearer <secret>────────┘
```

## 通道

| 通道 | 协议 | 认证 | 内容 |
|---|---|---|---|
| GUI → helperd | gRPC over UDS，`crates/helper-api/proto/helper.proto`；Windows 为命名管道 | socket 0600、属主为安装时的 owner UID；每个连接校验 peer UID ∈ {owner, 0}。Windows：管道 DACL 只允许 owner SID、SYSTEM、Administrators（[windows-helper.md](windows-helper.md#管道)） | 两个开关（`Apply`：启动、替换、停止）、会话（`Session`、`Suspend`）、状态流、系统代理状态流、工作目录 |
| GUI → 核心 | gRPC over h2c，`crates/core-client/proto/started_service.proto` | `authorization: Bearer <secret>` | 流量、出站组、模式、连接、日志、启动时间 |
| helperd → 核心 | 同上，仅 `GetVersion` | 同上 | 就绪探测 |

GUI 访问核心的端点（端口、secret）只来自 helperd 的 `Status.api`，不读运行配置。

## crate

```
app ─┬─▶ app-state ─┬─▶ core-client
     │              ├─▶ helper-api ──▶ singbox-config
     │              ├─▶ lifecycle ──▶ singbox-config（Windows）
     │              └─▶ singbox-config
     ├─▶ helper-api
     └─▶ logfile
helperd ─┬─▶ lifecycle ──▶ singbox-config
         ├─▶ singbox-config
         ├─▶ core-client
         ├─▶ helper-api
         └─▶ logfile
```

| crate | 内容 | 依赖 GUI |
|---|---|---|
| `singbox-config` | 配置的 serde 模型；`rewrite::apply` 生成运行配置（[runtime-config.md](runtime-config.md)）；`outline`：按 `sing-box schema` 解析配置结构 | 否 |
| `core-client` | StartedService 客户端 | 否 |
| `helper-api` | Helper 服务 proto、本地端点 `ENDPOINT` 与连接（UDS；Windows 为命名管道 `\\.\pipe\gpui-box-helper`）；`Overrides` 与 proto 的双向转换及校验 | 否 |
| `lifecycle` | `supervisor`：核心状态机（[lifecycle.md](lifecycle.md)）；`service_settings`、`system_setting`：网络服务设置的 journal 与对账，`proxy`：macOS 系统代理，`dns`：默认 resolver 跟随，`wininet`：Windows 系统代理（[system-proxy.md](system-proxy.md)）；`state_file`：原子 JSON 文件 | 否 |
| `helperd` | 进程入口、gRPC 服务、`SingBox` 启动器、macOS `ScPreferencesStore` 与默认 resolver；Windows 的 SCM 服务、命名管道监听、安装子命令 | 否 |
| `app-state` | 配置库、helperd 连接、Helper 安装、核心运行数据、事件判定、格式化、用户目录（`paths`）；Windows WinINet 读写与本地系统代理对账 | 否 |
| `logfile` | GUI 与 helperd 共用的[日志文件写入](#日志) | 否 |
| `winres` | app 与 helperd 构建脚本共用的 [Windows exe 资源](ui/icons.md#windows-exe-资源)生成（build-dependency） | 否 |
| `app` | GPUI 视图、托盘、`Model`（app-state 到视图的映射） | 是 |

`lifecycle` 以 trait 隔离进程与系统设置：`CoreLauncher`/`CoreProcess`（核心进程）、`SettingsStore`/`JournalStore`（网络服务设置与 journal），测试使用替身实现。macOS 实现：`helperd/src/core.rs`（`SingBox`）、`helperd/src/macos/settings_store.rs`（SCPreferences）、`app-state/src/installer/macos.rs`（osascript、`helper.sh`）。Windows 实现：`helperd/src/windows/`（SCM 服务、安装、目录 DACL）、`helperd/src/pipe.rs`（命名管道）、`app-state/src/installer/windows.rs`（`runas`）、`app-state/src/system_proxy/windows.rs`（WinINet）。`app-state` 仅在 Windows 生产构建中依赖 `lifecycle`；其他平台仅在测试本地对账逻辑时依赖。

## 文件

| 路径 | 属主 | 写入方 | 内容 |
|---|---|---|---|
| `~/Library/Application Support/gpui-box/`：`profiles.json`、`profiles/<id>.json`、`settings.json` | 用户 | GUI | 配置库（[configuration.md](configuration.md#存储)） |
| Windows GUI 数据目录下的 `proxy-journal.json` | 用户 | GUI（app-state） | [WinINet 系统代理恢复记录](system-proxy.md#windows) |
| `~/Library/Logs/gpui-box/app.*.log` | 用户 | GUI | GUI [日志](#日志) |
| `~/Library/Logs/gpui-box/last-panic.txt` | 用户 | GUI panic hook | 上次 panic（[ui/events.md](ui/events.md#事件来源)） |
| `/Library/Application Support/gpui-box/bin/` | root | `helper.sh` | `gpui-box-helper`、`sing-box` |
| `/Library/Application Support/gpui-box/state/`（0700） | root | helperd | `intent.json`（[lifecycle.md](lifecycle.md#意图)）、`proxy-journal.json`（[system-proxy.md](system-proxy.md#设置)） |
| `/Library/Application Support/gpui-box/state/core/`（0700） | root | helperd、核心 | 核心工作目录：`check.json`、`running.json`（0600）、`cache.db` |
| `/Library/Logs/gpui-box/helper.*.log` | root | helperd | helperd [日志](#日志) |
| `/Library/Logs/gpui-box/helper.stderr.log` | root | launchd | helperd 初始化日志之前的 stderr |
| `/Library/LaunchDaemons/dev.gpuibox.helper.plist` | root | `helper.sh` | launchd 任务（[macos-helper.md](macos-helper.md#plist)） |
| `/var/run/gpui-box/helper.sock` | owner，0600 | helperd | GUI 控制面 |

Windows 上 GUI 的数据目录为 `%APPDATA%\gpui-box`，日志目录（含 `last-panic.txt`）为 `%LOCALAPPDATA%\gpui-box\Logs`；helperd 的文件见 [windows-helper.md](windows-helper.md#标识)。

`GPUI_BOX_DATA_DIR` 覆盖 GUI 数据目录。helperd 不读用户目录；配置内容由 GUI 读取后放进 `ApplyRequest.profile`。

## 日志

GUI 与 helperd 使用 `logfile::Daily`，包装 tracing-appender：按 UTC 日界线轮转，分别保留 7 个文件，文件名为 `app.YYYY-MM-DD.log` 与 `helper.YYYY-MM-DD.log`。每次写入前检查当天路径是否存在；文件被外部删除、移走或路径无法访问时，关闭旧句柄，在原路径重新打开或创建并写入。轮转与保留数量由 tracing-appender 处理。重建失败时，本次写入返回错误，后续写入重新检查。

文件由各自进程创建，继承日志目录权限；Windows helperd 以 LocalSystem 重建文件，不修改日志目录 DACL。`install.log` 与 `last-panic.txt` 不使用此写入器。
