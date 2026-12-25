//! What a player has in Starling, brought into Starling Voz: to Android the two are different apps, and one never
//! sees the other's files by itself. Servers, settings, touch controls, worlds and packs come over; Starling's own
//! files are only read.
//!
//! There are two ways to Starling's game folder. When Starling keeps it in shared storage, this app reads it there once
//! the player allowed it files access ([`shared_source`]). When Starling keeps it in its private files, the player
//! picks it in the system's folder picker and StarlingImport.java copies it to [`picked_dir`].
//!
//! Worlds and packs are added beside what the game folder has ([`copy`]). Settings are read when the app starts and
//! written again as it runs, so they wait in [`staged_dir`] and [`apply`] puts them in place at the next start.
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// What takes the place of this app's own, which goes to [`replaced_dir`]. StarlingImport.java copies the same names
/// (tests/test_android_starling_import.py).
pub const SETTINGS: &[&str] = &[
    "controls",
    "android-launcher.json",
    "sunrise-mods.txt",
    "sunrise-graphics.txt",
    "sunrise-extras.txt",
    "sunrise-controller.txt",
    "sunrise-player.txt",
    "sunrise.txt",
    "sunrise-touch.json",
    "sunrise-keypad.json",
    "touch-layout.json",
    "options.txt",
];

/// The folders whose entries are added beside this app's own.
pub const CONTENT: &[&str] = &[
    "saves",
    "resourcepacks",
    "datapacks",
    "shaderpacks",
    "sunrise-mods",
    "skins",
];

/// The server list: both apps' servers stay in it.
pub const SERVERS: &str = "servers.dat";

/// The launcher's other profiles, each a game folder of its own (`profiles/profile-N`).
pub const PROFILES: &str = "profiles";

const WORLDS: &str = "saves";

/// Written once the player's things came over, or the player said no: it is not offered again.
pub fn answered(private: &Path) -> PathBuf {
    private.join("starling-import-answered")
}

/// Where StarlingImport.java leaves its copy, complete once it is there.
pub fn picked_dir(private: &Path) -> PathBuf {
    private.join("starling-import-picked")
}

/// The settings waiting for the next start, complete once it is there.
pub fn staged_dir(private: &Path) -> PathBuf {
    private.join("starling-import-settings")
}

/// This app's own settings from before the import.
pub fn replaced_dir(private: &Path) -> PathBuf {
    private.join("before-starling-import")
}

/// Starling's folder in shared storage, beside this app's (`shared`), when it has something to bring.
pub fn shared_source(shared: &Path) -> Option<PathBuf> {
    let folder = shared.with_file_name("Starling");
    let holds = |name: &&str| folder.join(name).exists();
    (folder != shared && (SETTINGS.iter().any(|n| holds(&n)) || holds(&SERVERS))).then_some(folder)
}

/// Whether the game folder has no server and no world yet: then nothing of the player's is replaced.
pub fn fresh(home: &Path) -> bool {
    sunrise_protocol::servers::load(&home.join(SERVERS)).is_empty()
        && names(&home.join(WORLDS)).is_ok_and(|worlds| worlds.is_empty())
}

/// Brings `from`, a Starling game folder, into `home`: worlds and packs now, settings into `staged` for [`apply`].
/// `progress` hears of the bytes copied so far. A failure stages nothing, and a second try skips what is there.
pub fn copy(
    from: &Path,
    home: &Path,
    staged: &Path,
    progress: &mut dyn FnMut(u64),
) -> io::Result<()> {
    let part = staged.with_extension("part");
    remove(&part)?;
    fs::create_dir_all(&part)?;
    let mut copied = 0;
    let mut add = |bytes| {
        copied += bytes;
        progress(copied);
    };
    copy_instance(from, home, &part, &mut add)?;
    for profile in names(&from.join(PROFILES))? {
        let at = Path::new(PROFILES).join(profile);
        if from.join(&at).is_dir() {
            copy_instance(&from.join(&at), &home.join(&at), &part.join(&at), &mut add)?;
        }
    }
    remove(staged)?;
    fs::rename(part, staged)
}

