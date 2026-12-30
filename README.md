<div align="center">
  <p>
    <img src="assets/scene.svg" width="84" alt="Scene Logo">
  </p>
  <h1>Scene</h1>
  <p>
    Wayland 原生截图、长截图、录屏与贴图工具。<br>
    支持 KDE Plasma 6、Hyprland、Niri、Sway、COSMIC <del>和 GNOME</del> 等<b>除 GNOME 外</b>的主流 Wayland 桌面与合成器。
  </p>

  <p>
    <a href="#安装"><strong>安装</strong></a> ·
    <a href="#桌面支持"><strong>桌面支持</strong></a> ·
    <a href="#常用操作"><strong>常用操作</strong></a> ·
    <a href="CHANGELOG.md"><strong>更新日志</strong></a> ·
    简体中文 / <a href="README_EN.md">English</a>
  </p>

  <p>
    <img src="https://img.shields.io/badge/Wayland-Native-181b22?style=flat-square" alt="Wayland Native">
    <img src="https://img.shields.io/badge/Rust-2024-303644?style=flat-square" alt="Rust">
    <a href="https://github.com/Sheyiyuan/scene/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/Sheyiyuan/scene/ci.yml?branch=main&style=flat-square&label=CI" alt="CI Status"></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/License-GPL--3.0--or--later-4b5563?style=flat-square" alt="GPL-3.0-or-later"></a>
  </p>

  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/scene-showcase-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="docs/images/scene-showcase-light.png">
    <img src="docs/images/scene-showcase-dark.png" width="100%" alt="Scene 界面预览">
  </picture>
</div>

---

## 功能

- **截图**：支持区域、窗口、全屏与延时截屏，支持多屏与高分屏显示、窗口自动吸附及方向键逐像素微调。
- **滚动长截图**：框选区域后直接上下滚动即可拼接长图，支持回滚纠偏与固定顶栏/底栏去重。
- **批注**：内置矩形、椭圆、直线、箭头、画笔、荧光笔、序号、马赛克、放大镜和文字工具，支持撤销/重做、二次编辑、取色器与中文输入法。
- **贴图**：将截图或剪贴板内容固定在屏幕顶层，支持跨屏拖拽、缩放、透明度调节、折叠、翻转、点击穿透与原地继续批注。
- **录屏**：支持区域与全屏录制，可导出 MP4、GIF、WebP 和 WebM，支持选择帧率、光标、系统音频或麦克风，录制中可实时批注和截帧。
- **二维码与离线 OCR**：自动识别选区或贴图中的二维码并一键复制或打开链接；开启 `--features ocr` 编译后支持离线文字识别与贴图单行点击复制。
- **界面与主题**：默认跟随系统自动切换浅色/深色主题，也可在配置中手动指定。

---

## 桌面支持

| 桌面 / 合成器                               | 静态截屏免弹窗 | 备注                                                                                  |
| :------------------------------------------ | :------------- | :------------------------------------------------------------------------------------ |
| **KDE Plasma 6**                            | 支持           | 需使用 `./install.sh --system` 安装系统 `.desktop` 文件；未安装时自动回退系统授权弹窗 |
| **Hyprland / Sway / Niri / Labwc / COSMIC** | 支持           | 开箱即用，无需系统级安装                                                              |
| **其他 Wayland 合成器**                     | 视合成器支持   | 需支持 `wlr-layer-shell`，因此不支持 GNOME                                            |

录屏、滚动长截图与实时预览模式通过系统桌面门户（PipeWire）采集画面，首次授权勾选记住后无需重复确认。

---

## 安装

```bash
git clone https://github.com/Sheyiyuan/scene.git
cd scene

# 用户目录安装（~/.local/bin）
./install.sh

# 系统安装（KDE Plasma 6 推荐，启用静态截屏免弹窗）
./install.sh --system

# 系统安装 + 开启离线 OCR + 启动 systemd 用户后台服务
./install.sh --system --ocr --enable-service
```

<details>
<summary><strong>安装选项、编译依赖与后台服务</strong></summary>

**安装脚本选项**：

- `--user`（默认）：安装到 `~/.local/bin` 与 `~/.local/share`。
- `--system`：安装到 `/usr/local/bin` 与 `/usr/share/applications`。
- `--prefix <目录>`：安装到指定路径。
- `--ocr`：编译时启用离线文字识别功能。
- `--no-build`：直接安装已编译好的 `target/release/scene`。
- `--enable-service`：启用并启动 `systemd --user` 后台服务。
- `--uninstall`：卸载已安装的文件与服务。

**编译依赖（Rust Edition 2024）**：

```bash
# Arch Linux
sudo pacman -S --needed pipewire libxkbcommon clang pkgconf

# Debian / Ubuntu
sudo apt install libpipewire-0.3-dev libxkbcommon-dev libclang-dev pkg-config

# Fedora
sudo dnf install pipewire-devel libxkbcommon-devel clang-devel pkgconf-pkg-config
```

**管理后台服务**：

```bash
systemctl --user enable --now scene.service
systemctl --user status scene.service
```

**下载离线 OCR 模型（仅 `--ocr` 版本首次需要）**：

```bash
scene ocr --download-models
```

</details>

---

## 常用操作

