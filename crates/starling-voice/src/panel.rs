//! What the player sees of voice chat: its settings on Sunrise Settings' Gameplay page, and the
//! players who speak on the HUD. Registered through the platform's registries (docs/layers.md);
//! the game tells it what to show ([`show`]) and asks it for the settings.
use std::sync::{Mutex, MutexGuard, PoisonError};
use sunrise_hooks::hud::{Canvas, Corner, Layer};
use sunrise_hooks::pages::{Act, Label, Page, Place, Row};
use sunrise_hooks::settings::Store;
use sunrise_hooks::{TooLate, hud, lang, pages, settings};

/// The texts, English and Portuguese: the other languages show the English.
pub static LANG: &lang::Files = include!(concat!(env!("OUT_DIR"), "/locales.rs"));

/// Registers the settings, their page, the HUD and the texts. Before the game starts.
pub fn register() -> [Result<(), TooLate>; 4] {
    [
        lang::register(LANG),
        settings::register(&PANEL),
        pages::register(&PANEL),
        hud::register(&PANEL),
    ]
}

/// A line of the HUD.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Line {
    /// The player is speaking.
    You,
    /// Another player is.
    Speaker(String),
    /// Why the player is not: a translation key.
    Trouble(&'static str),
}

static PANEL: Panel = Panel;
struct Panel;

struct State {
    on: bool,
    open_mic: bool,
    lines: Vec<Line>,
}

static STATE: Mutex<State> = Mutex::new(State {
    on: true,
    open_mic: false,
    lines: Vec::new(),
});

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether the player has voice chat on.
pub fn on() -> bool {
    state().on
}

/// Whether the microphone sends speech without the key held.
pub fn open_mic() -> bool {
    state().open_mic
}

/// What the HUD shows from now on.
pub fn show(lines: Vec<Line>) {
    state().lines = lines;
}

const ON: &str = "voiceChat";
const MIC: &str = "voiceMicrophone";

impl Store for Panel {
    fn file(&self) -> &'static str {
        "sunrise-extras.txt"
    }
    fn owns(&self, key: &str) -> bool {
        key == ON || key == MIC
    }
    fn load(&self, key: &str, value: &str) {
        let mut state = state();
        match (key, value) {
            (ON, "true") => state.on = true,
            (ON, "false") => state.on = false,
            (MIC, "open") => state.open_mic = true,
            (MIC, "hold") => state.open_mic = false,
            _ => {}
        }
    }
    fn save(&self, line: &mut dyn FnMut(&str, &str)) {
        let (on, open_mic) = (on(), open_mic());
        line(ON, if on { "true" } else { "false" });
        line(MIC, if open_mic { "open" } else { "hold" });
    }
    fn is_default(&self) -> bool {
        on() && !open_mic()
    }
}

impl Page for Panel {
    fn id(&self) -> &'static str {
        "starling-voice.extras"
    }
    fn title(&self) -> &'static str {
        "starling.voice.title"
    }
    fn place(&self) -> Place {
        Place::Extras
    }
    fn rows(&self, rows: &mut Vec<Row>) {
        rows.push(Row::toggle("starling.voice.on", on()));
        rows.push(Row::Cycle {
            label: "starling.voice.mic",
            value: Label::Key(if open_mic() {
                "starling.voice.mic.open"
            } else {
                "starling.voice.mic.hold"
            }),
        });
    }
    fn act(&self, row: usize, act: Act) {
        if matches!(act, Act::Press | Act::PressBack) {
            let mut state = state();
            match row {
                0 => state.on = !state.on,
                1 => state.open_mic = !state.open_mic,
                _ => {}
            }
        }
    }
    fn tooltip(&self, row: usize) -> Option<Label> {
        match row {
            0 => Some(Label::Key("starling.voice.on.tooltip")),
            1 => Some(Label::Key("starling.voice.mic.tooltip")),
            _ => None,
        }
    }
}

/// A line's height, and the room around its text.
const LINE: f32 = 12.0;
const MARGIN: f32 = 4.0;
/// The bars beside a name: a voice's shape, drawn so no font has to have a glyph for it.
const BARS: [f32; 3] = [3.0, 7.0, 5.0];
const BARS_WIDTH: f32 = 10.0;

const SPEAKING: u32 = 0xFF55_FF55;
const TROUBLE: u32 = 0xFFFF_5555;
const TEXT: u32 = 0xFFFF_FFFF;
const BEHIND: u32 = 0x9000_0000;

impl Layer for Panel {
    fn draw(&self, canvas: &mut dyn Canvas) {
        // The voice is the first player's in splitscreen: the others' HUDs show nothing.
        if sunrise_hooks::seat() != 0 {
            return;
        }
        let lines: Vec<(u32, String)> = {
            let state = state();
            if state.lines.is_empty() {
                return;
            }
            let lines = state.lines.iter();
            lines
                .map(|line| match line {
                    Line::You => (SPEAKING, canvas.tr("starling.voice.you")),
                    Line::Speaker(name) => (SPEAKING, name.clone()),
                    Line::Trouble(key) => (TROUBLE, canvas.tr(key)),
                })
                .collect()
        };
        let widest = lines
            .iter()
            .map(|(_, text)| canvas.text_width(text))
            .fold(0.0, f32::max);
        let width = widest + BARS_WIDTH + 2.0 * MARGIN;
        let height = lines.len() as f32 * LINE;
        let Some((x, y)) = canvas.place(Corner::TopLeft, width, height) else {
            return;
        };
        canvas.fill(x, y, width, height, BEHIND);
        for (i, (color, text)) in lines.iter().enumerate() {
            let top = y + i as f32 * LINE;
            for (bar, tall) in BARS.iter().enumerate() {
                let left = x + MARGIN + bar as f32 * 2.0;
                canvas.fill(left, top + (LINE - tall) / 2.0, 1.0, *tall, *color);
            }
            canvas.text(x + MARGIN + BARS_WIDTH, top + 2.0, text, TEXT, true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_settings_come_back_as_saved() {
        assert!(PANEL.is_default(), "voice chat is on, the microphone held");
        PANEL.act(0, Act::Press);
        PANEL.act(1, Act::Press);
        assert!(!on() && open_mic() && !PANEL.is_default());
        let mut saved = Vec::new();
        PANEL.save(&mut |key, value| saved.push((key.to_owned(), value.to_owned())));
        PANEL.load(ON, "true");
        PANEL.load(MIC, "hold");
        assert!(PANEL.is_default());
        for (key, value) in &saved {
            assert!(PANEL.owns(key));
            PANEL.load(key, value);
        }
        assert!(!on() && open_mic());
        PANEL.load(ON, "maybe");
        assert!(!on(), "a value that does not read changes nothing");
    }

    #[test]
    fn both_languages_have_the_same_keys() {
        let keys = |code| {
            let (_, json) = LANG.iter().find(|(c, _)| *c == code).unwrap();
            json.lines()
                .filter_map(|l| Some(l.trim().strip_prefix('"')?.split_once('"')?.0.to_owned()))
                .collect::<Vec<_>>()
        };
        assert_eq!(keys("en_us"), keys("pt_br"));
    }
}
