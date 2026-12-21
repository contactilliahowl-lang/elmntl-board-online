//! Following a teammate on a live board (their picture in the online bar): our view stays on
//! what they see - place and zoom - until we move ourselves, click the board, press Esc or
//! "Stop following".

use super::sync::view_of;
use super::*;

/// How quickly our view catches up with theirs (seconds to get ~63 % of the way). Their view
/// comes ~30 times a second; this makes one movement of it.
const CATCH_UP: f64 = 0.09;

pub struct Follow {
    /// The board it's on (`MediaStore::owner`). While following, nobody sees our cursor there.
    pub(super) tab: u64,
    pub peer: u32,
    pub name: String,
    pub color: egui::Color32,
    /// Where we put the camera last: if it's somewhere else, the user moved it.
    at: (DVec2, f64),
    last: Instant,
}

impl App {
    /// Their picture was clicked: follow them, or stop if we already do.
    pub fn follow_peer(&mut self, id: u32) {
        let again = self.follow.as_ref().is_some_and(|f| f.peer == id);
        self.stop_following();
        if again {
            return;
        }
        let Some(p) = self.online.as_ref().and_then(|o| o.peers.get(&id)) else { return };
        let Some((center, zoom)) = view_of(p, &self.camera) else {
            let msg = format!("Can't see where {} is yet: they or the server need the newest version", p.name);
            self.set_status(msg);
            return;
        };
        let (name, color, follow) = (p.name.clone(), p.color, p.view.is_some());
        log::info!("online: going to {name} ({:.1}, {:.1}, zoom {zoom:.4})", center.x, center.y);
        self.commit_edit();
        self.motion.fly_to(&self.camera, center, zoom);
        // (An older app only says where their cursor is: we go there once.)
        if follow {
            let at = (self.camera.center, self.camera.zoom);
            self.follow = Some(Follow { tab: self.media.owner, peer: id, name, color, at, last: Instant::now() });
        }
        self.window.request_redraw();
    }

    pub fn stop_following(&mut self) {
        if let Some(f) = self.follow.take() {
            log::info!("online: stopped following {}", f.name);
            self.motion.stop();
            self.window.request_redraw();
        }
    }

    /// Every frame: move the view (our own movements, or after the one we follow). True while
    /// it's still moving.
    pub(super) fn tick_view(&mut self) -> bool {
        let target = self.follow.as_ref().and_then(|f| {
            let ours = f.tab == self.media.owner
                && f.at == (self.camera.center, self.camera.zoom)
                && self.motion.zoom_target.is_none()
                && self.editing.is_none();
            let p = self.online.as_ref()?.peers.get(&f.peer)?;
            view_of(p, &self.camera).filter(|_| ours && p.view.is_some())
        });
        let Some((center, zoom)) = target else {
            if let Some(f) = self.follow.take() {
                // (They left, or we went our own way: that movement goes on.)
                log::info!("online: stopped following {}", f.name);
            }
            return self.motion.tick(&mut self.camera);
        };
        self.motion.fly_on_to(center, zoom);
        let flying = self.motion.flying();
        let mut moving = self.motion.tick(&mut self.camera);
        if let Some(f) = &mut self.follow {
            let dt = f.last.elapsed().as_secs_f64().min(0.05);
            f.last = Instant::now();
            if !flying {
                moving = chase(&mut self.camera, center, zoom, dt);
            }
            f.at = (self.camera.center, self.camera.zoom);
        }
        moving
    }
}

/// One step towards another view. The edges of the window move evenly, so when they zoom to a
/// point, that point stays where it is for us too. False when we're there.
fn chase(cam: &mut Camera, center: DVec2, zoom: f64, dt: f64) -> bool {
    let off = (center - cam.center).length() * zoom;
    if off < 0.2 && (zoom / cam.zoom - 1.0).abs() < 0.0002 {
        (cam.center, cam.zoom) = (center, zoom);
        return false;
    }
    let k = 1.0 - (-dt / CATCH_UP).exp();
    cam.center += (center - cam.center) * k;
    let (from, to) = (1.0 / cam.zoom, 1.0 / zoom);
    cam.zoom = 1.0 / (from + (to - from) * k);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chasing_arrives_and_keeps_the_zoom_point() {
        let view = DVec2::new(1600.0, 900.0);
        let mut them = Camera { center: DVec2::new(100.0, 50.0), zoom: 0.5, viewport: view, floor: crate::camera::MIN_ZOOM };
        let mut us = them.clone();
        // They zoom in at one point: for us it stays in place all the way.
        let at = DVec2::new(300.0, 700.0);
        let point = them.screen_to_world(at);
        them.zoom_at(at, 6.0);
        let mut steps = 0;
        while chase(&mut us, them.center, them.zoom, 1.0 / 120.0) {
            assert!((us.world_to_screen(point) - at).length() < 0.01);
            steps += 1;
            assert!(steps < 200);
        }
        assert!(us.center == them.center && us.zoom == them.zoom && steps > 20, "{steps}");
    }
}
