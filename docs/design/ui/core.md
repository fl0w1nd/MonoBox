# 核心页

实现：`crates/app/src/view/core.rs`。两张设置卡片（[components.md](components.md)），图标色：sing-box 天蓝、工作目录琥珀。

## sing-box

| 行 | 内容 |
|---|---|
| 版本 | 已连接且 `Status.core_version` 非空时显示该值；为空且已安装核心与包内一致时回落到包内版本，否则为「—」。未连接：app 包内核心版本 +「（内置）」，包内版本未知时为「—」。已安装的核心与 app 包内不同时，左侧显示「可更新到 <版本>」（版本相同时为「可更新」）。更新操作在系统页 |
| 数据大小 | `GetWorkingDirectory.size`；读取中为「…」；未连接为「Helper 未连接」；错误为红字原文 |

## 工作目录

- 路径：`/Library/Application Support/gpui-box/state/core`（root 0700）。大小和清空经 helperd（`GetWorkingDirectory`、`CleanWorkingDirectory`）。
- 「清空…」（淡红描边，垃圾桶图标）：确认对话框。核心停止时：标题「清空工作目录？」，确定「清空」；核心运行中：标题「核心正在运行」，确定「停止并清空」（先发送两个开关皆关的 `Apply`，再清空）。说明「清空节点选择、规则集等缓存，不可撤销」。
