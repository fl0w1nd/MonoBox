# 系统页

实现：`crates/app/src/view/system.rs`。设置卡片：GPUI-Box Helper（天蓝）、退出（琥珀）、菜单栏（蓝，Windows 上为托盘）、日志（青绿）。安装流程见 [../macos-helper.md](../macos-helper.md)、[../windows-helper.md](../windows-helper.md#安装)；未安装时的概览安装卡片见 [overview.md](overview.md#安装卡片)。

## GPUI-Box Helper

- 标题右侧状态胶囊：

| `Connection` | 文字 | 颜色 |
|---|---|---|
| `Connecting` | 连接中… | 灰 |
| `NotInstalled` | 未安装 | 灰 |
| `Unreachable` | 未连接 | 红 |
| `Connected` | 运行中 | 绿 |

- 行：「Helper 版本」（`GetInfo.version`；已安装的 helperd 与 app 包内不同时附「可更新」）、「安装位置」（`/Library/Application Support/gpui-box/bin`；Windows 上为 `%ProgramFiles%\gpui-box\bin` 的完整路径；等宽）。
- 没有随应用提供的 Helper 文件时显示 `installer::NOT_SHIPPED`：macOS 为「未从 gpui-box.app 启动」，Windows 为「gpui-box.exe 所在目录没有 helper 目录」。概览安装卡片共用此状态来源；安装、重启与卸载按钮禁用。
- 操作行：

| 按钮 | 条件 | 样式 | 动作 |
|---|---|---|---|
| 安装 | `NotInstalled` | 主色 | `helper.sh install`（管理员授权）；Windows 上为 `gpui-box-helper.exe install`（UAC） |
| 更新 | 非 `NotInstalled`，helperd 或核心可更新 | 主色 | 同上 |
| 重新安装 | 非 `NotInstalled`，无更新 | 描边 | 同上 |
| 重启 | 非 `NotInstalled` | 描边 | [macOS 重启](../macos-helper.md#helpersh)／[Windows 重启](../windows-helper.md#重启)（管理员授权） |
| 卸载… | 非 `NotInstalled` | 淡红描边 | `helper.sh uninstall`；Windows 上为 `gpui-box-helper.exe uninstall`（保留状态和日志） |

- `Connecting` 期间所有操作按钮禁用；`Unreachable` 保留更新／重新安装、重启与卸载操作。
- 执行中的操作按钮为加载态，所有操作按钮禁用；用户取消授权对话框（或 UAC 对话框）时无提示；完成后以浮层报告，并重新比较二进制。失败操作名称为「安装／重新安装／更新／卸载／重启 GPUI-Box Helper」，含 `NOT_SHIPPED` 路径；成功文字与浮层交互见 [shell.md](shell.md#浮层)。断连事件判定见 [events.md](events.md#事件来源)。
- 核心随 Helper 一起安装和更新，只有一个按钮。

## 退出

| 行 | 控件 | 写入 |
|---|---|---|
| 核心运行时 | 分段控件「询问」「立即停止」「在后台保持运行」 | `settings.json` 的 `quit`：`ask`、`stop`、`keep`（[shell.md](shell.md#退出)） |

## 菜单栏

macOS 上标题为「菜单栏」，Windows 上为「托盘」，不含实时速率一行。

| 行 | 控件 | 写入 |
|---|---|---|
| 实时速率 | 分段控件「不显示」「上下行」「合计」 | `settings.json` 的 `menu_bar_rate`：`off`、`split`、`total`（[shell.md](shell.md#图标)） |
| 策略组当前节点 | 开关，默认开 | `settings.json` 的 `tray_selection`：菜单中策略组行尾是否显示选中节点（[shell.md](shell.md#菜单)） |

## 日志

| 行 | 路径 | 按钮 |
|---|---|---|
| 应用 | `~/Library/Logs/gpui-box`；Windows 上为 `%LOCALAPPDATA%\gpui-box\Logs`，显示完整路径 | 显示（Finder 或资源管理器打开） |
| Helper 与内核 | `/Library/Logs/gpui-box`；Windows 上为 `%ProgramData%\gpui-box\Logs` 的完整路径 | 显示 |
