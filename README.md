<p align="center">
  <img src="assets/lcl-about-logo.svg" alt="NuxtWiki Logo" width="200" height="200" style="display: block;" />
</p>

<h1 align="center">[LCL] Light Craft Launcher</h1>

Light Craft Launcher（LCL）是面向 Windows 的第三方 Minecraft Java 版启动器，提供 64 位和 32 位程序，使用 Rust 和 Dioxus Desktop 开发。

> 暂不支持 Linux 与 MacOS 系统

## 主要功能

- 安装原版游戏，或选用 Fabric、Quilt、Forge、NeoForge 和 OptiFine。游戏下载支持官方源和 BMCLAPI 镜像。
- 通过 Modrinth 搜索模组、整合包、数据包、资源包和光影，支持部分资源的中文名称与搜索。为现有实例安装资源时会筛选兼容版本，整合包下载后会自动安装为当前游戏目录中的独立实例。
- 在启动器目录、官方游戏目录和自定义目录间切换。可管理模组、数据包、资源包、光影、截图、存档和服务器，也可创建超平坦世界并编辑地层。
- 使用 Microsoft 账号设备码或离线账号启动游戏，可自动选择 Java 和分配内存。启动失败时，启动器会分析日志并提供适用的修复选项。

## 快速开始

需要 Windows 10 或 Windows 11，以及首次下载安装所需的网络连接。若系统缺少 Microsoft Edge WebView2 Runtime，启动器会自动下载并安装。游戏启动目前使用 x64 Java。

