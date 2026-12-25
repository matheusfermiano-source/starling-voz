//! Starling Voz on a computer: the platform's game (`sunrise-game`) with the in-game parts the
//! phone registers (android_lib.rs `register_parts`), voice chat included. None of Sunrise's
//! services are here (sign-in, telemetry, Discord, updates): those are its official build's.
#![forbid(unsafe_code)]

use sunrise_platform::{hooks, hud, lang, pages, settings};

/// The game identity marker for launcher imports, retained by `main`.
static GAME_IDENTITY: [u8; sunrise_game::GAME_IDENTITY.len()] = sunrise_game::GAME_IDENTITY;

/// The built-in mods; their packages are in `sunrise-native-mods/` beside the executable.
const BUILTINS: &[sunrise_game::BuiltInMod] = &[
    sunrise_game::BuiltInMod {
        manifest_toml: sunrise_inventory::MANIFEST_TOML,
        hooks: sunrise_inventory::mod_hooks,
    },
    sunrise_game::BuiltInMod {
        manifest_toml: jei::MANIFEST_TOML,
        hooks: jei::mod_hooks,
    },
    sunrise_game::BuiltInMod {
        manifest_toml: sunrise_controllers::MANIFEST_TOML,
        hooks: sunrise_controllers::mod_hooks,
    },
];

fn register() {
    let results = [
        hooks::register(&sunrise_reconnect::HOOKS),
        hooks::register(&sunrise_perf_overlay::HOOKS),
        settings::register(&sunrise_reconnect::SETTING),
        settings::register(&sunrise_perf_overlay::SETTING),
        lang::register(sunrise_reconnect::LANG),
        pages::register(&sunrise_reconnect::SECTION),
        pages::register(&sunrise_perf_overlay::SECTION),
        hud::register(&sunrise_perf_overlay::LAYER),
    ];
    for result in results.into_iter().chain(starling_platform::register()) {
        if let Err(e) = result {
            log::warn!("Starling: an in-game part did not register: {e}");
        }
    }
}

fn main() {
    std::hint::black_box(&GAME_IDENTITY);
    register();
    sunrise_game::main_with(BUILTINS);
}
