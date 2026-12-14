//! RustyMirror host — Phase 0 placeholder window.
//!
//! `cargo run -p rustymirror-host` opens the window; headless checks:
//! `cargo run -p rustymirror-host -- --snap target/shot.png --scene on`
//! and `cargo run -p rustymirror-host -- --tree target/tree.json`.
//! Capture/encode/serve land in Phases 1–3; the toggle below is a local
//! UI-state placeholder only and drives nothing yet.

#![forbid(unsafe_code)]

use rune::tok::{self, motion, type_};
use rune::{AppSpec, Cx, El, col, el, text};

#[derive(Default)]
struct State {
    serving: bool,
}

fn view(s: &State, _: &mut Cx<State>) -> El {
    let t = tok::theme(true);
    let title = text("RustyMirror").font(type_::TITLE).color(t.text);
    let status = text(if s.serving {
        "Serving (placeholder — no capture yet)"
    } else {
        "Stopped — Phase 0 scaffold"
    })
    .font(type_::BODY)
    .color(t.text_secondary);
    let knob = el()
        .key("knob")
        .size(18.0, 18.0)
        .radius(9.0)
        .fill(t.knob)
        .absolute(if s.serving { 18.0 } else { 2.0 }, 2.0);
    let toggle = el()
        .key("serving-toggle")
        .role("switch")
        .label("Serving")
        .checked(s.serving)
        .focusable(true)
        .size(38.0, 22.0)
        .radius(11.0)
        .fill(if s.serving {
            tok::accent(0, true)
        } else {
            t.control_off
        })
        .motion(motion::SNAPPY)
        .on_press(|s: &mut State| s.serving = !s.serving)
        .child(knob);
    col()
        .w_full()
        .h_full()
        .center()
        .gap(16.0)
        .fill(t.bg)
        .child(title)
        .child(status)
        .child(toggle)
}

fn main() {
    rune::run(AppSpec::<State> {
        scenes: &[("on", |s| s.serving = true)],
        ..AppSpec::new("RustyMirror", (360.0, 220.0), State::default, view)
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};

    #[test]
    fn tapping_the_toggle_flips_serving_state() {
        let env = Env {
            system_dark: true,
            scale: 2.0,
        };
        let mut rt = Runtime::new(State::default(), view, (360.0, 220.0), env);
        rt.frame(0.0);
        assert!(!rt.state.serving);

        let (x, y) = rt.find("serving-toggle").expect("toggle present");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        for _ in 0..6 {
            rt.frame(1.0 / 60.0);
        }
        assert!(rt.state.serving, "tap flips local serving placeholder");
        assert!(rt.presented("knob").is_some(), "knob stays in the tree");
    }
}
