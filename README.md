<div align="center">
  <p>
    <img src="assets/scene.svg" width="84" alt="Scene Logo">
  </p>
  <h1>Scene</h1>
  <p>
    <strong>面向 Wayland 的原生截图、滚动长截图、区域录屏、贴图与离线识字工作台</strong>
  </p>
  <p>
    基于 Rust 与自绘 Wayland 栈构建，零 GTK / Qt / OpenCV 运行时依赖。<br>
    支持 KDE Plasma 6、Hyprland、Niri、Sway、COSMIC、<del>GNOME</del> 等<b>除 GNOME 外</b>的主流 Wayland 桌面与合成器。
  </p>

  <p>
    <a href="#安装与使用"><strong>安装与使用</strong></a> ·
    <a href="#wayland-合成器与免弹窗适配"><strong>合成器适配</strong></a> ·
    <a href="#交互手势与技巧"><strong>交互指南</strong></a> ·
    <a href="CHANGELOG.md"><strong>更新日志</strong></a> ·
    简体中文 / <a href="README_EN.md">English</a>
  </p>

  <p>
    <img src="https://img.shields.io/badge/Wayland-Native-181b22?style=flat-square" alt="Wayland Native">
    <img src="https://img.shields.io/badge/Rust-Edition%202024-303644?style=flat-square" alt="Rust Edition 2024">
    <a href="https://github.com/Sheyiyuan/scene/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/Sheyiyuan/scene/ci.yml?branch=main&style=flat-square&label=CI" alt="CI Status"></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/License-GPL--3.0--or--later-4b5563?style=flat-square" alt="GPL-3.0-or-later"></a>
  </p>

  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/scene-showcase-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="docs/images/scene-showcase-light.png">
    <img src="docs/images/scene-showcase-dark.png" width="100%" alt="Scene 真实渲染界面总览：384×38 三态主控、Spectacle 式对侧批注、画家序马赛克与放大镜、自动二维码浮层胶囊">
  </picture>
</div>

---

## 核心特性

