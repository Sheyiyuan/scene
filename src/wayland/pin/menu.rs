//! Self-drawn flat-minimal dual-theme right-click context menu (`Layer::Overlay`) for pins.

use smithay_client_toolkit::{
    compositor::CompositorState,
    shell::{
        WaylandSurface,
        wlr_layer::{Anchor, KeyboardInteractivity, Layer, LayerShell, LayerSurface},
    },
    shm::{Shm, slot::SlotPool},
};
use tiny_skia::{Color, FillRule, Paint, Pixmap, Transform};
use wayland_client::{
    QueueHandle,
    protocol::{wl_shm, wl_surface},
};
use wayland_protocols::wp::{
    fractional_scale::v1::client::{
        wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
        wp_fractional_scale_v1::WpFractionalScaleV1,
    },
    viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter},
};

use crate::{
    action::{Action, Keymap},
    geometry::{MonitorRect, physical_size},
    text::TextEngine,
    theme::{self, CONTROL_RADIUS, IconKind, PANEL_RADIUS, rgba_tuple, rgba_with_alpha},
    wayland::{DaemonState, ScaleTarget},
};

use super::PinWindow;

pub(super) const MENU_SHADOW_PAD: i32 = 16;
pub(super) const MENU_CARD_W: f32 = 228.0;
pub(super) const MENU_ROW_H: f32 = 30.0;
pub(super) const MENU_PAD_Y: f32 = 6.0;
pub(super) const MENU_PAD_X: f32 = 6.0;
pub(super) const MENU_SEP_H: f32 = 9.0;

/// Single entry in the pin right-click [`ContextMenu`].
#[derive(Debug, Clone)]
pub struct MenuEntry {
    pub action: Action,
    pub label: String,
    pub shortcut: Option<String>,
    pub icon: Option<IconKind>,
    pub danger: bool,
    pub separator_before: bool,
}

/// Compact standalone flat-minimal dual-theme context menu (`Layer::Overlay`).
pub struct ContextMenu {
    pub id: u64,
    pub pin_id: u64,
    pub entries: Vec<MenuEntry>,
    pub hovered_index: Option<usize>,
    pub layer: LayerSurface,
    pub viewport: Option<WpViewport>,
    pub fractional_scale_obj: Option<WpFractionalScaleV1>,
    pub pool: SlotPool,
    pub pixmap: Option<Pixmap>,
    pub surface_w: u32,
    pub surface_h: u32,
    pub integer_scale: i32,
    pub fractional_scale: Option<f64>,
    pub configured: bool,
    pub needs_redraw: bool,
    pub frame_pending: bool,
    pub keyboard_focused: bool,
}

impl ContextMenu {
    #[allow(clippy::too_many_arguments)]
    pub fn open_for_pin(
        menu_id: u64,
        pin: &PinWindow,
        cursor_local_on_monitor: (i32, i32),
        monitor_bounds: Option<MonitorRect>,
        keymap: &Keymap,
        compositor: &CompositorState,
        layer_shell: &LayerShell,
        shm: &Shm,
        viewporter: Option<&WpViewporter>,
        fractional_scale_mgr: Option<&WpFractionalScaleManagerV1>,
        qh: &QueueHandle<DaemonState>,
    ) -> Result<Self, String> {
        let entries = build_menu_entries(
            pin.annotating,
            pin.transform.ghost,
            pin.transform.collapsed,
            keymap,
        );
        let card_h = menu_card_height(&entries);
        let (surface_w, surface_h) = menu_surface_size(&entries);
        let (margin_x, margin_y) =
            compute_menu_margins(cursor_local_on_monitor, card_h, monitor_bounds);

        let wl_surface = compositor.create_surface(qh);
        let viewport = viewporter.map(|vp| vp.get_viewport(&wl_surface, qh, ()));
        let fractional_scale_obj = fractional_scale_mgr
            .map(|mgr| mgr.get_fractional_scale(&wl_surface, qh, ScaleTarget::Menu(menu_id)));

        let layer = layer_shell.create_layer_surface(
            qh,
            wl_surface,
            Layer::Overlay,
            Some("scene-menu"),
            pin.output.as_ref(),
        );
        layer.set_anchor(Anchor::TOP | Anchor::LEFT);
        layer.set_exclusive_zone(-1);
        layer.set_margin(margin_y, 0, 0, margin_x);
        layer.set_size(surface_w, surface_h);
        layer.set_keyboard_interactivity(KeyboardInteractivity::OnDemand);
        layer.commit();

        let init_bytes = ((surface_w as usize) * (surface_h as usize) * 4 * 4).max(128 * 1024);
        let pool =
            SlotPool::new(init_bytes, shm).map_err(|e| format!("menu SlotPool failed: {e}"))?;

        let initial_scale = pin.surface.as_ref().and_then(|s| s.fractional_scale);

        Ok(Self {
            id: menu_id,
            pin_id: pin.id,
            entries,
            hovered_index: None,
            layer,
            viewport,
            fractional_scale_obj,
            pool,
            pixmap: None,
            surface_w,
            surface_h,
            integer_scale: pin.surface.as_ref().map_or(1, |s| s.integer_scale),
            fractional_scale: initial_scale,
            configured: false,
            needs_redraw: true,
            frame_pending: false,
            keyboard_focused: false,
        })
    }

