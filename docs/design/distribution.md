# 分发

## 发布

每个版本 `X.Y.Z[-pre]` 是一个 GitHub Release，Tag 为 `vX.Y.Z[-pre]`，由推送 Tag 触发的发布流水线生成，内容如下：

| 平台键 | 角色 | 格式 | 内容 |
|---|---|---|---|
| `macos-arm64` | `disk_image` | dmg | `MonoBox.app` 与指向 `/Applications` 的链接，用于首次安装 |
| `macos-arm64` | `archive` | tar.gz | `MonoBox.app`，不含 AppleDouble 文件与扩展属性 |
| `windows-x86_64`、`windows-aarch64` | `installer` | exe | 安装程序（见[Windows 安装程序](#windows-安装程序)） |
| `windows-x86_64`、`windows-aarch64` | `archive` | zip | `monobox\` 目录：`monobox.exe`、`helper\` 与 `docs\` |

另有上述资产的 `SHA256SUMS`；正式版另有 stable 渠道的更新清单。

- Release 正文为 `CHANGELOG.md` 中该版本的一节与首次安装说明；此前有已发布版本时，另附 GitHub 生成的 PR 列表、贡献者与版本对比链接（预发布以上一个版本为起点，正式版以上一个正式版为起点）。更新清单只含 `CHANGELOG.md` 的一节。
- 预发布版本标为 GitHub 的 prerelease。正式版成为 GitHub 的最新发布（latest），除非它低于当前的最新发布（维护旧版本线的补丁）。
- 版本先后按 SemVer 次序，与平台版本号的映射一致：`alpha < beta < rc < 正式版 < 下一个 patch`。
- 安装包只有 ad-hoc 签名（macOS）或没有代码签名（Windows），首次运行的系统拦截由 Release 正文说明。

## 随包文档

供 Agent 离线查阅的文档以普通文件随包提供，位于 `helper` 的同级目录 `docs`（macOS 为 `Contents/Resources/docs`），每个来源一个子目录：`sing-box/` 为配置文档、迁移指南、废弃功能列表，以及许可证与源码地址；`monobox/` 为 MonoBox 自有文档，取自仓库的 `agent-docs/`。

- 配置文档由增强版内核维护，包含它的扩展特性，与核心在同一个 Release 中发布（`sing-box-<版本>-docs.zip`）。MonoBox 取与核心相同的版本，原样打包。
- JSON Schema 不随包提供，由包内的核心生成，GUI 启动时读取一次并保留完整内容。
- `docs` 缺失不影响核心的安装与运行。

## 渠道

| 渠道 | GitHub 清单 | 镜像清单 | 包含 |
|---|---|---|---|
| stable | 最新发布中的 `latest.json`（`releases/latest/download/latest.json`） | `channels/stable/latest.json` | 正式版 |
| beta | 滚动发布 `channel-beta` 中的 `beta.json` | `channels/beta/beta.json` | 正式版与预发布版本 |

- 每次发布都生成 beta 清单；该版本是已发布版本（含预发布）中最高的时，替换 `channel-beta` 中的清单，否则不变。正式版因此也进入 beta 渠道。
- `channel-beta` 的资产原地替换，仓库不能启用 Release immutability。清单与签名分两次上传，客户端可能短暂读到不匹配的一对，按签名验证失败处理，下次检查时重试。镜像的清单同样如此。

### 镜像

Cloudflare R2 上的镜像与 GitHub 并列，基址内置于客户端。客户端按下表的布局拼接地址；布局改变后，已安装的客户端只能使用 GitHub。

| 路径 | 内容 |
|---|---|
| `channels/<渠道>/<清单>`、`<清单>.minisig` | 与 GitHub 上该渠道的清单和签名相同 |
| `releases/v<version>/<文件名>` | 该版本的资产与 `SHA256SUMS`，文件名与 GitHub Release 中相同 |

- 镜像的 stable 清单在本次发布成为 GitHub 的最新发布时替换，beta 清单在替换 `channel-beta` 时替换，都按发布后 GitHub 上的状态判断。
- 资产在 GitHub Release 创建之前上传，任一清单指向的资产都已在镜像上。资产按版本不可变，清单不缓存。
- 镜像只保留最近的若干版本，以及两个渠道清单所指的版本。
- 客户端采用两边中较高的版本。撤回已发布的版本时，镜像的渠道清单须一并回滚，否则它仍被采用。

## 更新清单

`schema_version` 为 1 的 JSON：

| 字段 | 内容 |
|---|---|
| `schema_version` | `1`；不兼容的格式变化递增 |
| `version` | App 版本 |
| `channel` | `stable` 或 `beta` |
| `pub_date` | 生成时间，UTC，`YYYY-MM-DDTHH:MM:SSZ` |
| `release_url` | 该版本的 GitHub Release 页面 |
| `notes` | `CHANGELOG.md` 中该版本的一节（Markdown） |
| `core_version` | 包内 sing-box 的版本（`sing-box version` 首行中的版本号） |
| `assets` | `assets.<平台键>.<角色>`：`url`、`sha256`（小写十六进制）、`size`（字节）、`format` |

- 清单以 minisign 签名，签名文件为同名 `.minisig`，可信注释为 `MonoBox v<version> <channel>`。
- `release/minisign.pub` 是当前签名私钥的公钥，流水线签名后立即用该提交中的它验证，失败时不发布。
- 客户端信任编译时 `release/` 中的全部公钥（`*.pub`），任一验证通过即可，只接受预哈希签名；没有内置公钥的构建不信任任何清单。轮换密钥时，新公钥先随一个版本加入 `release/`，此后的版本才改用新私钥签名；早于该版本的客户端无法验证此后的清单。

## 应用内更新

- 检查：GUI 启动 15 秒后执行首次自动检查，已有成功结果时跳过。之后每 12 小时检查一次。可手动检查，也可在设置中关闭自动检查。自动检查的失败只记日志。只认签名有效、`schema_version` 为 1、`channel` 与所选渠道一致、版本按 SemVer 高于当前版本的清单；stable 渠道不接受预发布版本。用户跳过的版本不再提示，更高的版本出现后重新提示；提示方式见 [ui.md](ui.md#关于与更新)。
- 来源：同时读取 GitHub 与镜像的清单。先到的清单版本高于当前版本时立即采用；否则至多再等另一边 3 秒，另一边版本更高时采用它。一边失败时采用另一边的结果；两边都失败时报告 GitHub 的错误。
- 网络：只用 `https://`。设置了 GitHub 加速代理（`https://` 前缀，后接 GitHub 原始 URL）时先直接请求该代理；随后依次经运行中核心的系统代理入站、系统代理请求 GitHub，最后直连。镜像从核心代理开始，系统代理规则见[远程配置](configuration.md#远程配置)。GitHub Token 只发给 GitHub；用户开启“向加速代理发送 Token”后也发给加速代理。镜像及重定向到其他主机或端口时不携带 Token。Token 不写入日志与错误信息。客户端信任系统和内置的 TLS 根证书，用户信任的企业 TLS 解密代理可以读取 Token。
- 下载：先从清单所来自的一边下载，失败后换另一边。按清单的 `size` 与 `sha256` 校验，可取消；失败或取消时删除未完成的文件。由程序安装的文件存放在 App 的更新目录（macOS `~/Library/Caches/monobox/update`，Windows `%LOCALAPPDATA%\monobox\update`），GUI 启动时清空；不用系统临时目录，因为 macOS 会清理其中数日前的文件。
- 安装前确认文件仍在；不在时报告失败，提供重新下载。
- 自动下载：默认开启，自动检查关闭时不生效。自动检查成功并发现未跳过的新版本时开始下载，各安装方式相同；手动检查不自动下载。下载状态只在本次运行中保留。
- 版本被取代：检查结果不再是已下载或下载中的版本时（出现更高版本、切换渠道），取消下载；更新目录中已下载的文件随即删除（安装进行中时留到下次启动清理），保存到下载文件夹的文件保留。随后按自动下载的规则下载新版本。
- Windows 安装版（存在卸载项且其 `InstallLocation` 为当前程序所在目录）：下载 `installer`，以当前用户身份创建安装程序进程但暂不运行，按 GUI 退出时的步骤停止核心并清除系统代理（[lifecycle.md](lifecycle.md#gui-连接)）；失败时结束该进程，GUI 不退出。完成后以 `/SILENT /SUPPRESSMSGBOXES /NORESTART /LAUNCH` 运行安装程序，GUI 退出。安装程序自行请求提权；未获提权时不安装，已退出的 GUI 不会重新启动。
- Windows 免安装版：下载 `archive` 到用户的下载文件夹，由用户替换。
- macOS：从 `.app` 运行、不在 App Translocation 路径、所在卷与文件夹可写时，下载 `archive`，在 `.app` 同级目录解压，校验包标识、版本与代码签名。随后已连接时发 `StopCore`，系统代理或 DNS 清理失败视为停止失败；停止失败时删除解压的文件，GUI 不退出。停止完成后与当前 `.app` 原子交换，失败时恢复原包，GUI 不退出（开关见 [lifecycle.md](lifecycle.md#开关)）；成功后 GUI 退出，等待旧进程结束后打开新包，新 GUI 按“自动运行”恢复开关。不满足条件时同 Windows 免安装版。

## Windows 安装程序

- 安装到 `%ProgramFiles%\monobox`（arm64 系统上同为原生 64 位目录），需要管理员权限。所有版本与架构共用一个 AppId，后一次安装替换前一次；安装程序只在对应架构的系统上运行。
- 卸载项（`HKLM\…\Uninstall\{AppId}_is1`）标志着由安装程序安装；ZIP 解压的副本没有卸载项。
- 首次安装按系统界面语言选择简体中文或英文。无法匹配时，交互安装让用户选择，静默安装使用英文。更新默认沿用可用的上次安装语言，卸载使用安装时的语言。
- 支持 Inno Setup 的静默参数（`/SILENT`、`/VERYSILENT`、`/SUPPRESSMSGBOXES`、`/LOG=` 等）。另有 `/LAUNCH`：静默安装完成后启动 MonoBox。交互安装的完成页默认勾选启动。启动以启动安装程序的用户身份进行：以非提权方式启动安装程序、由它自行请求提权时，MonoBox 不提权运行；已提权启动安装程序时，MonoBox 也提权运行。
- 安装因 GUI 仍在运行而中止时，退出码为 7；文件已安装而 Helper 安装或更新失败时，退出码为 100。无人值守的调用方同时传 `/SUPPRESSMSGBOXES`，否则失败时安装程序显示错误对话框，等待确认后才退出。
- 安装在替换文件前、卸载在最后一个询问后，以单实例互斥量判断 GUI 是否运行。同一会话中，其他账户的实例导致互斥量拒绝访问时也视为运行。互斥量按会话隔离，其他会话中的 GUI 不在判断之内。GUI 正常退出时停止核心并清除系统代理，从外部终止进程会跳过这一步。运行时向单实例窗口请求[退出](lifecycle.md#gui-连接)。请求被接受或处于静默模式时，轮询等待退出至多 10 秒。GUI 仍在运行时，交互模式提示关闭后重试，静默模式失败退出，保留已安装的文件。
- 安装：写入本版本的文件，删除旧版本可能附带而本版本没有的文件（`helper\libcronet.dll`、`docs\`）；随后以 `upgrade` 更新已安装的 Helper（[windows-helper.md](windows-helper.md#安装)）。未安装时以当前桌面会话的用户为 owner 安装；取不到桌面用户时由 GUI 安装。桌面快捷方式默认创建，安装程序沿用上一次的选择。
- 卸载：以 `uninstall` 卸载 Helper；失败时卸载在删除任何文件之前停止，可再次运行。随后移除 GUI 在卸载账户 HKCU 中写入的开机启动项与资源管理器右键菜单（仅当它们指向本次卸载的程序）。交互卸载询问是否删除数据，默认否；选择删除时以 `uninstall --purge` 删除 Helper 的状态与日志，并删除 GUI 的用户数据目录与用户日志目录（[architecture.md](architecture.md#数据所有权)）。静默卸载保留全部数据。