- **截下想要的画面，尽量不再弹窗。** 静态截屏自动按 `ext-image-copy-capture-v1`（COSMIC / Hyprland 等现代合成器）→ `zwlr_screencopy`（Sway / Niri / Labwc）→ `org.kde.KWin.ScreenShot2`（KDE Plasma 6）→ XDG Portal `ScreenCast` 四级路由；支持多屏 1:1 物理分辨率渲染、悬停智能吸附窗口、8 句柄拖拽、方向键 1px 微调与 0–15 秒延时重截。
- **单行恒宽、亮暗自适应的克制界面。** 跟随系统 XDG Portal `color-scheme` 自动切换深浅双主题；`384 × 38` 三态恒宽主控条（拍照 / 录屏 / 长截图）零宽度跳变，批注工具栏采用 Spectacle 式对侧分离布局。
- **上下双向高刷滚动长截图。** 直接贴合显示器原生刷新率采帧（最高 240Hz），支持从页面中间先上后下自由回滚拼接、自动剥离吸顶/吸底固定栏、周期纹理二义性拒识与失步自动重定位，选区内部 100% 滚轮穿透。
- **无损矢量批注与原生中文输入法。** 内置 10 种矢量图元（矩形、椭圆、直线、箭头、画笔、荧光笔、自动序号、马赛克、引出式放大镜、多行文本），支持 64 步撤销/重做、严格画家顺序合成（马赛克与放大镜互不穿帮）、画布边界裁剪与 Fcitx5 候选框精准跟随。
- **把参考图钉在桌面上，随时二次编辑。** 贴图完整携带无损底图与可编辑矢量层；支持零抖动跨屏拖拽、中心锚定滚轮缩放（`0.2×`–`4.0×`）、`Ctrl + 滚轮` 调透明度、双击折叠、水平翻转、幽灵点击穿透（`T`）与按 `E` 原地二次批注。
- **所见即所得的区域与全屏录屏。** 仅在选区外侧绘制 2px 镂空穿透边框，零暗幕、不抢焦点；支持 MP4（自动探测 `h264_nvenc` / `libx264`）、双通道调色板 GIF、WebP、WebM，支持 15 / 24 / 30 / 60 fps、系统音频/麦克风，以及录屏中实时批注与一键截帧。
- **离线扫码与按需本地 OCR。** 内置纯 Rust `rqrr` 二维码自动检测（选区命中后浮出「复制链接 / 打开链接」或「复制二维码」胶囊）；按需开启 `--features ocr` 即可启用本地 PP-OCRv5 ONNX 文字识别（`curl`/`wget` + SHA256 校验下载，不后台静默联网），贴图支持点选单个识别文字框单独复制。
- **极轻原生栈。** 基于 [`skypath-core`](https://github.com/Sheyiyuan/skypath-core)、`smithay-client-toolkit`、`tiny-skia` 与 `cosmic-text`，默认发布版仅约 20 MB，非 libc 动态库只连 `libpipewire-0.3` 和 `libxkbcommon`。

---

## Wayland 合成器与免弹窗适配

| 合成器 / 桌面 | 静态截屏通道 | 免弹窗条件 | 录屏 / 长截图 / Live 模式 |
| :--- | :--- | :--- | :--- |
| **KDE Plasma 6 (KWin)** | `org.kde.KWin.ScreenShot2` | 使用 `./install.sh --system` 将二进制与带 `X-KDE-DBUS-Restricted-Interfaces` 的 `.desktop` 安装到系统目录；未安装时自动降级 PipeWire | XDG Portal `ScreenCast` + PipeWire（保存 `restore_token` 后免重复确认） |
| **COSMIC 1.0 / Hyprland** | `ext_image_copy_capture_manager_v1` | 开箱即用，无需系统级安装（经 Arch KVM 实机验证） | XDG Portal `ScreenCast` + PipeWire |
| **Sway / Niri / Labwc** | `zwlr_screencopy_manager_v1` | 开箱即用，无需系统级安装（经 Arch KVM 实机验证） | XDG Portal `ScreenCast` + PipeWire |
| **其他支持 `wlr-layer-shell` 的 Wayland 环境** | XDG Portal `ScreenCast` | 首次授权勾选记住权限后自动复用令牌 | XDG Portal `ScreenCast` + PipeWire |

> [!NOTE]
> Scene 的选区遮罩、贴图与穿透 HUD 依赖 `wlr-layer-shell`，不支持未实现该协议的 GNOME Mutter。

---

## 安装与使用

### 快速安装

```bash
git clone https://github.com/Sheyiyuan/scene.git
cd scene

# 1. 用户级安装（~/.local/bin、~/.local/share、systemd --user）
./install.sh

# 2. 系统级安装（推荐 KDE Plasma 6：启用 KWin.ScreenShot2 静态截屏零弹窗）
./install.sh --system

# 3. 系统级安装 + 编译离线 PaddleOCR + 立即启用 systemd --user 后台服务
./install.sh --system --ocr --enable-service
```

<details>
<summary><strong>安装脚本选项、systemd 服务与各发行版编译依赖</strong></summary>

**`install.sh` 常用选项**：
- `--user`（默认）：安装至 `~/.local/bin/scene`、`~/.local/share/applications/`、`~/.local/share/icons/hicolor/scalable/apps/` 及 `~/.config/systemd/user/scene.service`。
- `--system`：安装至 `/usr/local/bin/scene` 与 `/usr/share/applications/com.sheyiyuan.scene.desktop`（自动写入绝对路径 `Exec=` 与 `X-KDE-DBUS-Restricted-Interfaces=org.kde.KWin.ScreenShot2`），并配置当前用户的 `systemd --user` 单元。
- `--prefix <目录>`：安装到指定目录（便于发行版打包或沙盒测试）。
- `--ocr`：开启 `--features ocr` 编译离线 PP-OCRv5 ONNX 引擎（默认不启用以保持 20 MB 轻量版）。
- `--no-build`：直接安装已编译好的 `target/release/scene`。
- `--enable-service`：安装后自动执行 `systemctl --user daemon-reload && systemctl --user enable --now scene.service`。
- `--uninstall`：干净卸载已安装文件并停用服务。

**编译依赖（稳定版 Rust，Edition 2024）**：

```bash
# Arch Linux / CachyOS / EndeavourOS
sudo pacman -S --needed pipewire libxkbcommon clang pkgconf

# Debian / Ubuntu
sudo apt install libpipewire-0.3-dev libxkbcommon-dev libclang-dev pkg-config

# Fedora
sudo dnf install pipewire-devel libxkbcommon-devel clang-devel pkgconf-pkg-config
```

**管理 `systemd --user` 后台守护进程**：

```bash
systemctl --user enable --now scene.service
systemctl --user status scene.service
journalctl --user -u scene.service -f
```

**首次下载离线 OCR 模型（仅 `--features ocr` 需要；若本机已有 `skypath` 模型会自动离线复用）**：

```bash
scene ocr --download-models
```

</details>

---

## 交互手势与技巧

- **倒计时快调**：鼠标悬停在主控条的倒计时图标上，**滚动滚轮**以 `1s` 步进快速调整 `0–15s`；单击展开面板可直接输入 `1–15` 自定义秒数（输入框同样支持滚轮微调）。
- **录屏参数分区滚轮**：切到录屏态后，悬停在 `MP4 | 30` 胶囊左半区滚轮**循环切换格式**（MP4 / GIF / WebP / WebM），悬停在右半区滚轮**快速调整帧率**；单击展开音频设置。
- **取色器与 8× 放大镜**：普通框选时界面保持极简无遮挡；点击批注色板中的吸管（取色器）后，光标旁自动出现 `8×` 物理像素放大取色卡，`Space` 切换 HEX / RGB，`C` 复制色值。
- **选区与贴图 OCR / 扫码**：
  - 在选区中按 `O` 或点击「提取文字」、按 `Q` 或点击二维码胶囊复制，识别完成后会**保持当前界面并在画面上提示「已复制到剪贴板」**，便于继续贴图或保存；
  - 在贴图上按 `O`（或右键「识别文字」）会自动复制全文并在贴图上高亮所有文字块，**单击任意高亮块即可单独复制该行**，按 `Esc` 退出高亮而不关闭贴图。
- **滚动长截图**：切到长截图态点击开始后，直接在选区内部正常上下滚动目标窗口；支持回滚纠偏，若因滚动过快触发「请放慢」，稍微往回滚一点即可自动重定位续拼，按 `Enter` 完成复制或点击底部胶囊一键贴图/保存。
- **Live 实时穿透模式**：点击主控条的播放图标进入 Live 穿透态，可先操作背后窗口（展开菜单、切换标签页），再按复制/贴图/保存时瞬间定格抓取。

---

## 完整参考

<details>
<summary><strong>CLI 命令速查</strong></summary>

交互类命令（`capture`、`scroll`、`ocr`、`qr`、`record`、`annotate`、`pin`、`pins`、`reauth`、`trigger`）在守护进程未运行时会自动拉起 `scene daemon`。

```bash
# 显式前台启动守护进程
scene daemon

# 截图工作流
scene capture                                         # 交互式区域截图与批注
scene capture --pin                                   # 选区后直接贴图
scene capture --cursor / --no-cursor                  # 单次覆盖光标显隐
scene capture --mode window --copy                    # 直接复制当前窗口
scene capture --mode screen --save ~/shot.png         # 直接保存主屏
scene capture --delay 3                               # 3 秒延时截屏
scene capture --scroll                                # 启动滚动长截图

# 双向滚动长截图
scene scroll                                          # `scene capture --scroll` 别名

# 离线 OCR 与二维码识别
scene ocr                                             # 交互选区识字
scene ocr ~/shot.png [--json] [--copy]                # 对本地 PNG 离线识字
scene ocr --download-models [--json]                  # 手动下载并校验 PP-OCRv5 模型
scene qr                                              # 交互选区扫码
scene qr ~/qr.png [--json] [--copy]                   # 对本地 PNG 离线解码二维码

# 区域与全屏录屏
scene record                                          # 选区并打开录屏设置
scene record --region --format mp4 --audio system     # 录制区域 MP4（含系统音频）
scene record --region --format gif                    # 录制区域双通道调色板 GIF
scene record --screen --fps 60 --no-cursor            # 全屏 60fps 无光标录屏
scene record --region -o ~/demo.mp4                   # 指定输出路径
scene record pause | stop | cancel                    # 暂停/继续、完成或取消录制

# 独立批注与贴图恢复
scene annotate ~/Pictures/diagram.png                 # 打开本地 PNG 进行矢量批注
cat shot.png | scene annotate - --copy                # 从标准输入管道批注并复制
scene annotate --history 2 --pin                      # 对历史记录第 2 条二次批注并贴图
scene pin [--clipboard | --file ~/a.png | --text "..."]
scene pin --last                                      # 恢复最近一次截图或已关闭贴图
scene pin --history 5                                 # 恢复历史记录第 5 条为贴图

# 状态、历史与多屏重授权
scene reauth                                          # 重置 ScreenCast 令牌并重新选择屏幕
scene history [--json]                                # 查看最近 20 条内存历史
scene pins list [--json]
scene pins hide | show | toggle | unghost | clear
scene actions [--json]                                # 离线列出全部可绑定动作 ID
scene trigger capture.region
scene status [--json]
scene quit
```

</details>

<details>
<summary><strong>默认快捷键一览</strong></summary>

| 作用域 | 快捷键 | 功能 |
| :--- | :--- | :--- |
| **全局** | `F1` | 区域截图（`capture.region`） |
| **全局** | `Ctrl+Shift+R` | 区域录屏（`record.region`） |
| **全局** | `F3` / `Ctrl+Alt+F3` | 剪贴板贴图 / 恢复最近截图或贴图 |
| **选区** | `Enter` / `Ctrl+C` | 复制选区到剪贴板 |
| **选区** | `P` / `Ctrl+T` | 固定为桌面贴图 |
| **选区** | `Ctrl+S` / `Ctrl+Shift+S` | 快速保存 / 另存为 |
| **选区** | `O` / `Q` | 离线文字识别 / 二维码识别 |
| **选区** | `C` / `Space` | 复制色值 / 切换 HEX 与 RGB |
| **选区** | `↑` `↓` `←` `→` / `Esc` | 1px 微调选区 / 取消截图 |
| **长截图** | `Enter` / `Esc` | 完成拼接并复制 / 取消长截图 |
| **批注** | `V` | 选择、拖拽移动、双击文字二次编辑 |
| **批注** | `1` .. `9` / `T` | 矩形、椭圆、直线、箭头、画笔、荧光笔、序号、马赛克、放大镜 / 文字 |
| **批注** | `Ctrl+Z` / `Ctrl+Shift+Z` / `Del` | 撤销 / 重做 / 删除选中图元 |
| **文本编辑** | `Shift+Enter` / `Enter` / `Esc` | 换行 / 确认 / 取消（Fcitx5 安全隔离） |
| **贴图** | `E` | 开启或关闭原地二次批注 |
| **贴图** | `O` / `Q` | 贴图文字识别（可点击高亮框）/ 二维码识别 |
| **贴图** | `T` / `H` / `0` / `Space` / `Esc` | 幽灵穿透 / 水平翻转 / 还原缩放 / 折叠 / 关闭（OCR 态下先退出高亮） |

</details>

<details>
<summary><strong>配置文件（<code>config.toml</code> 与 <code>keymap.toml</code>）</strong></summary>

应用配置位于 `${XDG_CONFIG_HOME:-~/.config}/scene/config.toml`：

```toml
# ~/.config/scene/config.toml
[ui]
theme = "auto" # "auto" | "dark" | "light"

[capture]
show_cursor = false
backend = "auto" # "auto" | "ext" | "wlr" | "kwin" | "portal"

[record]
format = "mp4"
fps = 60
audio = "none" # "none" | "system" | "mic" | "both"
show_cursor = true
encoder = "auto" # "auto" | "h264_nvenc" | "libx264"
# save_dir = "~/Videos/Scene"

[ocr]
# model_dir = "~/.local/share/scene/models/ocr" # 默认也会离线复用 ~/.local/share/skypath/models/ocr
auto_download = false
auto_detect_qr = true

[font]
ui = "MiSans"
mono = "0xProto Nerd Font Mono"
annotation = ""
```

快捷键覆写位于 `${XDG_CONFIG_HOME:-~/.config}/scene/keymap.toml`（设为 `""` 或 `[]` 可禁用对应快捷键，执行 `scene actions` 查看全部动作 ID）：

```toml
# ~/.config/scene/keymap.toml
"overlay.pin" = ["P", "Ctrl+T"]
"overlay.copy" = ["Ctrl+C", "Return"]

[annotate]
tool_select = "V"
tool_loupe = "9"
tool_text = "T"
undo = "Ctrl+Z"
redo = ["Ctrl+Shift+Z", "Ctrl+Y"]
```

</details>

<details>
<summary><strong>运行时依赖清单</strong></summary>

| 依赖 | 类型 | 用途 |
| :--- | :--- | :--- |
| `libpipewire-0.3` | 必需 | PipeWire 画面采集、录屏与滚动长截图流 |
| `libxkbcommon` | 必需 | Wayland 键盘映射与快捷键解析 |
| `ffmpeg` | 可选（按需调用） | MP4（`h264_nvenc`/`libx264`）、GIF、WebP、WebM 录屏编码 |
| `pactl` | 可选（按需调用） | 探测 PipeWire / PulseAudio 系统音频与麦克风源 |
| `wl-copy` / `wl-paste` | 可选（按需调用） | 原生 `wl_data_device` 剪贴板的补充兜底 |
| `notify-send` | 可选（按需调用） | 保存截图/录屏后的桌面通知 |
| `xdg-open` | 可选（按需调用） | 打开识别到的二维码网页链接 |
| `curl` / `wget` | 可选（按需调用） | `--features ocr` 模式下按需拉取 SHA256 校验的 PP-OCRv5 模型 |

</details>

---

## 许可证

本项目基于 **GNU General Public License v3.0 or later**（`GPL-3.0-or-later`）开源，详见 [LICENSE](LICENSE)。
内置 Lucide 图标遵循 ISC 许可证，详见 [assets/icons/LICENSE](assets/icons/LICENSE)。