1. 在仓库的 **Releases** 页面下载 `Light Craft Launcher.exe`（64 位）或 `Light Craft Launcher x86.exe`（32 位），放在一个可写入的文件夹内运行。也可从 [LCL官网](https://akishimo.com/LCL/) 下载。
2. 点击右上角的账号栏，使用已拥有 Minecraft Java 版的 Microsoft 账号登录，或到「账号中心」添加离线账号用于本地游玩。
3. 在「下载中心」的「游戏」页安装所需版本。游戏所需的文件和 Java 会按需下载。
4. 在「游戏实例」中选择实例，或是回到首页点击「实例选择」来选择，然后点击首页的「启动游戏」即可启动游戏。下次打开启动器时，首页快速游戏区会优先显示上次启动的实例。

## 主题与背景

在「设置 → 个性化」切换默认、MD3、Linear 和 WinUI 主题。

- 默认主题可选择图片、MP4 或 AVI 视频（最大 256 MiB），以及自包含的 UTF-8 HTML/HTM 网页（最大 1 MiB）。网页在沙盒内显示，请把样式、脚本和素材内嵌到文件中。
- 视频静音循环播放。兼容的 H.264 MP4 可直接使用。AVI 和需要转码的 MP4 在 Windows x64 上首次使用时会询问是否下载 FFmpeg（约 114 MiB）。组件经 SHA-256 校验后缓存，转换在本机进行，不会修改源文件。

## 更新

「设置 → 启动器设置」可手动检查启动器和 MCJRE 更新。启动器默认在启动时检查正式版，确认后下载并重启。启动器快照版和 MCJRE 测试版需分别开启。关闭测试版后，已安装的 MCJRE 不会自动降级。

发布新启动器前，只需手动更新 [build.rs](build.rs) 中的 `VERSION_ID`。打包脚本通过 `LCL_VERSION_TIME` 环境变量注入带时区的发布时间，两个架构共用同一时间。将 `LCL/latest_version.json` 对应渠道的 `id` 设为 `VERSION_ID`，`time` 使用打包结束时输出的 `VERSION_TIME`，不要使用 `Build completed at`。`url` 下的 `64bit` 和 `32bit` 分别指向对应架构的签名程序。先上传两份程序，最后更新清单。

自动安装只接受与当前启动器使用同一证书签名、架构和内嵌版本号均匹配的程序。未签名的开发构建或更换签名证书时，需要手动替换启动器。

## 数据目录

以下路径均相对于启动器程序所在目录。

| 路径 | 用途 |
| --- | --- |
| `LCL.cfg` | TOML 格式的启动器设置 |
| `LCL/data/` | 账号会话、已保存的图标与索引、单独下载的资源 |
| `LCL/Temp/` | WebView2 数据、下载缓存 |
| `.minecraft/` | 启动器的默认游戏目录，包含 Java 和游戏文件 |
| `.minecraft/versions/<实例名>/` | 默认目录下各实例的存档、模组、配置和日志 |

## 从源码构建

在 Windows x64 上安装 [Rust 稳定版](https://rustup.rs/) 和 [Visual Studio Build Tools](https://visualstudio.microsoft.com/downloads/)。选择 **使用 C++ 的桌面开发** 工作负载，并安装 MSVC x86/x64 工具链和 Windows SDK。

在仓库根目录运行以下 PowerShell 命令。

```powershell
rustup target add x86_64-pc-windows-msvc i686-pc-windows-msvc
cargo test --locked --target x86_64-pc-windows-msvc
.\build-release.ps1
```

发布产物为 `target\release\Light Craft Launcher.exe`（64 位）和 `target\release\Light Craft Launcher x86.exe`（32 位）。两份程序均经过 UPX 压缩和校验，并使用 Windows SDK 的 SignTool 添加 SHA-256 Authenticode 签名和 RFC 3161 时间戳。两份程序通过校验后，脚本才替换发布文件。

脚本会查找 PATH 中的 UPX 和 Windows SDK 中的 SignTool。未安装 UPX 时，脚本会下载官方 UPX 5.3.1 并核对 SHA-256。可用 `-UpxPath` 和 `-SignToolPath` 指定工具路径。`-Offline` 仅启用 Cargo 离线构建，时间戳仍需联网。

默认使用当前 Windows 用户证书存储中的本机自签名代码签名证书，缺少时会自动生成。私钥不可导出。分发到其他电脑时，Windows 默认不会信任该自签名发布者。可用 `-CertificateThumbprint` 选择已安装的发行证书，必要时用 `-CertificateStoreLocation LocalMachine` 选择本机证书存储。构建流程见 [build-release.ps1](build-release.ps1)，界面设计见 [FigCraft 设计稿](LCL-UI%26UX.figcraft)。

如需为 Microsoft 登录使用自己的应用注册，在构建或运行前设置 `LCL_MICROSOFT_CLIENT_ID`。该应用须具备所需的 Microsoft 与 Minecraft 服务访问权限。

## 反馈与贡献

遇到问题时可通过 [GitHub Issues](https://github.com/AkiShimo-Git/LCL/issues) 提交反馈，或是[加入QQ群](https://qm.qq.com/q/9zZDCedjt6)。请附上启动器版本、Windows 版本、Minecraft 版本、加载器及其版本、复现步骤，以及相关报错或日志片段。

贡献代码可通过 Pull Request 提交，并附上改动说明和测试结果。

## 鸣谢

- 龙腾猫跃开发的 [Plain Craft Launcher（PCL）](https://github.com/Meloong-Git/PCL) 提供实例管理、资源管理、中文搜索和部分 Modrinth 与 MC 百科关联数据的参考。
- [LiquidLauncher](https://github.com/CCBlueX/LiquidLauncher) 和 [minecraft-auth](https://github.com/CCBlueX/minecraft-auth-rs) 提供 Microsoft 与 Minecraft 认证的实现参考及依赖。
- [Dioxus](https://github.com/DioxusLabs/dioxus) 提供桌面界面框架。
- [Modrinth](https://modrinth.com/) 提供资源搜索与版本信息，[BMCLAPI](https://bmclapidoc.bangbang93.com/) 提供游戏下载镜像，[MC 百科](https://www.mcmod.cn/) 提供资料查询入口。
- [OhMyMc](https://ohmymc.com/) 提供超平坦预设编辑思路
- QQ 和 GitHub 图标来自 [Font Awesome Free 6.7.2](https://fontawesome.com/license/free)，图标采用 [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/) 许可。
- WinUI 启动卡片的动画与静帧由梵高的[《星夜》扫描图](https://commons.wikimedia.org/wiki/File:Van_Gogh_-_Starry_Night_-_Google_Art_Project.jpg)重新构图并制作，原图来自 Google Art Project / Wikimedia Commons（公有领域）。

## 许可

LCL 的原创代码采用 [MIT 许可证](LICENSE)。第三方依赖、数据和素材适用各自的许可条款，包括采用 LGPL-3.0-or-later 的 [minecraft-auth](https://github.com/CCBlueX/minecraft-auth-rs)。

随程序分发的字体、壁纸、默认头像和游戏图标需分别确认再分发授权。Minecraft 是 Mojang Studios 的产品，LCL 是独立项目。
