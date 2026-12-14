//! Eyedropper: hold Alt and click anywhere to copy the color there as hex (without #); with the
//! pen it becomes the pen's colour. While Alt is held, a small label next to the mouse shows
//! the color under it.
//!
//! The color is read back from the picture the graphics card just made, so it's what's on
//! the screen. On the board that's before the HUD is drawn: selection frames, teammates'
//! cursors and the dark strip at the bottom don't change it. On panels it's after.

use std::time::{Duration, Instant};

use crossbeam_channel::Receiver;
use egui::{Color32, Rect, Stroke, StrokeKind, Vec2};

use crate::app::App;
use crate::theme;

/// The label comes this long after Alt went down (so Alt+Tab doesn't flash it).
const LABEL_AFTER: Duration = Duration::from_millis(150);
const COPIED_FOR: Duration = Duration::from_millis(1200);

#[derive(Default)]
pub struct Picker {
    /// Since when Alt is held with the mouse over the window.
    since: Option<Instant>,
    /// Alt+click here, not looked up yet.
    click: Option<(u32, u32)>,
    /// The mouse button that went down for us comes up for us too.
    pub pressed: bool,
    /// A pixel on its way from the graphics card, and whether it was clicked.
    pending: Option<(wgpu::Buffer, Receiver<bool>, bool)>,
    /// The color under the mouse.
    color: Option<[u8; 3]>,
    copied: Option<(String, Instant)>,
}

impl Picker {
    /// Needs another frame soon.
    pub fn busy(&self) -> bool {
        self.since.is_some() || self.click.is_some() || self.pending.is_some()
    }

    /// Read the pixel that's wanted from `tex` as it is at this point of the frame. The copy
    /// runs with the frame's commands; call `sent` once those are submitted.
    pub fn read(&mut self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, tex: &wgpu::Texture, mouse: (u32, u32)) -> Option<wgpu::Buffer> {
        if self.pending.is_some() || (self.since.is_none() && self.click.is_none()) {
            return None;
        }
        let (x, y) = self.click.unwrap_or(mouse);
        if x >= tex.width() || y >= tex.height() {
            self.click = None;
            return None;
        }
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("eyedropper"),
            size: 4,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { texture: tex, mip_level: 0, origin: wgpu::Origin3d { x, y, z: 0 }, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyBufferInfo { buffer: &buffer, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: None, rows_per_image: None } },
            wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
        );
        Some(buffer)
    }

    pub fn sent(&mut self, buffer: wgpu::Buffer) {
        let (tx, rx) = crossbeam_channel::bounded(1);
        buffer.slice(..).map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r.is_ok());
        });
        self.pending = Some((buffer, rx, self.click.take().is_some()));
    }

    /// The pixel that arrived: its color, and whether it was clicked.
    fn arrived(&mut self, device: &wgpu::Device, format: wgpu::TextureFormat) -> Option<([u8; 3], bool)> {
        let (buffer, rx, clicked) = self.pending.as_ref()?;
        let _ = device.poll(wgpu::PollType::Poll);
        let ok = rx.try_recv().ok()?;
        let got = ok.then_some(()).and_then(|()| {
            let d = buffer.slice(..).get_mapped_range().ok()?;
            Some((rgb(format, [d[0], d[1], d[2], d[3]]), *clicked))
        });
        self.pending = None;
        got
    }
}

/// The surface formats a pixel can be read from.
pub fn readable(format: wgpu::TextureFormat) -> bool {
    use wgpu::TextureFormat::*;
    matches!(format, Bgra8Unorm | Bgra8UnormSrgb | Rgba8Unorm | Rgba8UnormSrgb)
}

fn rgb(format: wgpu::TextureFormat, p: [u8; 4]) -> [u8; 3] {
    use wgpu::TextureFormat::*;
    if matches!(format, Bgra8Unorm | Bgra8UnormSrgb) { [p[2], p[1], p[0]] } else { [p[0], p[1], p[2]] }
}

fn hex([r, g, b]: [u8; 3]) -> String {
    format!("{r:02X}{g:02X}{b:02X}")
}

