# 架构

## 进程

| 进程 | 权限 | 启动方 | 职责 |
|---|---|---|---|
| GUI：`gpui-box`（`crates/app`） | 登录用户 | 用户 | 配置管理、展示、发命令；Windows 上写系统代理 |
| helperd：`gpui-box-helper`（`crates/helperd`） | macOS root；Windows LocalSystem | macOS launchd；Windows SCM 服务 | 核心生命周期、运行配置改写；macOS 上写系统代理和系统 DNS |
| 核心：`sing-box run`（fork 构建） | 同 helperd | helperd | 代理、`api` 服务 |

核心在 macOS 上留在 helperd 的进程组内，在 Windows 上放入 helperd 创建的 Job Object，helperd 退出时核心随之结束。

macOS：

```
GUI ──UDS gRPC gpuibox.helper.v1.Helper──▶ helperd ──fork/exec，同进程组──▶ sing-box run
 │        /var/run/gpui-box/helper.sock       │                                  ▲
 │                                            ├── SCPreferences（系统代理）       │
 │                                            └── SCDynamicStore（系统 DNS）      │
 └──h2c gRPC daemon.StartedService / daemon.ExtendedService，127.0.0.1:<API 端口>，Bearer <secret>────────┘
```

Windows 上 GUI 经命名管道连接 helperd，自己写系统代理；其余相同。两个平台的组件与交互：[external-interactions.drawio](diagrams/external-interactions.drawio)。

## 通道

| 通道 | 协议 | 认证 | 内容 |
|---|---|---|---|
| GUI → helperd | gRPC（`crates/helper-api/proto/helper.proto`）；macOS UDS，Windows 命名管道 | 只接受属主与特权账户：macOS 校验 peer UID，Windows 用管道 DACL（[windows-helper.md](windows-helper.md#管道)） | 开关、会话、状态、工作目录；macOS 另有系统代理状态 |
| GUI → 核心 | gRPC over h2c（`crates/core-client/proto/started_service.proto`、`extended_service.proto`） | Bearer secret | 运行数据 |
| helperd → 核心 | 同上，只调用 `GetVersion` | 同上 | 就绪探测 |

GUI 连接核心的端点与 secret 只取自 helperd 的 `Status.api`。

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

| crate | 职责 |
|---|---|
| `singbox-config` | 配置的 serde 模型；生成运行配置（[runtime-config.md](runtime-config.md)）；按 `sing-box schema` 解析配置结构 |
| `core-client` | StartedService 与 fork 的 ExtendedService 客户端 |
| `helper-api` | Helper 服务的 proto、端点与连接；覆写的转换与校验 |
| `lifecycle` | 核心状态机与中断记录（[lifecycle.md](lifecycle.md)）；系统设置的 journal 与对账、默认 resolver（[system-proxy.md](system-proxy.md)） |
| `helperd` | 进程入口、gRPC 服务、核心启动器、平台系统接口与服务管理 |
| `app-state` | GUI 的逻辑：配置库与远程更新、helperd 连接与 Helper 安装、核心运行数据、事件列表的合并；Windows 的系统代理读写、对账与中断记录 |
| `logfile` | GUI 与 helperd 的按日轮转日志 |
| `winres` | Windows exe 资源生成（`app`、`helperd` 的构建依赖） |
| `app` | GPUI 视图、托盘、`Model`（`app-state` 到视图的映射） |

`app` 以外的 crate 都不依赖 GUI。`lifecycle` 通过 trait 访问进程与系统，测试使用替身：

| trait | 用途 | macOS 实现 | Windows 实现 |
|---|---|---|---|
| `CoreLauncher`、`CoreProcess` | 核心进程 | `helperd`（`SingBox`） | 同左，进程放入 Job Object |
| `SettingsStore` | 系统代理设置 | `helperd`（SCPreferences） | `app-state`（WinINet） |
| `JournalStore` | journal | `state_file::JsonFile` | 同左 |
| `DefaultResolver` | 系统 DNS | `helperd`（SCDynamicStore） | — |

## 数据所有权

| 数据 | 写入方 | 位置 |
|---|---|---|
| 配置库、GUI 设置 | GUI | 用户数据目录：macOS `~/Library/Application Support/gpui-box`，Windows `%APPDATA%\gpui-box`（属主的漫游 AppData） |
| Windows 系统代理 journal | GUI | 用户数据目录 |
| GUI 日志、上次 panic | GUI | 用户日志目录：macOS `~/Library/Logs/gpui-box`，Windows `%LOCALAPPDATA%\gpui-box\Logs` |
| 开关（`switches.json`）、macOS 系统代理 journal | helperd | Helper 状态目录：macOS 只有 root 可访问，Windows 只有 SYSTEM 与 Administrators 可访问 |
| 核心工作目录（运行配置、缓存；配置未指定目录时的 Tailscale 状态与 Taildrop 收到的文件） | helperd、核心 | Helper 状态目录下的 `core/` |
| helperd 与核心日志 | helperd | Helper 日志目录 |

Helper 的目录见 [macos-helper.md](macos-helper.md#标识)、[windows-helper.md](windows-helper.md#标识)。

## 启动配置

核心每次启动的配置只有一个来源：启动时选中的配置文件的当前内容，加上 GUI 设置中的覆写。

- 任何进程都不保存配置或覆写的副本供之后的启动使用，不存在 last-good 快照。
- helperd 每次启动核心时，从属主的用户数据目录读取 `settings.json` 中的选中项与覆写，以及选中的配置文件。目录由安装时登记的属主（macOS UID，Windows SID）确定，不取自任何进程的环境变量。
- helperd 只读该目录，不写入。内置配置的内容在共享代码中，helperd 直接取用。
- GUI 是该目录唯一的写入方，以原子替换写入；配置或覆写写入完成后才请求 helperd 重新核对（[lifecycle.md](lifecycle.md#apply)）。
