//! Native KDE / freedesktop StatusNotifierItem system tray built on `ksni`.

use std::sync::mpsc as std_mpsc;
use std::thread::{self, JoinHandle};

use ksni::menu::{CheckmarkItem, StandardItem};
use ksni::{Icon, MenuItem, ToolTip, Tray, TrayMethods};
use tiny_skia::{
    FillRule, LineCap, LineJoin, Mask, Paint, Path, PathBuilder, Pixmap, Stroke, Transform,
};
use tokio::sync::mpsc as tokio_mpsc;

use crate::action::Action;

/// Dynamic state reflected in the system tray menu and tooltip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TraySnapshot {
    pub pin_count: usize,
    pub ghost_count: usize,
    pub pins_hidden: bool,
    pub history_count: usize,
    pub recording: bool,
    pub recording_paused: bool,
    pub recording_elapsed_secs: u64,
    pub capture_show_cursor: bool,
    pub scrolling: bool,
}

/// Semantic event emitted from the system tray menu to the Wayland daemon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayEvent {
    Action(Action),
    StartScrollCapture,
    StartOcrCapture,
}

/// Format elapsed recording seconds as `MM:SS`.
pub fn format_elapsed_mm_ss(total_secs: u64) -> String {
    format!("{:02}:{:02}", total_secs / 60, total_secs % 60)
}

enum TrayCommand {
    Update(TraySnapshot),
    Shutdown,
}

struct SceneTray {
    tx: calloop::channel::Sender<TrayEvent>,
    snapshot: TraySnapshot,
    icons: Vec<Icon>,
}

impl SceneTray {
    fn emit(&self, action: Action) {
        let _ = self.tx.send(TrayEvent::Action(action));
    }

    fn emit_scroll_start(&self) {
        let _ = self.tx.send(TrayEvent::StartScrollCapture);
    }

    fn emit_ocr_start(&self) {
        let _ = self.tx.send(TrayEvent::StartOcrCapture);
    }
}

impl Tray for SceneTray {
    fn id(&self) -> String {
        "com.sheyiyuan.scene".into()
    }

    fn title(&self) -> String {
        "Scene".into()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        self.icons.clone()
    }