impl App {
    /// Alt is held for the eyedropper. (Ctrl+Alt is AltGr, which types letters.)
    pub fn picking(&self) -> bool {
        self.mods.alt_key()
            && !self.right_alt // (Right Alt + click on a teammate's picture is a timeout)
            && !self.mods.control_key()
            && !self.mods.super_key()
            && self.gpu.can_pick
            && self.cursor_in_window
            && self.splash.is_none()
            && matches!(self.tool.drag, crate::tools::Drag::None)
    }

    pub fn pick_click(&mut self) {
        self.picker.click = Some(self.mouse_pixel());
        self.picker.pressed = true;
        self.window.request_redraw();
    }

    pub fn mouse_pixel(&self) -> (u32, u32) {
        (self.cursor.x.max(0.0) as u32, self.cursor.y.max(0.0) as u32)
    }

    pub fn pump_picker(&mut self) {
        if !self.picking() {
            (self.picker.since, self.picker.color) = (None, None);
        } else if self.picker.since.is_none() {
            self.picker.since = Some(Instant::now());
        }
        let Some((color, clicked)) = self.picker.arrived(&self.gpu.device, self.gpu.config.format) else { return };
        self.picker.color = Some(color);
        if !clicked {
            return;
        }
        let hex = hex(color);
        if self.tool.pen.is_some_and(crate::draw::Pen::draws) {
            self.set_pen_color(color); // with the pen: its colour
            self.set_status(format!("Pen colour {hex}"));
            return;
        }
        // (Test copies leave the clipboard alone: someone is working on this PC.)
        let ok = crate::ffmpeg::test_copy() || arboard::Clipboard::new().and_then(|mut cb| cb.set_text(hex.clone())).is_ok();
        if ok {
            self.set_status(format!("Copied {hex}"));
            self.picker.copied = Some((hex, Instant::now()));
        } else {
            self.set_status("Couldn't reach the clipboard");
        }
    }
}

/// The label by the mouse, on top of everything.
pub fn draw(app: &App, ctx: &egui::Context) {
    let p = &app.picker;
    let Some(since) = p.since else { return };
    ctx.set_cursor_icon(egui::CursorIcon::Crosshair);
    let Some(color) = p.color.filter(|_| since.elapsed() >= LABEL_AFTER) else { return };
    let code = hex(color);
    let copied = p.copied.as_ref().is_some_and(|(c, t)| *c == code && t.elapsed() < COPIED_FOR);
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Debug, egui::Id::unique("eyedropper")));
    let text = painter.layout_no_wrap(if copied { format!("{code} copied") } else { code }, theme::rubik(14.0), theme::WHITE);
    let size = Vec2::new(text.size().x + 46.0, 32.0);
    let ppp = ctx.pixels_per_point();
    let mouse = egui::pos2(app.cursor.x as f32 / ppp, app.cursor.y as f32 / ppp);
    let screen = ctx.content_rect();
    // Below right of the mouse; on the other side where there's no room.
    let mut at = mouse + Vec2::splat(18.0);
    if at.x + size.x > screen.right() - 4.0 {
        at.x = mouse.x - 18.0 - size.x;
    }
    if at.y + size.y > screen.bottom() - 4.0 {
        at.y = mouse.y - 18.0 - size.y;
    }
    let r = Rect::from_min_size(at, size);
    painter.rect(r, 10.0, Color32::from_rgb(0x12, 0x13, 0x16), Stroke::new(1.0, theme::ZOOM_BORDER), StrokeKind::Inside);
    let swatch = Rect::from_center_size(egui::pos2(r.left() + 18.0, r.center().y), Vec2::splat(18.0));
    let fill = Color32::from_rgb(color[0], color[1], color[2]);
    painter.rect(swatch, 5.0, fill, Stroke::new(1.0, Color32::from_white_alpha(50)), StrokeKind::Inside);
    painter.galley(egui::pos2(r.left() + 35.0, r.center().y - text.size().y * 0.5), text, theme::WHITE);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_has_no_hash_and_keeps_zeros() {
        assert_eq!(hex([0xc2, 0xbc, 0xff]), "C2BCFF");
        assert_eq!(hex([0, 10, 0]), "000A00");
        assert_eq!(rgb(wgpu::TextureFormat::Bgra8Unorm, [1, 2, 3, 255]), [3, 2, 1]);
        assert_eq!(rgb(wgpu::TextureFormat::Rgba8Unorm, [1, 2, 3, 255]), [1, 2, 3]);
    }
}