fn copy_instance(
    from: &Path,
    home: &Path,
    staged: &Path,
    add: &mut dyn FnMut(u64),
) -> io::Result<()> {
    for folder in CONTENT {
        for name in names(&from.join(folder))? {
            let entry = from.join(folder).join(&name);
            if let Some(to) = place(&entry, &home.join(folder), &name, *folder == WORLDS) {
                copy_whole(&entry, &to, add)?;
            }
        }
    }
    fs::create_dir_all(staged)?;
    for name in SETTINGS.iter().chain([&SERVERS]) {
        if from.join(name).exists() {
            copy_whole(&from.join(name), &staged.join(name), add)?;
        }
    }
    Ok(())
}

/// Where a world or pack goes in `dir`: None when it is there already. Another world with its name stays, and this
/// one is numbered; a pack with the name is taken for the same pack.
fn place(entry: &Path, dir: &Path, name: &str, world: bool) -> Option<PathBuf> {
    let level = |world: &Path| fs::read(world.join("level.dat")).ok();
    let mut to = dir.join(name);
    for n in 2.. {
        if !to.exists() {
            return Some(to);
        }
        if !world || level(&to) == level(entry) {
            return None;
        }
        to = dir.join(format!("{name} ({n})"));
    }
    None
}

/// Puts the settings [`copy`] staged into `home`, the ones they replace into `replaced`. Before anything reads them.
pub fn apply(staged: &Path, home: &Path, replaced: &Path) -> io::Result<()> {
    if !staged.is_dir() {
        return Ok(());
    }
    apply_instance(staged, home, replaced)?;
    for profile in names(&staged.join(PROFILES))? {
        let at = Path::new(PROFILES).join(profile);
        apply_instance(&staged.join(&at), &home.join(&at), &replaced.join(&at))?;
    }
    remove(staged)
}

fn apply_instance(staged: &Path, home: &Path, replaced: &Path) -> io::Result<()> {
    fs::create_dir_all(home)?;
    for name in SETTINGS.iter().chain([&SERVERS]) {
        let (new, own, kept) = (staged.join(name), home.join(name), replaced.join(name));
        if !new.exists() {
            continue;
        }
        // A start cut short puts these in place again: what it kept is the player's, not a copy of Starling's.
        if own.exists() && !kept.exists() {
            copy_whole(&own, &kept, &mut |_| ())?;
        }
        if *name == SERVERS {
            merge_servers(&new, &own)?;
        } else {
            remove(&own)?;
            copy_whole(&new, &own, &mut |_| ())?;
        }
    }
    Ok(())
}

/// Starling's servers first, in their order, then the ones only this app has.
fn merge_servers(starling: &Path, own: &Path) -> io::Result<()> {
    use sunrise_protocol::servers::{ServerEntry, load_all, save_all};
    fn join(mut first: Vec<ServerEntry>, others: Vec<ServerEntry>) -> Vec<ServerEntry> {
        for entry in others {
            if !first.iter().any(|e| e.ip.eq_ignore_ascii_case(&entry.ip)) {
                first.push(entry);
            }
        }
        first
    }
    let (shown, hidden) = load_all(starling);
    let (own_shown, own_hidden) = load_all(own);
    save_all(own, &join(shown, own_shown), &join(hidden, own_hidden))
}

/// The names in `dir`, none when it is missing; not hidden ones (`.nomedia`) nor copies under way.
fn names(dir: &Path) -> io::Result<Vec<String>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut names = Vec::new();
    for entry in entries {
        if let Ok(name) = entry?.file_name().into_string()
            && !name.starts_with('.')
            && !name.ends_with(".part")
        {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

/// A file or folder through `<to>.part`, so a copy cut short is never taken for a whole one.
fn copy_whole(from: &Path, to: &Path, add: &mut dyn FnMut(u64)) -> io::Result<()> {
    let mut part = to.as_os_str().to_owned();
    part.push(".part");
    let part = PathBuf::from(part);
    remove(&part)?;
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent)?;
    }
    let copied = copy_tree(from, &part, add).and_then(|()| fs::rename(&part, to));
    if copied.is_err() {
        // A phone that ran out of space gets it back.
        let _ = remove(&part);
    }
    copied
}

/// Links are left out, and so is a world's lock, which is the running game's.
fn copy_tree(from: &Path, to: &Path, add: &mut dyn FnMut(u64)) -> io::Result<()> {
    let meta = fs::symlink_metadata(from)?;
    if meta.is_dir() {
        fs::create_dir_all(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            if entry.file_name() != "session.lock" {
                copy_tree(&entry.path(), &to.join(entry.file_name()), add)?;
            }
        }
    } else if meta.is_file() {
        add(fs::copy(from, to)?);
    }
    Ok(())
}

