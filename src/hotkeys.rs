//! Global hotkeys by polling the keyboard state (works in every mode, no message loop).

use crate::config::Config;
use crate::input::{self, Key};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hotkey {
    TalkDown,
    TalkUp,
    Stop,
    Focus,
}

fn parse(combo: &str) -> Vec<Key> {
    input::parse_combo(combo).unwrap_or_else(|e| {
        eprintln!("skyclaude: bad hotkey {combo:?}: {e}");
        vec![]
    })
}

/// Watch the configured hotkeys. The stop combo always throws the kill switch itself.
pub fn spawn(cfg: &Config, with_talk: bool, f: impl Fn(Hotkey) + Send + 'static) {
    let stop = parse(&cfg.stop_key);
    let focus = parse(&cfg.focus_key);
    let talk = if with_talk {
        parse(&cfg.talk_key)
    } else {
        vec![]
    };
    std::thread::Builder::new()
        .name("skyclaude-hotkeys".into())
        .spawn(move || {
            let (mut s_was, mut f_was, mut t_was) = (false, false, false);
            loop {
                std::thread::sleep(Duration::from_millis(15));
                let s = input::combo_held(&stop);
                if s && !s_was {
                    input::kill();
                    f(Hotkey::Stop);
                }
                s_was = s;
                let fo = input::combo_held(&focus);
                if fo && !f_was {
                    f(Hotkey::Focus);
                }
                f_was = fo;
                let t = input::combo_held(&talk);
                if t != t_was {
                    f(if t { Hotkey::TalkDown } else { Hotkey::TalkUp });
                }
                t_was = t;
            }
        })
        .expect("spawn hotkey thread");
}
