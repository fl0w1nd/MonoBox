# 界面

`app` 只做展示。判定逻辑（事件、托盘菜单内容、配置预览）在 `app-state` 与 `singbox-config` 中，有单元测试。布局、配色、尺寸与文案以代码为准。

## 窗口与退出

- 关闭窗口后应用继续运行：macOS 留在菜单栏，Windows 留在通知区域。退出经托盘、macOS 应用菜单或 ⌘Q。
- 核心运行中退出时按 `Settings.quit` 处理：`ask` 显示对话框，可选立即停止、在后台保持运行或取消，并可记住选择。处理规则见 [lifecycle.md](lifecycle.md#gui-连接)。
- Windows 在当前登录会话内只运行一个 GUI 实例：后续实例请求首实例显示窗口后退出，请求失败时启动失败。

## 开关

系统代理、虚拟网卡两个开关位于页头和托盘菜单，任一为开时核心运行（[lifecycle.md](lifecycle.md#apply)）。开关取自 helperd 的 `Status.switches`，GUI 不保存。核心运行中清空工作目录时，先关闭两个开关。

## 结果与异常

| 类型 | 呈现 |
|---|---|
| 用户操作的结果 | 浮层。失败常驻，显示操作名与错误原文，可复制；成功只在安装、更新、卸载、重启 Helper 时显示 |
| 核心启动失败、替换失败、崩溃（`Fatal`） | 所有页面顶部的失败横幅，托盘图标带标记。关闭横幅调用 `ClearError`，不启停核心，不改开关 |
| 系统代理被其他程序修改、系统代理出错（无论开关状态） | 系统代理开关（页头、托盘）标出，托盘图标带标记 |
| 已结束的中断（[lifecycle.md](lifecycle.md#中断记录)） | 事件。标题栏的事件列表，按结束时间从新到旧，显示起止时间与持续时长；没有级别，不可关闭。未读数为上次打开列表时最新事件之后结束的事件数，该位置保存在 `settings.json` |
| GUI 上次运行时崩溃 | 系统页 |

用户切换系统代理开关引起的错误立即显示在该操作的浮层；之后是否记入中断见 [lifecycle.md](lifecycle.md#中断记录)。

## 设置的生效

网络页的设置写入 `settings.json` 的 `overrides`，随每次 `Apply` 发送（[runtime-config.md](runtime-config.md)）；哪些修改立即发送 `Apply` 见 [data-flow.md](data-flow.md#发送-apply-的-gui-事件)。运行中的实际值（`Status.overrides`、`Status.tun`）与设置不同时，界面同时显示运行中的值。

## 配置预览

预览的分类、字段与引用由 app 包内 sing-box 的 `sing-box schema` 推导（`singbox_config::outline`），不按协议手写。没有 schema 时不显示预览。

## 托盘

菜单内容与图标状态由 `app-state` 生成，两个平台同源。图标在核心运行时为实色，否则淡化；核心失败、Helper 不可用或系统代理有问题时带标记。macOS 使用原生菜单，Windows 使用 GPUI 自绘的弹出窗口。

## 无障碍

需要被 UIA 测试的元素声明角色与名称：图标按钮用 `accessibility_label`，输入框用 `aria_label`，自绘控件声明对应角色（如下拉触发器为 `ComboBox`）。gpui-component 组件自带角色。
