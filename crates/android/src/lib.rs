//! RustyMirror Android client — Phase 0 placeholder (gate D3 spike).
//!
//! Build/install via the Rune native-Android packaging path recorded in
//! `docs/D3-android.md`. Decode/present land in Phase 4; this window only
//! proves the cdylib launches and presents and is exercised headlessly
//! by the Runtime test below on the host.

#![forbid(unsafe_code)]

use rune::tok::{self, motion, type_};
use rune::{App, AppSpec, Cx, El, col, el, text};

#[derive(Default)]
struct State {
    connected: bool,
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let dark = cx.system_dark();
    let t = tok::theme(dark);
    let [top, right, bottom, left] = cx.safe_area();
    let title = text("RustyMirror").font(type_::TITLE).color(t.text);
    let status = text(if s.connected {
        "Connected (placeholder — no stream yet)"
    } else {
        "Not connected — Phase 0 scaffold"
    })
    .font(type_::BODY)
    .color(t.text_secondary);
    let knob = el()
        .key("knob")
        .size(22.0, 22.0)
        .radius(11.0)
        .fill(t.knob)
        .absolute(if s.connected { 24.0 } else { 3.0 }, 3.0);
    let toggle = el()
        .key("connect-toggle")
        .role("switch")
        .label("Connected")
        .checked(s.connected)
        .focusable(true)
        .size(49.0, 28.0)
        .radius(14.0)
        .fill(if s.connected {
            tok::accent(0, dark)
        } else {
            t.control_off
        })
        .motion(motion::SNAPPY)
        .on_press(|s: &mut State| s.connected = !s.connected)
        .child(knob);
    col()
        .w_full()
        .h_full()
        .pt(16.0 + top)
        .pr(16.0 + right)
        .pb(16.0 + bottom)
        .pl(16.0 + left)
        .center()
        .gap(16.0)
        .fill(t.bg)
        .child(title)
        .child(status)
        .child(toggle)
}

pub fn start() {
    App::new(AppSpec::new(
        "RustyMirror",
        (360.0, 800.0),
        State::default,
        view,
    ))
    .run();
}

rune::android_main!(start);

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};

    #[test]
    fn tapping_the_toggle_flips_connected_state() {
        let mut rt = Runtime::new(State::default(), view, (360.0, 800.0), Env::new(true, 3.0));
        rt.frame(0.0);
        assert!(!rt.state.connected);

        let (x, y) = rt.find("connect-toggle").expect("toggle present");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
        assert!(rt.state.connected, "tap flips local connected placeholder");
    }
}