    pub fn wl_surface(&self) -> &wl_surface::WlSurface {
        self.layer.wl_surface()
    }

    pub fn destroy(&mut self) {
        if let Some(fs) = self.fractional_scale_obj.take() {
            fs.destroy();
        }
        if let Some(vp) = self.viewport.take() {
            vp.destroy();
        }
    }

    pub fn effective_scale(&self) -> f64 {
        if let Some(fs) = self.fractional_scale
            && self.viewport.is_some()
        {
            return fs;
        }
        f64::from(self.integer_scale.max(1))
    }

    pub fn hit_test(&self, pos: (f64, f64)) -> Option<usize> {
        hit_test_menu_entries(&self.entries, pos)
    }

    pub fn draw(&mut self, text: &mut TextEngine, qh: &QueueHandle<DaemonState>) {
        if !self.configured || self.frame_pending {
            return;
        }

        let scale = self.effective_scale();
        let scale_f = scale as f32;
        let (phys_w, phys_h) = physical_size(self.surface_w, self.surface_h, scale);
        if phys_w == 0 || phys_h == 0 {
            return;
        }

        let need_new = self
            .pixmap
            .as_ref()
            .is_none_or(|p| p.width() != phys_w || p.height() != phys_h);
        if need_new {
            self.pixmap = Pixmap::new(phys_w, phys_h);
        }
        let Some(pixmap) = self.pixmap.as_mut() else {
            return;
        };
        render_menu_pixmap(pixmap, &self.entries, self.hovered_index, text, scale_f);

        let stride = (phys_w * 4) as i32;
        let Ok((buffer, canvas)) = self.pool.create_buffer(
            phys_w as i32,
            phys_h as i32,
            stride,
            wl_shm::Format::Argb8888,
        ) else {
            return;
        };

        theme::copy_pixmap_to_shm_argb8888(pixmap, canvas);

        let wl_surface = self.layer.wl_surface();
        if let Some(vp) = &self.viewport {
            wl_surface.set_buffer_scale(1);
            vp.set_destination(self.surface_w as i32, self.surface_h as i32);
        } else {
            wl_surface.set_buffer_scale(self.integer_scale.max(1));
        }

        wl_surface.damage_buffer(0, 0, phys_w as i32, phys_h as i32);
        wl_surface.frame(qh, wl_surface.clone());
        if buffer.attach_to(wl_surface).is_ok() {
            self.layer.commit();
            self.needs_redraw = false;
            self.frame_pending = true;
        }
    }
}

