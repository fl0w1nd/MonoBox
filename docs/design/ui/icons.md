# 图标

## 来源

| 来源 | 注册位置 | 内容 |
|---|---|---|
| 应用自绘（`AppIcon`） | `crates/app/src/assets.rs` 的 `app_icons!`；文件 `crates/app/assets/icons/<name>.svg` | 侧栏 8 个（overview、connections、logs、proxies、profiles、core、system、about）；download、upload、local-profile、export、choose-file |
| Lucide（gpui-kit 自带） | `gpui_kit::assets::Assets` | 组件默认图标 |
| Lucide（补充） | `assets.rs` 的 `ExtraIcons` | Zap、Search、Network（侧栏「网络」）、Cable、Route、Layers、Server、Globe、Cloud 等 |

## 自绘规格

- `viewBox="0 0 16 16"`，`fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"`；实心小点用 `fill="currentColor" stroke="none"`。
- GPUI 将 SVG 栅格化为单色 alpha 遮罩再着色，只保留形状。允许的元素：`path`、`line`、`polyline`、`polygon`、`rect`、`circle`、`ellipse`。禁止：`text`、`filter`、`mask`、`clipPath`、渐变、`<style>`、`transform`。
- 显示尺寸 12–16 pt（Retina 24–32 设备像素），少数为 36 pt 着色方块。14 pt 下：最小间隙约 1.5 单位，四周留白约 1 单位，坐标落在 0.5 网格。
- 风格与侧栏图标一致：接近 SF Symbols Regular；线宽、圆角（约 1.5–2）、光学大小统一。
- 侧栏显示 16 pt，文字 14 pt。

## 应用图标

文件在 `crates/app/assets/logo/`，不受上节自绘规格约束。

图形是正面斜投影的方盒：后方正方形向右下偏移得到前方正方形，可见顶面、左面、正面框（右竖条、下横条）和开口内的 L 形内壁。尺寸（1024 画布）：

| 量 | 值 |
|---|---|
| 图形 | 640 × 640，居中（192–832） |
| 进深（前后正方形的偏移） | 144 |
| 顶面、左面、正面框的宽度 | 144 |
| 内壁厚度 | 112 |
| 内壁与正面框之间的缝 | 48 |

| 文件 | 用途 | 规格 |
|---|---|---|
| `AppIcon.icon/` | Dock、Finder（Icon Composer 格式） | 四层：顶面 `#93C5FD`、左面 `#3B82F6`、内壁 `#1D4ED8`、正面框（右 `#60A5FA`、下 `#2563EB`）；底色亮 `#F4F6FA`、暗 `#15171C` |
| `app.svg`、`app-dark.svg` | 关于页（按主题明暗选择）；`app.svg` 另作 Windows 托盘和 exe、窗口图标 | 同上图形加圆角底板，显示 72 pt；Windows 托盘栅格化为 32 px，不留边；exe 和窗口图标由 `crates/app/build.rs` 生成 16、20、24、32、40、48、64、128、256 px 的 ICO，嵌入资源 ID 1，GPUI 从此资源设置窗口类图标 |
| `menubar.svg` | macOS 托盘 | 16×16 模板图像（黑色 + alpha）；面与面之间 0.8 单位缝。托盘用 resvg 栅格化为 36 px（显示 18 pt），图形 26 px（13 pt），四周各留 5 px。方形轮廓占满边界，比相邻的圆形、不规则图标显大，因此小于 16 pt |

托盘图标在核心运行中时不透明，其余状态为 35% 不透明度。打包时编译 `AppIcon.icon`：[../../development/build.md](../../development/build.md#macos)。

## Windows exe 资源

`crates/winres` 供 app 与 helperd 的构建脚本共用，生成并编译 `.rc`。app 的图标与 `VERSIONINFO` 写入同一个资源文件；helper 只包含 `VERSIONINFO`。Windows 主机使用 embed-resource，非 Windows 主机交叉编译使用 llvm-rc，非 Windows 目标不生成资源。

| exe | FileDescription / ProductName | InternalName | OriginalFilename |
|---|---|---|---|
| gpui-box.exe | gpui-box | gpui-box | gpui-box.exe |
| gpui-box-helper.exe | GPUI-Box Helper | gpui-box-helper | gpui-box-helper.exe |

任务管理器的应用分组名取自 `FileDescription`。`FileVersion`、`ProductVersion` 的字符串值为各 crate 的 `CARGO_PKG_VERSION` 原文，数字值为主版本、次版本、修订版本、0 四段。字符串表使用 `040904B0`（英语（美国）、Unicode），Translation 为 `0x0409, 1200`。sing-box.exe 的资源不由这些构建脚本生成。
