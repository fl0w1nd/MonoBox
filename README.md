<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="crates/app/assets/logo/app-dark.svg">
  <img src="crates/app/assets/logo/app.svg" width="112" alt="MonoBox 图标">
</picture>

# MonoBox

基于 [GPUI](https://github.com/zed-industries/gpui) 的 sing-box 桌面客户端，支持 macOS 与 Windows

[![Release](https://img.shields.io/github/v/release/fl0w1nd/MonoBox?label=release&color=1f6feb)](https://github.com/fl0w1nd/MonoBox/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/fl0w1nd/MonoBox/total?label=downloads&color=2ea043)](https://github.com/fl0w1nd/MonoBox/releases)
[![CI](https://img.shields.io/github/actions/workflow/status/fl0w1nd/MonoBox/ci.yml?branch=main&label=CI)](https://github.com/fl0w1nd/MonoBox/actions/workflows/ci.yml)
[![License](https://img.shields.io/badge/license-GPL--3.0--or--later-blue)](LICENSE)
[![Last commit](https://img.shields.io/github/last-commit/fl0w1nd/MonoBox?label=last%20commit)](https://github.com/fl0w1nd/MonoBox/commits/main)

[![macOS](https://img.shields.io/badge/macOS_13+-Apple_Silicon-555555?logo=apple&logoColor=white)](https://github.com/fl0w1nd/MonoBox/releases/latest)
[![Windows](https://img.shields.io/badge/Windows_10+-x86__64_|_ARM64-0078D4)](https://github.com/fl0w1nd/MonoBox/releases/latest)
[![Rust](https://img.shields.io/badge/Rust-GPUI-b7410e?logo=rust&logoColor=white)](Cargo.toml)
[![sing-box core](https://img.shields.io/badge/dynamic/regex?url=https%3A%2F%2Fraw.githubusercontent.com%2Ffl0w1nd%2FMonoBox%2Fmain%2F.github%2Fworkflows%2Fbuild.yml&search=SING_BOX_VERSION%3A%20(.%2B)&replace=%241&label=sing-box%20core&color=8250df)](https://github.com/fl0w1nd/sing-box/releases)

[下载](https://github.com/fl0w1nd/MonoBox/releases/latest) · [功能](#功能) · [安装](#安装) · [内核](#内核) · [更新日志](CHANGELOG.md) · [设计文档](docs/README.md)

</div>

> [!IMPORTANT]
> 本项目由个人不定期维护，不接受功能需求，仅处理缺陷类 [Issue](https://github.com/fl0w1nd/MonoBox/issues)。

## 预览

截图中的节点、订阅与流量均为演示数据。

<details open>
<summary><b>macOS</b></summary>
<br>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/screenshots/macos-overview-dark.webp">
  <img src="docs/assets/screenshots/macos-overview.webp" alt="macOS 概览页">
</picture>

| 策略组 | 连接 |
|:---:|:---:|
| <img src="docs/assets/screenshots/macos-proxies.webp" alt="macOS 策略组页"> | <img src="docs/assets/screenshots/macos-connections.webp" alt="macOS 连接页"> |
| **DNS** | **配置** |
| <img src="docs/assets/screenshots/macos-dns.webp" alt="macOS DNS 页"> | <img src="docs/assets/screenshots/macos-profiles.webp" alt="macOS 配置页"> |

</details>

<details>
<summary><b>Windows</b></summary>
<br>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/screenshots/windows-overview-dark.webp">
  <img src="docs/assets/screenshots/windows-overview.webp" alt="Windows 概览页">
</picture>

| 策略组 | 连接 |
|:---:|:---:|
| <img src="docs/assets/screenshots/windows-proxies.webp" alt="Windows 策略组页"> | <img src="docs/assets/screenshots/windows-connections.webp" alt="Windows 连接页"> |
| **DNS** | **配置** |
| <img src="docs/assets/screenshots/windows-dns.webp" alt="Windows DNS 页"> | <img src="docs/assets/screenshots/windows-profiles.webp" alt="Windows 配置页"> |

</details>

## 功能

代理能力由[内核](#内核)提供，规则、节点与 DNS 以配置文件为准；MonoBox 负责管理配置、控制内核运行与展示状态。

- **原生配置**：直接使用 sing-box JSON 配置，支持本地文件与远程链接，远程配置可自动更新。
- **覆写**：在「网络」页设置端口、虚拟网卡、DNS 缓存等选项，运行时覆盖配置中的对应项，不修改原文件。
- **实时查看**：流量、连接、DNS 查询与日志。
- **策略组**：切换节点与测速。
- **平台外观**：macOS 与 Windows 采用各自的界面风格，支持浅色与深色主题、菜单栏与托盘操作。
- **Agent 接口**：供 AI Agent 查询状态与诊断网络，默认关闭。
- **备份恢复与应用内更新**。

界面语言为简体中文。

## 安装

从 [Releases](https://github.com/fl0w1nd/MonoBox/releases/latest) 下载对应平台的安装包：

| 平台 | 系统要求 | 安装包 | 免安装 |
|---|---|---|---|
| macOS（Apple Silicon） | macOS 13 或更新版本 | `macos-arm64.dmg` | `macos-arm64.tar.gz` |
| Windows（x86_64） | Windows 10 或更新版本 | `windows-x86_64-setup.exe` | `windows-x86_64.zip` |
| Windows（ARM64） | Windows 10 或更新版本 | `windows-aarch64-setup.exe` | `windows-aarch64.zip` |

> [!NOTE]
> macOS 版本暂无 Apple 公证，Windows 版本暂无代码签名，首次打开会被系统拦截。暂无 Linux、Android 版本的开发规划。

**macOS**：将 `MonoBox.app` 拖入「应用程序」后，在终端执行以下命令再打开。

```bash
xattr -dr com.apple.quarantine /Applications/MonoBox.app
```

**Windows**：SmartScreen 拦截时，点击「更多信息」，再点击「仍要运行」。

每个版本附带 `SHA256SUMS`，可用于校验安装包。首次使用需按提示安装 MonoBox Helper（需要管理员权限），Windows 安装程序会自动安装。

## 内核

MonoBox 内置基于 [sing-box](https://github.com/SagerNet/sing-box) 修改的内核，在跟随上游的基础上增加功能。

- 仓库：[fl0w1nd/sing-box](https://github.com/fl0w1nd/sing-box)
- 内置版本：[![内置内核版本](https://img.shields.io/badge/dynamic/regex?url=https%3A%2F%2Fraw.githubusercontent.com%2Ffl0w1nd%2FMonoBox%2Fmain%2F.github%2Fworkflows%2Fbuild.yml&search=SING_BOX_VERSION%3A%20(.%2B)&replace=%241&label=&color=8250df)](https://github.com/fl0w1nd/sing-box/releases)

完全兼容同版本的原版内核，原版配置无需修改即可使用。与原版的不同：

- **订阅源（Outbound Provider）**：从远程订阅加载节点，运行时更新，无需重启核心；支持 sing-box JSON、分享链接、SSD 与 Clash / Mihomo YAML。
- **策略组引用订阅源**：Selector 与 URLTest 可直接使用订阅源中的节点，并按正则包含或排除。
- **统一延迟**：测速结果不计入建立连接的时间，与 Mihomo 的 `unified-delay` 相同。
- **嗅探覆盖目标地址**：恢复 `sniff` 的 `override_destination`，由代理服务器解析嗅探到的域名；另有 `override_direct` 用于直连出站。
- **DNS 查询日志**：记录每次查询的来源、命中规则、上游应答与耗时，可落盘，支持筛选与统计。
- **主动 DNS 查询**：以运行中的 DNS 规则查询域名，返回完整的处理过程。
- **Tailscale 强制中继**：运行时切换为仅经 DERP 中继访问设备。
- **TCP Keepalive**：初始间隔由 5 分钟改为 15 秒，避免空闲连接被运营商 NAT 静默断开。
- **Web 面板**：默认下载 [fl0w1nd/sing-box-dashboard](https://github.com/fl0w1nd/sing-box-dashboard) 的构建。
- **ExtendedService**：为图形客户端提供上述功能的独立 gRPC 服务，上游的 `StartedService` 保持不变。

用法见内核仓库的[配置文档](https://github.com/fl0w1nd/sing-box/blob/dev/docs/configuration/index.zh.md)。

> [!WARNING]
> 部分特性会随实际情况或需求调整，不保证一直存在。

## 反馈

在 [Issues](https://github.com/fl0w1nd/MonoBox/issues) 报告缺陷，请附上 MonoBox 与系统版本、复现步骤和相关日志。日志与诊断报告可能包含访问过的域名，提交前请检查并移除敏感信息。

## 许可

- MonoBox：[GPL-3.0-or-later](LICENSE)。
- 内核：[GPL-3.0-or-later](https://github.com/fl0w1nd/sing-box/blob/dev/LICENSE)，其中订阅转换部分移植自 [Sub-Store](https://github.com/sub-store-org/Sub-Store)，适用 [AGPL-3.0](https://github.com/fl0w1nd/sing-box/blob/dev/provider/remote/subscription/NOTICE)。
- 国旗图稿：[Twemoji](https://github.com/jdecked/twemoji)，[CC BY 4.0](https://github.com/jdecked/twemoji/blob/v17.0.3/LICENSE-GRAPHICS)。

## 致谢

- [sing-box](https://github.com/SagerNet/sing-box)
- [GPUI](https://github.com/zed-industries/gpui) 与 [gpui-kit](https://github.com/longbridge/gpui-kit)
- [Sub-Store](https://github.com/sub-store-org/Sub-Store)
