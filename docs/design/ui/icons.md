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