- **倒计时**：悬停主控条倒计时图标滚轮可调整 `0–15s`，单击可展开预设或输入自定义秒数。
- **录屏参数**：录屏模式下，悬停格式与帧率胶囊左/右两侧滚轮可分别切换格式和帧率，单击展开音频选项。
- **取色器**：点击批注栏吸管图标开启放大取色，`Space` 切换 HEX / RGB，`C` 复制色值。
- **文字与二维码识别**：选区识别复制后会保留当前界面并提示「已复制到剪贴板」；贴图按 `O` 后可单击任意高亮文字块单独复制，按 `Esc` 退出高亮。
- **实时穿透**：点击主控条播放图标可在不关闭选区的情况下操作背后窗口，点击复制、贴图或保存时再截取当前画面。

---

## 参考

<details>
<summary><strong>CLI 命令</strong></summary>

```bash
scene daemon
scene capture [--pin | --cursor | --no-cursor | --mode window|screen | --delay 3 | --scroll]
scene scroll
scene ocr [~/shot.png] [--download-models] [--json] [--copy]
scene qr [~/qr.png] [--json] [--copy]
scene record [--region | --screen] [--format mp4|gif|webp|webm] [--fps 60] [--audio none|system|mic|both] [-o ~/demo.mp4]
scene record pause | stop | cancel
scene annotate [~/shot.png | - | --history 2] [--copy | --pin | --save ~/out.png]
scene pin [--clipboard | --file ~/shot.png | --text "Note" | --last | --history 5]
scene pins list | hide | show | toggle | unghost | clear
scene history [--json]
scene actions [--json]
scene reauth
scene status [--json]
scene quit
```

</details>

<details>
<summary><strong>默认快捷键</strong></summary>

| 作用域       | 快捷键                            | 功能                                                              |
| :----------- | :-------------------------------- | :---------------------------------------------------------------- |
| **全局**     | `F1`                              | 区域截图                                                          |
| **全局**     | `Ctrl+Shift+R`                    | 区域录屏                                                          |
| **全局**     | `F3` / `Ctrl+Alt+F3`              | 剪贴板贴图 / 恢复最近截图或贴图                                   |
| **选区**     | `Enter` / `Ctrl+C`                | 复制                                                              |
| **选区**     | `P` / `Ctrl+T`                    | 贴图                                                              |
| **选区**     | `Ctrl+S` / `Ctrl+Shift+S`         | 保存 / 另存为                                                     |
| **选区**     | `O` / `Q`                         | 文字识别 / 二维码识别                                             |
| **选区**     | `C` / `Space`                     | 复制色值 / 切换 HEX 与 RGB                                        |
| **选区**     | `↑` `↓` `←` `→` / `Esc`           | 1px 微调选区 / 取消                                               |
| **长截图**   | `Enter` / `Esc`                   | 完成并复制 / 取消                                                 |
| **批注**     | `V`                               | 选择与移动（双击文字可重新编辑）                                  |
| **批注**     | `1` .. `9` / `T`                  | 矩形、椭圆、直线、箭头、画笔、荧光笔、序号、马赛克、放大镜 / 文字 |
| **批注**     | `Ctrl+Z` / `Ctrl+Shift+Z` / `Del` | 撤销 / 重做 / 删除                                                |
| **文本编辑** | `Shift+Enter` / `Enter` / `Esc`   | 换行 / 确认 / 取消                                                |
| **贴图**     | `E` / `O` / `Q`                   | 原地批注 / 文字识别 / 二维码识别                                  |
| **贴图**     | `T` / `H` / `0` / `Space` / `Esc` | 点击穿透 / 水平翻转 / 重置缩放 / 折叠 / 关闭                      |

</details>

<details>
<summary><strong>配置文件（<code>config.toml</code> 与 <code>keymap.toml</code>）</strong></summary>

应用配置路径：`${XDG_CONFIG_HOME:-~/.config}/scene/config.toml`

```toml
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
# model_dir = "~/.local/share/scene/models/ocr"
auto_download = false
auto_detect_qr = true

[font]
ui = "MiSans"
mono = "0xProto Nerd Font Mono"
annotation = ""
```

快捷键配置路径：`${XDG_CONFIG_HOME:-~/.config}/scene/keymap.toml`（设为 `""` 或 `[]` 可禁用，运行 `scene actions` 查看全部动作 ID）

```toml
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
<summary><strong>运行时依赖</strong></summary>

| 依赖                   | 说明 | 用途                         |
| :--------------------- | :--- | :--------------------------- |
| `libpipewire-0.3`      | 必需 | 画面采集与录屏               |
| `libxkbcommon`         | 必需 | 键盘布局与快捷键             |
| `ffmpeg`               | 可选 | MP4 / GIF / WebP / WebM 录屏 |
| `pactl`                | 可选 | 录屏音频源选择               |
| `wl-copy` / `wl-paste` | 可选 | 剪贴板回退                   |
| `notify-send`          | 可选 | 桌面通知                     |
| `xdg-open`             | 可选 | 打开二维码链接               |
| `curl` / `wget`        | 可选 | 下载离线 OCR 模型            |

</details>

---

## 许可证

基于 **GNU General Public License v3.0 or later**（`GPL-3.0-or-later`）开源，详见 [LICENSE](LICENSE)。
内置 Lucide 图标遵循 ISC 许可证，详见 [assets/icons/LICENSE](assets/icons/LICENSE)。