pub(super) fn build_menu_entries(
    annotating: bool,
    ghost: bool,
    collapsed: bool,
    keymap: &Keymap,
) -> Vec<MenuEntry> {
    let entry = |action: Action,
                 label: &str,
                 icon: Option<IconKind>,
                 danger: bool,
                 separator_before: bool| MenuEntry {
        action,
        label: label.to_owned(),
        shortcut: keymap.display_shortcut(action),
        icon,
        danger,
        separator_before,
    };

    let annotate_label = if annotating {
        "退出二次批注"
    } else {
        "原地二次批注"
    };
    let ghost_label = if ghost {
        "关闭鼠标穿透"
    } else {
        "开启鼠标穿透"
    };
    let (collapse_label, collapse_icon) = if collapsed {
        ("展开原图", IconKind::Expand)
    } else {
        ("折叠为缩略图", IconKind::Collapse)
    };

    vec![
        entry(
            Action::PinCopy,
            "复制图片",
            Some(IconKind::Copy),
            false,
            false,
        ),
        entry(
            Action::PinSave,
            "保存 PNG",
            Some(IconKind::Save),
            false,
            false,
        ),
        entry(
            Action::PinSaveAs,
            "另存为…",
            Some(IconKind::FolderDown),
            false,
            false,
        ),
        entry(Action::PinOcr, "识别文字", Some(IconKind::Ocr), false, true),
        entry(
            Action::PinQr,
            "识别二维码",
            Some(IconKind::QrCode),
            false,
            false,
        ),
        entry(
            Action::PinAnnotateToggle,
            annotate_label,
            Some(IconKind::Annotate),
            false,
            true,
        ),
        entry(
            Action::PinGhostToggle,
            ghost_label,
            Some(IconKind::Ghost),
            false,
            true,
        ),
        entry(
            Action::PinResetZoom,
            "重置 100% 大小",
            Some(IconKind::ResetZoom),
            false,
            false,
        ),
        entry(
            Action::PinFlipH,
            "水平翻转",
            Some(IconKind::FlipH),
            false,
            false,
        ),
        entry(
            Action::PinCollapseToggle,
            collapse_label,
            Some(collapse_icon),
            false,
            false,
        ),
        entry(
            Action::PinClose,
            "关闭贴图",
            Some(IconKind::Close),
            true,
            true,
        ),
    ]
}

pub(super) fn menu_card_height(entries: &[MenuEntry]) -> f32 {
    let sep_count = entries.iter().filter(|e| e.separator_before).count() as f32;
    MENU_PAD_Y * 2.0 + entries.len() as f32 * MENU_ROW_H + sep_count * MENU_SEP_H
}

pub(super) fn menu_surface_size(entries: &[MenuEntry]) -> (u32, u32) {
    let card_h = menu_card_height(entries);
    let pad = MENU_SHADOW_PAD as u32;
    (
        MENU_CARD_W.ceil() as u32 + pad * 2,
        card_h.ceil() as u32 + pad * 2,
    )
}

pub(super) fn compute_menu_margins(
    cursor_local_on_monitor: (i32, i32),
    card_h: f32,
    monitor_bounds: Option<MonitorRect>,
) -> (i32, i32) {
    // Clamp card within monitor bounds so small pins never truncate the menu.
    let mut card_x = cursor_local_on_monitor.0 + 4;
    let mut card_y = cursor_local_on_monitor.1 + 4;
    if let Some(m) = monitor_bounds {
        let max_x = (m.width - MENU_CARD_W.ceil() as i32 - 8).max(8);
        let max_y = (m.height - card_h.ceil() as i32 - 8).max(8);
        if card_x > max_x {
            card_x = (cursor_local_on_monitor.0 - MENU_CARD_W.ceil() as i32 - 4).clamp(8, max_x);
        } else {
            card_x = card_x.clamp(8, max_x);
        }
        if card_y > max_y {
            card_y = (cursor_local_on_monitor.1 - card_h.ceil() as i32 - 4).clamp(8, max_y);
        } else {
            card_y = card_y.clamp(8, max_y);
        }
    }
    (card_x - MENU_SHADOW_PAD, card_y - MENU_SHADOW_PAD)
}

pub(super) fn hit_test_menu_entries(entries: &[MenuEntry], pos: (f64, f64)) -> Option<usize> {
    let px = pos.0 as f32;
    let py = pos.1 as f32;
    let pad = MENU_SHADOW_PAD as f32;
    if px < pad + MENU_PAD_X || px > pad + MENU_CARD_W - MENU_PAD_X {
        return None;
    }
    let mut y = pad + MENU_PAD_Y;
    for (idx, entry) in entries.iter().enumerate() {
        if entry.separator_before {
            y += MENU_SEP_H;
        }
        if py >= y && py < y + MENU_ROW_H {
            return Some(idx);
        }
        y += MENU_ROW_H;
    }
    None
}