fn remove(path: &Path) -> io::Result<()> {
    let removed = match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(e) => Err(e),
    };
    match removed {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// The copy that runs beside the screen that offered it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Copying {
    #[default]
    Idle,
    /// The bytes copied so far.
    Running(u64),
    /// Whole: a restart puts the settings in place.
    Done,
    Failed(String),
}

static COPYING: Mutex<Copying> = Mutex::new(Copying::Idle);

fn say(now: Copying) {
    *COPYING.lock().unwrap_or_else(|e| e.into_inner()) = now;
}

pub fn copying() -> Copying {
    COPYING.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// [`copy`] on a thread of its own. The picker's copy ([`picked_dir`]) goes once it is in the game folder.
pub fn start(from: PathBuf, home: PathBuf, private: PathBuf) {
    say(Copying::Running(0));
    std::thread::spawn(move || {
        let staged = staged_dir(&private);
        // Answered as part of it: the app starts again after it, and must not begin it again there.
        let result = copy(&from, &home, &staged, &mut |bytes| {
            say(Copying::Running(bytes))
        })
        .and_then(|()| fs::write(answered(&private), b""));
        if from == picked_dir(&private)
            && let Err(e) = remove(&from)
        {
            log::warn!("Starling Voz: {} stays: {e}", from.display());
        }
        match result {
            Ok(()) => {
                log::info!("Starling Voz: brought over {}", from.display());
                say(Copying::Done);
            }
            Err(e) => {
                log::warn!("Starling Voz: could not bring over {}: {e}", from.display());
                say(Copying::Failed(e.to_string()));
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_protocol::servers::{ServerEntry, load, save_all};

    struct Phone {
        _dir: tempfile::TempDir,
        starling: PathBuf,
        voz: PathBuf,
        private: PathBuf,
    }

    impl Phone {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let at = |name: &str| dir.path().join(name);
            for name in ["Starling", "StarlingVoz", "private"] {
                fs::create_dir(at(name)).unwrap();
            }
            Self {
                starling: at("Starling"),
                voz: at("StarlingVoz"),
                private: at("private"),
                _dir: dir,
            }
        }

        fn bring(&self) {
            copy(
                &self.starling,
                &self.voz,
                &staged_dir(&self.private),
                &mut |_| (),
            )
            .unwrap();
        }

        fn restart(&self) {
            apply(
                &staged_dir(&self.private),
                &self.voz,
                &replaced_dir(&self.private),
            )
            .unwrap();
        }
    }

    fn write(path: PathBuf, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn read(path: PathBuf) -> String {
        fs::read_to_string(path).unwrap()
    }

    fn servers(path: PathBuf, ips: &[&str]) {
        let list: Vec<_> = ips.iter().map(|ip| ServerEntry::new(ip, ip)).collect();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        save_all(&path, &list, &[]).unwrap();
    }

    fn addresses(path: PathBuf) -> Vec<String> {
        load(&path).into_iter().map(|e| e.ip).collect()
    }

    #[test]
    fn a_new_player_finds_everything_after_the_restart() {
        let phone = Phone::new();
        servers(phone.starling.join("servers.dat"), &["play.example"]);
        write(phone.starling.join("options.txt"), "lang:pt_br");
        write(phone.starling.join("controls/goycontrol/mine.json"), "{}");
        write(phone.starling.join("saves/World/level.dat"), "level");
        write(phone.starling.join("saves/World/session.lock"), "lock");
        write(phone.starling.join("resourcepacks/pack.zip"), "pack");
        write(phone.voz.join("options.txt"), "lang:en_us");
        write(phone.voz.join("saves/.nomedia"), "");

        assert!(fresh(&phone.voz));
        assert_eq!(shared_source(&phone.voz), Some(phone.starling.clone()));
        phone.bring();
        // The running game writes its settings as it ends: they change only at the next start.
        assert_eq!(read(phone.voz.join("options.txt")), "lang:en_us");
        phone.restart();

        assert_eq!(addresses(phone.voz.join("servers.dat")), ["play.example"]);
        assert_eq!(read(phone.voz.join("options.txt")), "lang:pt_br");
        assert_eq!(read(phone.voz.join("controls/goycontrol/mine.json")), "{}");
        assert_eq!(read(phone.voz.join("saves/World/level.dat")), "level");
        assert!(!phone.voz.join("saves/World/session.lock").exists());
        assert_eq!(read(phone.voz.join("resourcepacks/pack.zip")), "pack");
        assert_eq!(
            read(replaced_dir(&phone.private).join("options.txt")),
            "lang:en_us"
        );
        // Starling keeps its own, and the next start has nothing left to do.
        assert_eq!(
            read(phone.starling.join("saves/World/session.lock")),
            "lock"
        );
        assert_eq!(read(phone.starling.join("options.txt")), "lang:pt_br");
        write(phone.voz.join("options.txt"), "lang:fr_fr");
        phone.restart();
        assert_eq!(read(phone.voz.join("options.txt")), "lang:fr_fr");
    }

    #[test]
    fn what_the_player_made_here_stays() {
        let phone = Phone::new();
        servers(
            phone.starling.join("servers.dat"),
            &["a.example", "b.example"],
        );
        servers(phone.voz.join("servers.dat"), &["B.example", "c.example"]);
        write(phone.starling.join("saves/World/level.dat"), "theirs");
        write(phone.voz.join("saves/World/level.dat"), "mine");
        write(phone.starling.join("resourcepacks/pack.zip"), "theirs");
        write(phone.voz.join("resourcepacks/pack.zip"), "mine");

        assert!(!fresh(&phone.voz));
        phone.bring();
        // A second try, after a failure say, adds nothing twice.
        phone.bring();
        phone.restart();

        assert_eq!(
            addresses(phone.voz.join("servers.dat")),
            ["a.example", "b.example", "c.example"]
        );
        assert_eq!(read(phone.voz.join("saves/World/level.dat")), "mine");
        assert_eq!(read(phone.voz.join("saves/World (2)/level.dat")), "theirs");
        assert!(!phone.voz.join("saves/World (3)").exists());
        assert_eq!(read(phone.voz.join("resourcepacks/pack.zip")), "mine");
    }

    #[test]
    fn the_launchers_profiles_come_over() {
        let phone = Phone::new();
        write(
            phone.starling.join("android-launcher.json"),
            "{\"profile\":2}",
        );
        servers(
            phone.starling.join("profiles/profile-2/servers.dat"),
            &["play.example"],
        );
        write(
            phone
                .starling
                .join("profiles/profile-2/saves/World/level.dat"),
            "level",
        );
        phone.bring();
        phone.restart();
        let profile = phone.voz.join("profiles/profile-2");
        assert_eq!(addresses(profile.join("servers.dat")), ["play.example"]);
        assert_eq!(read(profile.join("saves/World/level.dat")), "level");
        assert_eq!(
            read(phone.voz.join("android-launcher.json")),
            "{\"profile\":2}"
        );
    }

    #[test]
    fn a_copy_that_fails_changes_no_setting() {
        let phone = Phone::new();
        write(phone.starling.join("options.txt"), "lang:pt_br");
        write(phone.starling.join("saves/World/level.dat"), "level");
        // The worlds' folder can't be made.
        write(phone.voz.join("saves"), "a file");
        let staged = staged_dir(&phone.private);
        assert!(copy(&phone.starling, &phone.voz, &staged, &mut |_| ()).is_err());
        phone.restart();
        assert!(!phone.voz.join("options.txt").exists());
        assert!(!phone.voz.join("resourcepacks").exists());
    }

    #[test]
    fn a_start_cut_short_keeps_the_players_own_settings() {
        let phone = Phone::new();
        write(phone.starling.join("options.txt"), "theirs");
        write(phone.voz.join("options.txt"), "mine");
        phone.bring();
        let staged = staged_dir(&phone.private);
        let replaced = replaced_dir(&phone.private);
        apply_instance(&staged, &phone.voz, &replaced).unwrap();
        phone.restart();
        assert_eq!(read(phone.voz.join("options.txt")), "theirs");
        assert_eq!(read(replaced.join("options.txt")), "mine");
    }

    #[test]
    fn an_empty_starling_folder_has_nothing_to_bring() {
        let phone = Phone::new();
        assert_eq!(shared_source(&phone.voz), None);
        fs::remove_dir(&phone.starling).unwrap();
        assert_eq!(shared_source(&phone.voz), None);
    }
}
