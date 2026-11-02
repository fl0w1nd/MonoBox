# 文档

`design/` 描述当前实现，行为变更时同步修改；`design/ui/` 为界面规格。

## design

| 文档 | 内容 |
|---|---|
| [architecture.md](design/architecture.md) | 进程、通道、crate、文件位置 |
| [data-flow.md](design/data-flow.md) | 数据形态、启动时序、GUI 内部数据流、运行期 RPC |
| [lifecycle.md](design/lifecycle.md) | 核心状态机、开关与 `Apply`、意图、helperd 启停、GUI 连接 |
| [runtime-config.md](design/runtime-config.md) | 运行配置改写规则 |
| [system-proxy.md](design/system-proxy.md) | 系统代理的 journal、恢复与对账；系统 DNS 默认 resolver |
| [configuration.md](design/configuration.md) | 配置库、写入路径与校验、远程下载、自动更新 |
| [macos-helper.md](design/macos-helper.md) | Helper 的标识、launchd 任务、安装与卸载 |
| [windows-helper.md](design/windows-helper.md) | Windows 上 Helper 的标识、SCM 服务、命名管道、Job Object、安装与卸载 |

## design/diagrams

`.drawio` 文件用 draw.io 打开。

| 文件 | 内容 |
|---|---|
| [core-states.drawio](design/diagrams/core-states.drawio) | 核心状态机与钩子 |
| [sequences.md](design/diagrams/sequences.md) | 打开、换配置、停止的时序（macOS） |
| [proxy-ownership.drawio](design/diagrams/proxy-ownership.drawio) | 系统代理：每个网络服务的归属 |
| [external-interactions.drawio](design/diagrams/external-interactions.drawio) | GUI、helperd、核心与系统设置的交互，macOS 与 Windows |

## design/ui

| 文档 | 内容 |
|---|---|
| [shell.md](design/ui/shell.md) | 窗口、侧栏、页头、浮层、托盘 |
| [components.md](design/ui/components.md) | 颜色、控件、数字格式、动画 |
| [overview.md](design/ui/overview.md) | 概览 |
| [proxies.md](design/ui/proxies.md) | 代理 |
| [connections.md](design/ui/connections.md) | 连接 |
| [logs.md](design/ui/logs.md) | 日志 |
| [profiles.md](design/ui/profiles.md) | 配置 |
| [preview.md](design/ui/preview.md) | 配置预览 |
| [network.md](design/ui/network.md) | 网络页 |
| [core.md](design/ui/core.md) | 核心页 |
| [system.md](design/ui/system.md) | 系统页 |
| [events.md](design/ui/events.md) | 事件 |
| [icons.md](design/ui/icons.md) | 图标 |

## development

| 文档 | 内容 |
|---|---|
| [build.md](development/build.md) | 构建、升级 gpui、更换核心 |
| [windows-validation.md](development/windows-validation.md) | Windows 虚拟机验证环境 |
