# 更新日志

本文件记录 Scene 的主要版本变更。

## [v0.1.0] - 2026-12-30

### 新增功能
- **静态截屏免弹窗快速通道**：按 `ext-image-copy-capture-v1`（COSMIC 1.0 / Hyprland 等现代合成器）→ `zwlr_screencopy_manager_v1`（Sway / Niri / Labwc）→ `org.kde.KWin.ScreenShot2`（KDE Plasma 6，支持 8/10/16-bit 像素格式与系统 `.desktop` 白名单）→ XDG Portal `ScreenCast` 四级自动路由；新增 `[capture] backend` 配置项，六大主流 Wayland 合成器全数通过 KVM 实机验证。
- **亮暗双主题极简 UI（V3.2）**：自动跟随 XDG Portal `color-scheme` 切换深浅双主题；`384 × 38` 三态恒宽主控条（拍照 / 录屏 / 长截图）、Spectacle 式对侧批注栏、公共光标开关、`0–15s` 可动倒计时与自定义时长、140ms 平滑过渡动效、原版高分矢量托盘图标。
- **双向高刷滚动长截图（M3）**：原生刷新率无节流采集（最高 240Hz）、O(1) 双向拼接画布、固定顶栏/底栏自动去重、二义性拒识、失步 `CanvasWindow` 重定位、分数缩放零边框渗入与选区 100% 滚轮穿透。
- **离线二维码与按需 PaddleOCR（M4）**：内置纯 Rust `rqrr` 自动二维码浮层胶囊；可选 `--features ocr` 离线 PP-OCRv5 ONNX 识别引擎（零 `reqwest`，系统 `curl`/`wget` + Rust `sha2` SHA256 原子校验，优先离线复用本机模型），后台线程非阻塞执行、识别后保持界面提示「已复制到剪贴板」，贴图支持点击高亮文字块单独复制。
- **无损矢量批注与桌面贴图（M1–M2）**：10 种矢量图元、64 步撤销/重做、画家顺序合成与画布边界抗锯齿裁剪（马赛克与放大镜互不穿帮、选区调整与贴图缩放零漂移）、原生 `zwp_text_input_v3` Fcitx5 跟随与实时可搜索系统字体选择器、贴图原地二次批注（`E`）与幽灵穿透（`T`）。
- **区域与全屏录屏**：2px 外部镂空穿透边框 HUD、MP4（`h264_nvenc` / `libx264`）/ GIF / WebP / WebM、PipeWire 系统音频与麦克风、录屏中实时批注与一键截帧。
- **安装部署与工程保障**：新增 `install.sh`（支持 `--user` / `--system` / `--prefix` / `--ocr` / `--enable-service` / `--uninstall`）、`packaging/scene.service`、`assets/com.sheyiyuan.scene.desktop`（含 `X-KDE-DBUS-Restricted-Interfaces=org.kde.KWin.ScreenShot2`）与 GitHub Actions CI。