    fn tool_tip(&self) -> ToolTip {
        if self.snapshot.scrolling {
            return ToolTip {
                icon_name: String::new(),
                icon_pixmap: self.icons.clone(),
                title: "Scene — 滚动长截图中".into(),
                description: "正在滚动长截图 · 右键托盘完成或取消".to_owned(),
            };
        }
        if self.snapshot.recording {
            let mm_ss = format_elapsed_mm_ss(self.snapshot.recording_elapsed_secs);
            let title = if self.snapshot.recording_paused {
                format!("Scene — 录屏暂停 {mm_ss}")
            } else {
                format!("Scene — 录制中 {mm_ss}")
            };
            let description = if self.snapshot.recording_paused {
                "录屏已暂停 · 右键托盘继续或停止".to_owned()
            } else {
                "正在录屏 · 右键托盘停止或暂停".to_owned()
            };
            return ToolTip {
                icon_name: String::new(),
                icon_pixmap: self.icons.clone(),
                title,
                description,
            };
        }

        let description = match (
            self.snapshot.pin_count,
            self.snapshot.ghost_count,
            self.snapshot.pins_hidden,
        ) {
            (0, _, _) => "左键区域截图 · 中键切换贴图显示".to_owned(),
            (pins, 0, true) => format!("当前 {pins} 张贴图（已隐藏）"),
            (pins, 0, false) => format!("当前 {pins} 张贴图"),
            (pins, ghosts, true) => format!("当前 {pins} 张贴图（已隐藏，{ghosts} 张鼠标穿透）"),
            (pins, ghosts, false) => format!("当前 {pins} 张贴图（{ghosts} 张鼠标穿透）"),
        };
        ToolTip {
            icon_name: String::new(),
            icon_pixmap: self.icons.clone(),
            title: "Scene".into(),
            description,
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        self.emit(Action::CaptureRegion);
    }

    fn secondary_activate(&mut self, _x: i32, _y: i32) {
        self.emit(Action::PinsToggle);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let toggle_label = if self.snapshot.pins_hidden {
            format!("显示全部贴图 ({})", self.snapshot.pin_count)
        } else {
            format!("隐藏全部贴图 ({})", self.snapshot.pin_count)
        };
        let toggle_action = if self.snapshot.pins_hidden {
            Action::PinsShow
        } else {
            Action::PinsHide
        };

        let mut items: Vec<MenuItem<Self>> = Vec::new();

        if self.snapshot.scrolling {
            items.push(
                StandardItem {
                    label: "完成长截图".into(),
                    activate: Box::new(|tray: &mut Self| tray.emit(Action::ScrollFinish)),
                    ..Default::default()
                }
                .into(),
            );
            items.push(
                StandardItem {
                    label: "取消长截图".into(),
                    activate: Box::new(|tray: &mut Self| tray.emit(Action::ScrollCancel)),
                    ..Default::default()
                }
                .into(),
            );
            items.push(MenuItem::Separator);
        }

        if self.snapshot.recording {
            let mm_ss = format_elapsed_mm_ss(self.snapshot.recording_elapsed_secs);
            items.push(
                StandardItem {
                    label: format!("停止录屏 ({mm_ss})"),
                    activate: Box::new(|tray: &mut Self| tray.emit(Action::RecordStop)),
                    ..Default::default()
                }
                .into(),
            );
            items.push(
                StandardItem {
                    label: if self.snapshot.recording_paused {
                        "继续录屏".into()
                    } else {
                        "暂停录屏".into()
                    },
                    activate: Box::new(|tray: &mut Self| tray.emit(Action::RecordPauseToggle)),
                    ..Default::default()
                }
                .into(),
            );
            items.push(
                StandardItem {
                    label: "取消录屏".into(),
                    activate: Box::new(|tray: &mut Self| tray.emit(Action::RecordCancel)),
                    ..Default::default()
                }
                .into(),
            );
            items.push(MenuItem::Separator);
        }

        items.extend([
            StandardItem {
                label: "区域截图".into(),
                activate: Box::new(|tray: &mut Self| tray.emit(Action::CaptureRegion)),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "延时 3 秒截图".into(),
                activate: Box::new(|tray: &mut Self| tray.emit(Action::CaptureDelay3s)),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "区域录屏".into(),
                enabled: !self.snapshot.recording && !self.snapshot.scrolling,
                activate: Box::new(|tray: &mut Self| tray.emit(Action::RecordRegion)),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "滚动长截图".into(),
                enabled: !self.snapshot.recording && !self.snapshot.scrolling,
                activate: Box::new(|tray: &mut Self| tray.emit_scroll_start()),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "文字识别".into(),
                enabled: !self.snapshot.recording && !self.snapshot.scrolling,
                activate: Box::new(|tray: &mut Self| tray.emit_ocr_start()),
                ..Default::default()
            }
            .into(),
            CheckmarkItem {
                label: "截图包含鼠标光标".into(),
                checked: self.snapshot.capture_show_cursor,
                activate: Box::new(|tray: &mut Self| tray.emit(Action::CaptureCursorToggle)),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "剪贴板贴图".into(),
                activate: Box::new(|tray: &mut Self| tray.emit(Action::PinClipboard)),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: format!("恢复上一张截图/贴图 ({})", self.snapshot.history_count),
                enabled: self.snapshot.history_count > 0,
                activate: Box::new(|tray: &mut Self| tray.emit(Action::PinReopenLast)),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: toggle_label,
                enabled: self.snapshot.pin_count > 0,
                activate: Box::new(move |tray: &mut Self| tray.emit(toggle_action)),
                ..Default::default()
            }
            .into(),
        ]);

        if self.snapshot.ghost_count > 0 {
            items.push(
                StandardItem {
                    label: format!("解除全部鼠标穿透 ({})", self.snapshot.ghost_count),
                    activate: Box::new(|tray: &mut Self| tray.emit(Action::PinsUnghost)),
                    ..Default::default()
                }
                .into(),
            );
        }

        items.push(
            StandardItem {
                label: "清空全部贴图".into(),
                enabled: self.snapshot.pin_count > 0,
                activate: Box::new(|tray: &mut Self| tray.emit(Action::PinsClear)),
                ..Default::default()
            }
            .into(),
        );
        items.push(MenuItem::Separator);
        items.push(
            StandardItem {
                label: "重新选择截屏显示器".into(),
                activate: Box::new(|tray: &mut Self| tray.emit(Action::ReauthDisplays)),
                ..Default::default()
            }
            .into(),
        );
        items.push(
            StandardItem {
                label: "退出 Scene".into(),
                activate: Box::new(|tray: &mut Self| tray.emit(Action::Quit)),
                ..Default::default()
            }
            .into(),
        );

        items
    }
}

/// Handle to the running system tray background service.
pub struct TrayHandle {
    cmd_tx: tokio_mpsc::UnboundedSender<TrayCommand>,
    thread: Option<JoinHandle<()>>,
}

impl TrayHandle {
    /// Spawn the SNI tray service on a dedicated lightweight tokio thread.
    pub fn spawn(tx: calloop::channel::Sender<TrayEvent>) -> Result<Self, ksni::Error> {
        let (cmd_tx, mut cmd_rx) = tokio_mpsc::unbounded_channel::<TrayCommand>();
        let (init_tx, init_rx) = std_mpsc::sync_channel::<Result<(), ksni::Error>>(1);

        let thread = thread::Builder::new()
            .name("scene-tray".into())
            .spawn(move || {
                let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    return;
                };
                rt.block_on(async move {
                    let tray = SceneTray {
                        tx,
                        snapshot: TraySnapshot::default(),
                        icons: render_tray_icons(),
                    };
                    let handle = match tray.spawn().await {
                        Ok(h) => {
                            let _ = init_tx.send(Ok(()));
                            h
                        }
                        Err(err) => {
                            let _ = init_tx.send(Err(err));
                            return;
                        }
                    };

                    while let Some(cmd) = cmd_rx.recv().await {
                        match cmd {
                            TrayCommand::Update(snapshot) => {
                                let _ = handle
                                    .update(move |tray: &mut SceneTray| {
                                        tray.snapshot = snapshot;
                                    })
                                    .await;
                            }
                            TrayCommand::Shutdown => {
                                handle.shutdown().await;
                                break;
                            }
                        }
                    }
                });
            })
            .map_err(|_| ksni::Error::WontShow)?;

