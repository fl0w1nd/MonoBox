# 文档

`design/` 描述长期成立的架构边界与行为契约；实现细节以代码为准。

## design

| 文档 | 内容 |
|---|---|
| [architecture.md](design/architecture.md) | 进程、通道、crate、文件位置 |
| [data-flow.md](design/data-flow.md) | 数据形态、GUI 内部数据流、运行期 RPC、GUI 发往 helperd 的请求 |
| [lifecycle.md](design/lifecycle.md) | 核心状态机、GUI 的开关、helperd 的命令与启停、GUI 连接 |
| [runtime-config.md](design/runtime-config.md) | 运行配置改写规则 |
| [system-proxy.md](design/system-proxy.md) | 系统代理的 journal、恢复与对账；系统 DNS 默认 resolver |
| [configuration.md](design/configuration.md) | 配置库、写入路径与校验、远程下载、自动更新 |
| [macos-helper.md](design/macos-helper.md) | Helper 的标识、launchd 任务、安装与卸载 |
| [windows-helper.md](design/windows-helper.md) | Windows 上 Helper 的标识、SCM 服务、命名管道、Job Object、安装与卸载 |
| [ui.md](design/ui.md) | 界面的跨页面行为约定 |
| [distribution.md](design/distribution.md) | 发布资产、更新渠道与清单格式、应用内更新、Windows 安装程序 |

## design/diagrams

`.drawio` 文件用 draw.io 打开。

| 文件 | 内容 |
|---|---|
| [core-states.drawio](design/diagrams/core-states.drawio) | 核心状态机与钩子 |
| [sequences.md](design/diagrams/sequences.md) | 启动、换配置、停止的时序（macOS） |
| [proxy-ownership.drawio](design/diagrams/proxy-ownership.drawio) | 系统代理：每个网络服务的归属 |
| [external-interactions.drawio](design/diagrams/external-interactions.drawio) | GUI、helperd、核心与系统设置的交互，macOS 与 Windows |