pub(super) fn render_menu_pixmap(
    pixmap: &mut Pixmap,
    entries: &[MenuEntry],
    hovered_index: Option<usize>,
    text: &mut TextEngine,
    scale_f: f32,
) {
    pixmap.fill(Color::TRANSPARENT);

    let pal = theme::palette();
    let pad = MENU_SHADOW_PAD as f32;
    let card_h = menu_card_height(entries);
    theme::draw_capsule(
        pixmap,
        pad,
        pad,
        MENU_CARD_W,
        card_h,
        PANEL_RADIUS,
        true,
        scale_f,
    );

    let xf = Transform::from_scale(scale_f, scale_f);
    let mut y = pad + MENU_PAD_Y;
    for (idx, entry) in entries.iter().enumerate() {
        if entry.separator_before {
            let sep_y = y + MENU_SEP_H * 0.5;
            if let Some(rect) = tiny_skia::Rect::from_xywh(
                pad + 12.0,
                sep_y,
                MENU_CARD_W - 24.0,
                (1.0 / scale_f).max(0.75),
            ) {
                let mut p = Paint::default();
                p.set_color_rgba8(pal.sep[0], pal.sep[1], pal.sep[2], pal.sep[3]);
                pixmap.fill_rect(rect, &p, xf, None);
            }
            y += MENU_SEP_H;
        }

        let hovered = hovered_index == Some(idx);
        if hovered
            && let Some(hl) = theme::rounded_rect_path(
                pad + MENU_PAD_X,
                y + 1.0,
                MENU_CARD_W - MENU_PAD_X * 2.0,
                MENU_ROW_H - 2.0,
                CONTROL_RADIUS,
            )
        {
            let mut paint = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            if entry.danger {
                paint.set_color_rgba8(
                    pal.danger_hover_bg[0],
                    pal.danger_hover_bg[1],
                    pal.danger_hover_bg[2],
                    pal.danger_hover_bg[3],
                );
            } else {
                paint.set_color_rgba8(
                    pal.surface_hover[0],
                    pal.surface_hover[1],
                    pal.surface_hover[2],
                    pal.surface_hover[3],
                );
            }
            pixmap.fill_path(&hl, &paint, FillRule::Winding, xf, None);
        }

        let fg = if entry.danger && hovered {
            rgba_tuple(pal.danger_hover_fg)
        } else {
            rgba_tuple(pal.text_primary)
        };

        let icon_fg = if entry.danger && hovered {
            rgba_tuple(pal.danger_hover_fg)
        } else if hovered {
            rgba_tuple(pal.text_primary)
        } else {
            rgba_tuple(pal.text_secondary)
        };

        if let Some(icon) = entry.icon {
            theme::draw_icon(
                pixmap,
                icon,
                pad + MENU_PAD_X + 14.0,
                y + MENU_ROW_H * 0.5,
                13.0,
                icon_fg,
                scale_f,
            );
        }

        let label_x = pad + MENU_PAD_X + 28.0;
        let text_y = y + (MENU_ROW_H - 16.5) * 0.5;
        text.draw_label(
            pixmap,
            &entry.label,
            label_x,
            text_y,
            126.0,
            12.5,
            false,
            fg,
            scale_f,
        );

        if let Some(shortcut) = &entry.shortcut {
            let sc_color = if hovered && entry.danger {
                rgba_with_alpha(pal.danger_hover_fg, 224)
            } else if hovered {
                rgba_tuple(pal.text_primary)
            } else {
                rgba_tuple(pal.text_secondary)
            };
            let (sw, _) = text.measure_label(shortcut, 11.0, true);
            let sc_x = pad + MENU_CARD_W - MENU_PAD_X - 10.0 - sw;
            text.draw_label(
                pixmap,
                shortcut,
                sc_x.max(label_x + 92.0),
                y + (MENU_ROW_H - 14.5) * 0.5,
                sw + 4.0,
                11.0,
                true,
                sc_color,
                scale_f,
            );
        }

        y += MENU_ROW_H;
    }
}