        match init_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                cmd_tx,
                thread: Some(thread),
            }),
            Ok(Err(err)) => {
                let _ = thread.join();
                Err(err)
            }
            Err(_) => {
                let _ = thread.join();
                Err(ksni::Error::WontShow)
            }
        }
    }

    /// Push updated pin/ghost/visibility counts to the tray menu and tooltip.
    pub fn update(&self, snapshot: TraySnapshot) {
        let _ = self.cmd_tx.send(TrayCommand::Update(snapshot));
    }

    /// Shut down the system tray cleanly.
    pub fn shutdown(&mut self) {
        let _ = self.cmd_tx.send(TrayCommand::Shutdown);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for TrayHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Render the full Scene app logo (`assets/scene.svg`: dark faceted rounded-square tile,
/// four lime viewfinder corners, 11-hole ivory 5-petal hairpin emblem, and warm gold stamen)
/// at both 32x32 and 64x64 for crisp HiDPI system tray rendering.
pub fn render_tray_icons() -> Vec<Icon> {
    vec![render_tray_icon_sized(32), render_tray_icon_sized(64)]
}

/// Render the full Scene app logo (`assets/scene.svg`) at 32x32 as big-endian ARGB32 (`[A, R, G, B]`).
pub fn render_tray_icon() -> Icon {
    render_tray_icon_sized(32)
}

/// Render the full Scene app logo (`assets/scene.svg`) into a square `size x size` ARGB32 icon.
pub fn render_tray_icon_sized(size: u32) -> Icon {
    let scale = size as f32 / 512.0;
    let xf = Transform::from_scale(scale, scale);

    let mut pixmap = Pixmap::new(size, size).expect("tray pixmap allocation");

    // Clip mask matching `<rect x="32" y="32" width="448" height="448" rx="108"/>` in `assets/scene.svg`.
    let tile_path =
        build_rounded_rect_path(32.0, 32.0, 448.0, 448.0, 108.0).expect("rounded tile path");
    let mut clip_mask = Mask::new(size, size).expect("tray clip mask allocation");
    clip_mask.fill_path(&tile_path, FillRule::Winding, true, xf);

    // 1. Dark base tile (#1a1d24).
    let mut paint = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    paint.set_color_rgba8(26, 29, 36, 255);
    pixmap.fill_path(&tile_path, &paint, FillRule::Winding, xf, Some(&clip_mask));

    // 2. Faceted diagonal shading polygons (#12141a bottom-left, #232731 top-right).
    if let Some(bl_tri) = build_triangle_path((32.0, 296.0), (244.0, 480.0), (32.0, 480.0)) {
        paint.set_color_rgba8(18, 20, 26, 255);
        pixmap.fill_path(&bl_tri, &paint, FillRule::Winding, xf, Some(&clip_mask));
    }
    if let Some(tr_tri) = build_triangle_path((244.0, 32.0), (480.0, 32.0), (480.0, 268.0)) {
        paint.set_color_rgba8(35, 39, 49, 255);
        pixmap.fill_path(&tr_tri, &paint, FillRule::Winding, xf, Some(&clip_mask));
    }

    // 3. Four lime viewfinder corner brackets (#c8f526, opacity 0.86).
    if let Some(corners) = build_viewfinder_corners_path() {
        paint.set_color_rgba8(200, 245, 38, 219);
        let stroke = Stroke {
            width: 10.0_f32.max(1.25 / scale),
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Stroke::default()
        };
        pixmap.stroke_path(&corners, &paint, &stroke, xf, Some(&clip_mask));
    }

    // 4. Unified 11-hole 5-petal ivory hairpin emblem (#f4f3ec).
    if let Some(body_path) = build_hairpin_body_with_holes_path() {
        paint.set_color_rgba8(244, 243, 236, 255);
        pixmap.fill_path(&body_path, &paint, FillRule::EvenOdd, xf, Some(&clip_mask));
    }

    // 5. Warm gold center stamen dot (#f5b82e, r=7.71 in 512 space; keep >= 1.1px readable).
    let stamen_r = 7.71_f32.max(1.1 / scale);
    if let Some(stamen) = PathBuilder::from_circle(256.0, 256.0, stamen_r) {
        paint.set_color_rgba8(245, 184, 46, 255);
        pixmap.fill_path(&stamen, &paint, FillRule::Winding, xf, Some(&clip_mask));
    }

    // 6. Subtle rim highlight so the dark rounded tile stays crisp on pitch-black panels.
    paint.set_color_rgba8(255, 255, 255, 32);
    let rim_stroke = Stroke {
        width: 0.9 / scale,
        line_join: LineJoin::Round,
        ..Stroke::default()
    };
    pixmap.stroke_path(&tile_path, &paint, &rim_stroke, xf, Some(&clip_mask));

    Icon {
        width: size as i32,
        height: size as i32,
        data: premul_rgba_to_straight_argb32_be(pixmap.data()),
    }
}

fn build_rounded_rect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
    let r = r.min(w * 0.5).min(h * 0.5);
    let k = r * 0.552_284_8;
    let x1 = x + w;
    let y1 = y + h;
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x1 - r, y);
    pb.cubic_to(x1 - r + k, y, x1, y + r - k, x1, y + r);
    pb.line_to(x1, y1 - r);
    pb.cubic_to(x1, y1 - r + k, x1 - r + k, y1, x1 - r, y1);
    pb.line_to(x + r, y1);
    pb.cubic_to(x + r - k, y1, x, y1 - r + k, x, y1 - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish()
}

fn build_triangle_path(p0: (f32, f32), p1: (f32, f32), p2: (f32, f32)) -> Option<Path> {
    let mut pb = PathBuilder::new();
    pb.move_to(p0.0, p0.1);
    pb.line_to(p1.0, p1.1);
    pb.line_to(p2.0, p2.1);
    pb.close();
    pb.finish()
}

fn build_viewfinder_corners_path() -> Option<Path> {
    let mut pb = PathBuilder::new();
    pb.move_to(84.0, 120.0);
    pb.line_to(84.0, 84.0);
    pb.line_to(120.0, 84.0);

    pb.move_to(392.0, 84.0);
    pb.line_to(428.0, 84.0);
    pb.line_to(428.0, 120.0);

    pb.move_to(428.0, 392.0);
    pb.line_to(428.0, 428.0);
    pb.line_to(392.0, 428.0);

    pb.move_to(120.0, 428.0);
    pb.line_to(84.0, 428.0);
    pb.line_to(84.0, 392.0);
    pb.finish()
}

/// Push the continuous 5-petal rounded silhouette (`-96°` rotated, `512x512` space from `assets/scene.svg`).
fn push_hairpin_outer_contour(pb: &mut PathBuilder) {
    pb.move_to(198.67, 192.33);
    pb.cubic_to(185.64, 151.68, 206.87, 100.17, 238.30, 87.61);
    pb.cubic_to(271.66, 93.36, 303.14, 139.34, 298.84, 181.80);
    pb.cubic_to(333.47, 156.85, 389.02, 161.12, 410.68, 187.13);
    pb.cubic_to(415.52, 220.64, 381.52, 264.78, 339.81, 273.81);
    pb.cubic_to(374.24, 299.04, 387.35, 353.19, 369.30, 381.83);
    pb.cubic_to(338.93, 396.78, 286.44, 378.09, 264.96, 341.21);
    pb.cubic_to(251.61, 381.75, 204.15, 410.95, 171.34, 402.64);
    pb.cubic_to(147.73, 378.37, 149.29, 322.68, 177.73, 290.85);
    pb.cubic_to(135.05, 290.68, 92.61, 254.57, 90.38, 220.80);
    pb.cubic_to(106.16, 190.85, 159.61, 175.12, 198.67, 192.33);
    pb.close();
}

fn build_hairpin_body_with_holes_path() -> Option<Path> {
    const OUTER_ALMONDS: [[(f32, f32); 7]; 5] = [
        [
            (250.03, 199.19),
            (215.94, 168.10),
            (220.89, 136.38),
            (240.86, 111.95),
            (265.48, 131.70),
            (276.91, 161.70),
            (250.03, 199.19),
        ],
        [
            (308.18, 232.77),
            (327.22, 190.74),
            (358.91, 185.64),
            (388.32, 197.09),
            (377.15, 226.60),
            (352.15, 246.74),
            (308.18, 232.77),
        ],
        [
            (294.22, 298.45),
            (340.07, 303.57),
            (354.72, 332.13),
            (352.92, 363.64),
            (321.40, 362.13),
            (294.52, 344.58),
            (294.22, 298.45),
        ],
        [
            (227.44, 305.47),
            (236.74, 350.65),
            (214.10, 373.41),
            (183.58, 381.44),
            (175.27, 350.99),
            (183.66, 320.01),
            (227.44, 305.47),
        ],
        [
            (200.13, 244.12),
            (160.03, 266.93),
            (131.39, 252.43),
            (114.33, 225.89),
            (140.71, 208.57),
            (172.77, 206.97),
            (200.13, 244.12),
        ],
    ];

    const INNER_ALMONDS: [[(f32, f32); 7]; 5] = [
        [
            (268.75, 233.92),
            (269.11, 210.29),
            (279.36, 198.64),
            (292.72, 192.40),
            (293.99, 207.09),
            (289.03, 221.79),
            (268.75, 233.92),
        ],
        [
            (280.94, 261.30),
            (303.52, 254.34),
            (317.77, 260.49),
            (327.84, 271.27),
            (314.26, 277.02),
            (298.74, 276.85),
            (280.94, 261.30),
        ],
        [
            (258.67, 281.36),
            (272.26, 300.68),
            (270.82, 316.14),
            (263.68, 329.04),
            (254.01, 317.90),
            (249.38, 303.09),
            (258.67, 281.36),
        ],
        [
            (232.70, 266.37),
            (218.53, 285.28),
            (203.39, 288.67),
            (188.91, 285.87),
            (196.51, 273.24),
            (209.17, 264.26),
            (232.70, 266.37),
        ],
        [
            (238.94, 237.05),
            (216.58, 229.41),
            (208.67, 216.06),
            (206.86, 201.42),
            (221.22, 204.75),
            (233.68, 214.01),
            (238.94, 237.05),
        ],
    ];

    let mut pb = PathBuilder::new();
    push_hairpin_outer_contour(&mut pb);

    for pts in OUTER_ALMONDS.into_iter().chain(INNER_ALMONDS) {
        pb.move_to(pts[0].0, pts[0].1);
        pb.cubic_to(pts[1].0, pts[1].1, pts[2].0, pts[2].1, pts[3].0, pts[3].1);
        pb.cubic_to(pts[4].0, pts[4].1, pts[5].0, pts[5].1, pts[6].0, pts[6].1);
        pb.close();
    }

    // Center circular hole (slightly opened to r=15.0 in 512-space for crisp 32x32 stamen contrast
    // while keeping a clean ivory bridge before the inner almond tips at r=25.5).
    pb.push_circle(256.0, 256.0, 15.0);
    pb.finish()
}

/// Convert `tiny-skia` premultiplied RGBA8 bytes to straight-alpha big-endian ARGB32 (`[A, R, G, B]`)
/// required by freedesktop StatusNotifierItem (`ksni::Icon`).
fn premul_rgba_to_straight_argb32_be(premul_rgba: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; premul_rgba.len()];
    let (src_chunks, _) = premul_rgba.as_chunks::<4>();
    let (dst_chunks, _) = out.as_chunks_mut::<4>();
    for (s, d) in src_chunks.iter().zip(dst_chunks.iter_mut()) {
        let a = s[3];
        if a == 0 {
            *d = [0, 0, 0, 0];
        } else if a == 255 {
            *d = [255, s[0], s[1], s[2]];
        } else {
            let a_u32 = u32::from(a);
            let half = a_u32 / 2;
            let r = ((u32::from(s[0]) * 255 + half) / a_u32).min(255) as u8;
            let g = ((u32::from(s[1]) * 255 + half) / a_u32).min(255) as u8;
            let b = ((u32::from(s[2]) * 255 + half) / a_u32).min(255) as u8;
            *d = [a, r, g, b];
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn premul_rgba_to_straight_argb32_be_unpremultiplies_and_reorders_cleanly() {
        // [R_premul, G_premul, B_premul, A]
        let input = [
            0, 0, 0, 0, // transparent
            200, 245, 38, 255, // opaque Scene lime
            100, 123, 19, 128, // ~50% premultiplied lime
        ];
        let out = premul_rgba_to_straight_argb32_be(&input);
        assert_eq!(&out[0..4], &[0, 0, 0, 0]);
        assert_eq!(&out[4..8], &[255, 200, 245, 38]);
        assert_eq!(out[8], 128);
        assert!((i16::from(out[9]) - 199).abs() <= 2);
        assert!((i16::from(out[10]) - 245).abs() <= 2);
        assert!((i16::from(out[11]) - 38).abs() <= 2);
    }

    #[test]
    fn tray_icon_renders_full_app_logo_at_32_and_64() {
        let icons = render_tray_icons();
        assert_eq!(icons.len(), 2);
        assert_eq!((icons[0].width, icons[0].height), (32, 32));
        assert_eq!((icons[1].width, icons[1].height), (64, 64));

        for icon in &icons {
            let size = icon.width as usize;
            assert_eq!(icon.data.len(), size * size * 4);

            // Outer 4 corners remain strictly transparent (rounded tile inset at 32/512).
            for (x, y) in [(0, 0), (size - 1, 0), (0, size - 1), (size - 1, size - 1)] {
                let off = (y * size + x) * 4;
                assert_eq!(icon.data[off], 0, "corner ({x}, {y}) should be transparent");
            }

            let (pixels, _) = icon.data.as_chunks::<4>();
            // Dark rounded tile pixels must cover substantial interior area.
            let dark_tile_pixels = pixels
                .iter()
                .filter(|p| p[0] >= 240 && p[1] <= 50 && p[2] <= 55 && p[3] <= 65)
                .count();
            assert!(
                dark_tile_pixels >= size * size / 5,
                "expected dark faceted tile pixels at {size}px, got {dark_tile_pixels}"
            );

            // Ivory white hairpin petals must be clearly visible.
            let ivory_pixels = pixels
                .iter()
                .filter(|p| p[0] >= 220 && p[1] >= 220 && p[2] >= 220 && p[3] >= 210)
                .count();
            assert!(
                ivory_pixels >= size * size / 16,
                "expected substantial ivory petal body at {size}px, got {ivory_pixels}"
            );

            // Lime viewfinder corner brackets (#c8f526) must be present.
            let lime_pixels = pixels
                .iter()
                .filter(|p| p[0] >= 180 && p[2] > p[1] && p[1] >= 110 && p[3] <= 90)
                .count();
            assert!(
                lime_pixels >= 8,
                "expected lime viewfinder corner brackets at {size}px, got {lime_pixels}"
            );

            // Center pixel must display the warm gold stamen (#f5b82e) from assets/scene.svg.
            let mid = size / 2;
            let center = (mid * size + mid) * 4;
            let [ca, cr, cg, cb] = [
                icon.data[center],
                icon.data[center + 1],
                icon.data[center + 2],
                icon.data[center + 3],
            ];
            assert!(ca >= 180, "center stamen alpha too low at {size}px: {ca}");
            assert!(
                cr > cg && cg > cb && cr >= 150 && cb <= 100,
                "center stamen should be warm gold at {size}px, got ARGB=[{ca}, {cr}, {cg}, {cb}]"
            );
        }
    }

    #[test]
    fn tray_menu_and_tooltip_reflect_recording_and_cursor_state() {
        assert_eq!(format_elapsed_mm_ss(0), "00:00");
        assert_eq!(format_elapsed_mm_ss(65), "01:05");
        assert_eq!(format_elapsed_mm_ss(3661), "61:01");

        let (tx, _rx) = calloop::channel::channel::<TrayEvent>();
        let mut tray = SceneTray {
            tx,
            snapshot: TraySnapshot {
                capture_show_cursor: true,
                ..TraySnapshot::default()
            },
            icons: render_tray_icons(),
        };

        // Idle state: tooltip is "Scene", menu includes "区域录屏", "滚动长截图", and checked cursor.
        assert_eq!(tray.tool_tip().title, "Scene");
        let idle_menu = tray.menu();
        assert!(idle_menu.iter().any(|item| matches!(
            item,
            MenuItem::Standard(StandardItem { label, enabled: true, .. }) if label == "区域录屏"
        )));
        assert!(idle_menu.iter().any(|item| matches!(
            item,
            MenuItem::Standard(StandardItem { label, enabled: true, .. }) if label == "滚动长截图"
        )));
        assert!(idle_menu.iter().any(|item| matches!(
            item,
            MenuItem::Standard(StandardItem { label, enabled: true, .. }) if label == "文字识别"
        )));
        assert!(idle_menu.iter().any(|item| matches!(
            item,
            MenuItem::Checkmark(CheckmarkItem { label, checked: true, .. }) if label == "截图包含鼠标光标"
        )));

        // Active scrolling state: top items show finish & cancel.
        tray.snapshot.scrolling = true;
        assert_eq!(tray.tool_tip().title, "Scene — 滚动长截图中");
        let scroll_menu = tray.menu();
        assert!(matches!(
            &scroll_menu[0],
            MenuItem::Standard(StandardItem { label, .. }) if label == "完成长截图"
        ));
        assert!(matches!(
            &scroll_menu[1],
            MenuItem::Standard(StandardItem { label, .. }) if label == "取消长截图"
        ));
        tray.snapshot.scrolling = false;

        // Active recording state: top items show stop/pause/cancel & tooltip shows elapsed time.
        tray.snapshot.recording = true;
        tray.snapshot.recording_paused = false;
        tray.snapshot.recording_elapsed_secs = 83;
        assert_eq!(tray.tool_tip().title, "Scene — 录制中 01:23");
        let rec_menu = tray.menu();
        assert!(matches!(
            &rec_menu[0],
            MenuItem::Standard(StandardItem { label, .. }) if label == "停止录屏 (01:23)"
        ));
        assert!(matches!(
            &rec_menu[1],
            MenuItem::Standard(StandardItem { label, .. }) if label == "暂停录屏"
        ));
        assert!(matches!(
            &rec_menu[2],
            MenuItem::Standard(StandardItem { label, .. }) if label == "取消录屏"
        ));

        // Paused recording state swaps label to "继续录屏".
        tray.snapshot.recording_paused = true;
        assert_eq!(tray.tool_tip().title, "Scene — 录屏暂停 01:23");
        let paused_menu = tray.menu();
        assert!(matches!(
            &paused_menu[1],
            MenuItem::Standard(StandardItem { label, .. }) if label == "继续录屏"
        ));
    }
}
