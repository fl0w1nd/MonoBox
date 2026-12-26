# 架构

## 进程

| 进程 | 权限 | 启动方 | 职责 |
|---|---|---|---|
| GUI：`monobox`（`crates/app`） | 登录用户 | 用户 | 配置管理、展示、发命令；Windows 上写系统代理 |
| helperd：`monobox-helper`（`crates/helperd`） | macOS root；Windows LocalSystem | macOS launchd；Windows SCM 服务 | 核心生命周期、运行配置改写；macOS 上写系统代理和系统 DNS |
| 核心：`sing-box run`（增强版内核） | 同 helperd | helperd | 代理、`api` 服务 |

核心在 macOS 上留在 helperd 的进程组内，在 Windows 上放入 helperd 创建的 Job Object，helperd 退出时核心随之结束。

macOS：

```
GUI ──UDS gRPC monobox.helper.v1.Helper──▶ helperd ──fork/exec，同进程组──▶ sing-box run
 │        /var/run/monobox/helper.sock        │                                  ▲
 │                                            ├── SCPreferences（系统代理）       │
 │                                            └── SCDynamicStore（系统 DNS）      │
 └──h2c gRPC daemon.StartedService / daemon.ExtendedService，127.0.0.1:<API 端口>，Bearer <secret>────────┘
```

Windows 上 GUI 经命名管道连接 helperd，自己写系统代理；其余相同。两个平台的组件与交互：[external-interactions.drawio](diagrams/external-interactions.drawio)。

## 通道

| 通道 | 协议 | 认证 | 内容 |
|---|---|---|---|
| GUI → helperd | gRPC（`crates/helper-api/proto/helper.proto`）；macOS UDS，Windows 命名管道 | 只接受属主与特权账户：macOS 校验 peer UID，Windows 用管道 DACL（[windows-helper.md](windows-helper.md#管道)） | 启停核心、会话、状态、运行配置、工作目录；macOS 另有系统代理请求与系统设置状态 |
| GUI → 核心 | gRPC over h2c（`crates/core-client/proto/started_service.proto`、`extended_service.proto`） | Bearer secret | 运行数据 |
| helperd → 核心 | 同上，只调用 `GetVersion` | 同上 | 就绪探测 |
| Agent → GUI | HTTP（[agent-service.md](agent-service.md)），默认关闭 | Bearer 访问密钥 | 核心运行数据、配置与设置、配置校验、修改配置与创建备份、随包文档、JSON Schema |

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
| `singbox-config` | 配置的 serde 模型；生成运行配置（[runtime-config.md](runtime-config.md)） |
| `core-client` | StartedService 与增强版内核的 ExtendedService 客户端 |
| `helper-api` | Helper 服务的 proto、端点与连接；覆写的转换与校验 |
| `lifecycle` | 核心状态机（[lifecycle.md](lifecycle.md)）；运行配置的端口冲突与 DNS 地址检查，端口占用检查；系统代理的写入与清除，默认 resolver（[system-proxy.md](system-proxy.md)） |
| `helperd` | 进程入口、gRPC 服务、核心启动器、平台系统接口与服务管理 |
| `app-state` | GUI 的逻辑：配置库与远程更新、配置校验、按 `sing-box schema` 解析配置结构、随包文档的查询、Agent 服务（[agent-service.md](agent-service.md)）、helperd 连接与 Helper 安装、核心运行数据、系统设置的当前问题；Windows 的系统代理读写 |
| `logfile` | GUI 与 helperd 的按日轮转日志 |
| `winres` | Windows exe 资源生成（`app`、`helperd` 的构建依赖） |
| `app` | GPUI 视图、托盘、`Model`（`app-state` 到视图的映射） |

`app` 以外的 crate 都不依赖 GUI。`lifecycle` 通过 trait 访问进程与系统，测试使用替身：

| trait | 用途 | macOS 实现 | Windows 实现 |
|---|---|---|---|
| `CoreLauncher`、`CoreProcess` | 核心进程 | `helperd`（`SingBox`） | 同左，进程放入 Job Object |
| `SettingsStore` | 系统代理设置 | `helperd`（SCPreferences） | `app-state`（WinINet） |
| `DefaultResolver` | 系统 DNS | `helperd`（SCDynamicStore） | — |

## 数据所有权

| 数据 | 写入方 | 位置 |
|---|---|---|
| 配置库、GUI 设置（含开关） | GUI | 用户数据目录：macOS `~/Library/Application Support/monobox`，Windows `%APPDATA%\monobox`（属主的漫游 AppData） |
| Windows 系统代理端口记录 | GUI | 用户数据目录 |
| GUI 日志、上次 panic | GUI | 用户日志目录：macOS `~/Library/Logs/monobox`，Windows `%LOCALAPPDATA%\monobox\logs` |
| macOS 系统代理端口记录 | helperd | Helper 状态目录：macOS 只有 root 可访问，Windows 只有 SYSTEM 与 Administrators 可访问 |
| 核心工作目录（运行配置；配置未指定路径时的缓存文件；配置未指定目录时的 Tailscale 状态与 Taildrop 收到的文件；DNS 查询日志） | helperd、核心 | Helper 状态目录下的 `core/` |
| Helper 日志 | helperd | Helper 日志目录 |
| 核心日志 | helperd | Helper 日志目录下的 `core/` |

Helper 的目录见 [macos-helper.md](macos-helper.md#标识)、[windows-helper.md](windows-helper.md#标识)。

## 启动配置

核心每次启动的配置只有一个来源：GUI 读取的选中配置文件的当前内容，加上 GUI 设置中的覆写。

- 只有 GUI 读写用户数据目录。GUI 在每个 `StartCore` 中发送这一刻读取的配置（[data-flow.md](data-flow.md#gui-发往-helperd-的请求)）。
- helperd 不保存配置：请求只用于这一次启动。工作目录中的运行配置只供本次运行的核心读取。
- 不存在 last-good 快照，启动失败不退回之前的配置。

helperd 不读取用户目录：它以 root 或 SYSTEM 运行，读取普通用户可写的目录时，符号链接可以让它读取只有特权账户可读的文件。核心只在有 GUI 会话时启动，需要配置时 GUI 总在场。
