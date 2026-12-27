//! Timeout on a live board: the host (the app on the server's PC; the server checks it too)
//! holds Right Alt and clicks a teammate's picture, and for 45 s
//! (`crate::online::proto::TIMEOUT_SECS`) they can only look: no drawing, moving, adding or deleting. They
//! see a red frame, a red breathing strip at the bottom and "TIMEOUT" with the seconds left
//! (`ui::draw_timeout`); everyone else sees a red ring on their picture. The server passes it
//! on (`Room::timeout`); each app keeps to it by itself.

use super::sync::Online;
use super::*;

/// Longer than this from the server is not believed.
const MOST: u32 = 120;

impl App {
    /// Right Alt + click on their picture.
    pub(super) fn timeout_peer(&mut self, id: u32) {
        if self.timed_out().is_some() {
            return self.set_status("Not while you're in timeout");
        }
        let Some(on) = self.online.as_ref() else { return };
        if !on.local {
            return self.set_status("Only the host can give a timeout");
        }
        let Some(name) = on.peers.get(&id).map(|p| p.name.clone()) else { return };
        if on.server_feats & crate::online::proto::FEAT_TIMEOUT == 0 {
            return self.set_status("The board server needs an update for timeouts");
        }
        on.send(&crate::online::proto::Msg::Timeout { peer: id });
        self.set_status(format!("Timeout for {name}: {} s", crate::online::proto::TIMEOUT_SECS));
    }

    /// Seconds left of our timeout on the board that's showing.
    pub fn timed_out(&self) -> Option<f32> {
        let until = self.online.as_ref()?.timeout_until?;
        let left = until.saturating_duration_since(Instant::now()).as_secs_f32();
        (left > 0.0).then_some(left)
    }

    /// The server says `peer` is in timeout.
    pub(super) fn on_timed_out(&mut self, on: &mut Online, peer: u32, by: u32, secs: u32) {
        let until = Instant::now() + Duration::from_secs(secs.min(MOST) as u64);
        let by_name = on.peers.get(&by).map_or_else(|| "Someone".to_string(), |p| p.name.clone());
        if peer == on.me {
            on.timeout_until = Some(until);
            log::info!("online: {by_name} put us in timeout for {secs} s");
            if !self.in_background {
                self.stop_editing();
            }
        } else if let Some(p) = on.peers.get_mut(&peer) {
            p.timeout_until = Some(until);
            if !self.in_background && by != on.me {
                let msg = format!("{by_name} put {} in timeout", p.name);
                self.set_status(msg);
            }
        }
        self.window.request_redraw();
    }

    /// In timeout only these keys work: looking around and copying (whatever keys they have).
    pub(super) fn key_in_timeout(&self, code: winit::keyboard::KeyCode) -> bool {
        use crate::hotkeys::Action as A;
        code == winit::keyboard::KeyCode::Escape
            || self.prefs.hotkeys.is_pan_key(code)
            || matches!(self.key_action(code), Some(A::Fit | A::RealSize | A::Copy))
    }

    /// Whatever we were doing to the board ends here (a line being drawn is kept).
    fn stop_editing(&mut self) {
        self.commit_edit();
        self.selection.clear();
        use crate::tools::Drag;
        match self.tool.drag {
            Drag::None | Drag::Pan { .. } => {}
            Drag::Comment { .. } => self.tool.drag = Drag::None,
            _ => self.on_mouse_button(winit::event::MouseButton::Left, winit::event::ElementState::Released),
        }
    }
}
