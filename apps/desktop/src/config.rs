//! The shell's own settings: `%APPDATA%\nazar\desktop.json`.
//!
//! **Why `desktop.json` and not `config.json`.** The plan said `%APPDATA%\nazar\config.json`,
//! and that file already exists: it is nazar-tray's, and nazar-tray reads and writes it
//! (`nazar_core::paths::config_path`). The two products are siblings and share the
//! directory happily, but they must not share the document — an older sibling reading a
//! file the other one rewrote would lose the user's thresholds, quiet hours and language.
//! Same directory, different file, and the deviation is written up in `docs/PROJECT.md`
//! section 8.
//!
//! Everything else follows nazar-tray's settings pattern, and each rule is there for the
//! same reason it is there:
//!
//! * **Unknown fields survive.** A key a newer build wrote is read back and written out
//!   unchanged, so running an older shell once does not throw a setting away.
//! * **Atomic writes.** A temporary file beside the target, then a rename. A reader sees
//!   the old document or the new one, never half of either.
//! * **A missing file is not an error.** It means the defaults, and the defaults are what
//!   the shell does before anybody has chosen anything.
//! * **Reading never creates it.** A machine where nothing has been configured has no
//!   `desktop.json`, and that is a state worth being able to see.
//!
//! `NAZAR_HOME` moves the whole thing, exactly as it does for nazar-tray, which is what
//! makes the settings safe to exercise from a test on a real machine.

use std::path::PathBuf;

use nazar_shell::arrangement::{Stored, read_stored};
use nazar_shell::views::{Agent, PaneView};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Settings version written by this build.
pub const SCHEMA_VERSION: u32 = 1;

/// Keys an older build wrote that this one reads past and drops: `port` (the loopback port
/// the Node child served the canvas on, N-WP9) and `remotes` (the ssh aliases, N-WP17a).
pub const RETIRED_KEYS: [&str; 2] = ["port", "remotes"];

/// Environment variable that moves the settings directory somewhere else.
pub const NAZAR_HOME_VAR: &str = "NAZAR_HOME";

/// The whole document. `PartialEq` and not `Eq`: the arrangement's ratios are numbers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    /// Settings version, so a future shape change can be recognised rather than guessed.
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,

    /// Whether Windows should start Nazar at login.
    ///
    /// This is the user's *intent*. What Windows actually does is the registry entry the
    /// autostart plugin owns, and the registry wins when the two disagree: a user who
    /// removed the entry by hand has said something louder than this file has.
    #[serde(default)]
    pub autostart: bool,

    /// N-WP15a: whether the canvas may show the task text at all.
    ///
    /// `"on"` — the default and the absent value — means *the canvas decides*, and the
    /// canvas decides "no" until somebody moves the switch in the settings panel. `"off"`
    /// is recording mode: the data engine is started without task text, so the readers
    /// never take prose out of a transcript in the first place and no page can be shown a
    /// task line whatever its own switch says.
    ///
    /// **Why a string and not a `bool`.** Two reasons, and the second is the one that
    /// decided it. A boolean called `taskText` would have to be `false` for "off", and
    /// `#[serde(default)]` on a `bool` is `false` — so a file written by a build that
    /// predates this key, or a file with the key hand-deleted, would read as recording
    /// mode and quietly turn the feature off for a user who never asked. And the setting
    /// genuinely has room to grow a third state later ("on, and remember it per project",
    /// say) that a boolean would have to be replaced to express. An unrecognised value
    /// reads as the default, for the same reason [`lenient_panes`] exists: one strange
    /// setting must not cost the user their autostart choice as well.
    #[serde(default = "default_task_text")]
    pub task_text: String,

    /// N-WP26: the terminals module's three switches and its view.
    ///
    /// Absent — every machine until somebody turns the module on — is the defaults: off,
    /// an empty shell in every terminal, and the two side by side for when it is turned on.
    /// Read tolerantly: a value this build does not
    /// know reads as the default for that one field and costs nothing else, and an object
    /// key it does not know is kept for the build that wrote it.
    #[serde(
        default,
        deserialize_with = "lenient_panes",
        skip_serializing_if = "PanesSettings::is_default"
    )]
    pub panes: PanesSettings,

    /// N-WP28: the terminals' arrangement per canvas tab — the split tree, its ratios,
    /// whether a hand set a size, and each terminal's folder as the shell resolved it when it
    /// opened it. Never what a terminal showed, typed or ran.
    ///
    /// ```json
    /// "panesArrangement": { "v": 1, "tabs": { "t1": { "manual": true,
    ///   "tree": { "kind": "split", "dir": "row", "ratios": [0.4, 0.6], "children": [
    ///     { "kind": "leaf", "folder": "C:\\…\\proj a" }, { "kind": "leaf", "folder": "…" } ] } } } }
    /// ```
    ///
    /// **Beside `panes`, not inside it.** The three switches are written by the canvas's
    /// settings and put back when a window change fails (`switches::save_then_apply`); the
    /// arrangement is written by the panes page's gestures. Two keys means neither write can
    /// carry a stale copy of the other. Absent when there is nothing to keep, and read the way
    /// every other key here is: as untrusted input, bounded, a malformed or oversized value
    /// dropped and nothing else lost (`nazar_shell::arrangement::read_stored`). A build that
    /// predates N-WP28 keeps it as a key it does not know.
    #[serde(
        default,
        deserialize_with = "lenient_arrangement",
        serialize_with = "write_arrangement",
        skip_serializing_if = "Stored::is_empty"
    )]
    pub panes_arrangement: Stored,

    /// Everything this build did not recognise, kept so it survives a round trip.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// The value that means "the canvas decides", which is what an absent key means.
pub const TASK_TEXT_ON: &str = "on";

/// The value that means recording mode: the engine's readers never read task text.
pub const TASK_TEXT_OFF: &str = "off";

fn default_task_text() -> String {
    TASK_TEXT_ON.to_owned()
}

const fn default_schema_version() -> u32 {
    SCHEMA_VERSION
}

/// N-WP26: `desktop.json`'s `panes` object.
///
/// ```json
/// "panes": { "enabled": false, "agent": "none", "view": "split" }
/// ```
///
/// **Off on install, and an empty shell on install.** `enabled` is what makes the terminals'
/// webview exist at all; `agent` is the `claude` and `codex` switches, one value so they
/// cannot both be on; `view` means something only while `enabled` is.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PanesSettings {
    /// Whether the terminals module is on.
    pub enabled: bool,
    /// What a new terminal starts besides its shell.
    pub agent: Agent,
    /// How the window shows the canvas and the grid.
    pub view: PaneView,
    /// Keys of the object this build did not recognise.
    pub extra: Map<String, Value>,
}

impl PanesSettings {
    /// Whether this is what an absent key means, so it need not be written.
    #[must_use]
    pub fn is_default(&self) -> bool {
        *self == PanesSettings::default()
    }
}

impl Serialize for PanesSettings {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = Map::new();
        map.insert("enabled".to_owned(), Value::Bool(self.enabled));
        map.insert("agent".to_owned(), Value::from(self.agent.as_str()));
        map.insert("view".to_owned(), Value::from(self.view.as_str()));
        for (key, value) in &self.extra {
            map.entry(key.clone()).or_insert_with(|| value.clone());
        }
        map.serialize(serializer)
    }
}

/// Read the `panes` object one field at a time: a field that is missing, of the wrong type
/// or of a value this build does not know is the default for that field, and nothing else
/// is lost — not the other two fields, and not the rest of the document.
fn lenient_panes<'de, D>(deserializer: D) -> Result<PanesSettings, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = Option::<Value>::deserialize(deserializer)?;
    let Some(Value::Object(mut object)) = raw else {
        return Ok(PanesSettings::default());
    };
    let enabled = object.remove("enabled").and_then(|value| value.as_bool());
    let agent = object
        .remove("agent")
        .and_then(|value| value.as_str().and_then(Agent::parse));
    let view = object
        .remove("view")
        .and_then(|value| value.as_str().and_then(PaneView::parse));
    Ok(PanesSettings {
        enabled: enabled.unwrap_or(false),
        agent: agent.unwrap_or_default(),
        view: view.unwrap_or_default(),
        extra: object,
    })
}

/// N-WP28: read the arrangement without letting it take the rest of the document with it.
/// Whatever is there is walked as untrusted input (`crate::remember::raw_arrangement`) and
/// judged by `nazar_shell::arrangement::read_stored`: anything it does not keep is dropped,
/// and the next write leaves it out of the file.
fn lenient_arrangement<'de, D>(deserializer: D) -> Result<Stored, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = Option::<Value>::deserialize(deserializer)?;
    Ok(raw
        .as_ref()
        .map(|value| read_stored(&crate::remember::raw_arrangement(value)))
        .unwrap_or_default())
}

fn write_arrangement<S: serde::Serializer>(
    stored: &Stored,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    crate::remember::arrangement_value(stored).serialize(serializer)
}

impl Default for Config {
    fn default() -> Self {
        Config {
            schema_version: SCHEMA_VERSION,
            autostart: false,
            task_text: default_task_text(),
            panes: PanesSettings::default(),
            panes_arrangement: Stored::new(),
            extra: Map::new(),
        }
    }
}

/// Where the settings live: `$NAZAR_HOME`, else `%APPDATA%\nazar` on Windows, else
/// `$XDG_CONFIG_HOME/nazar` or `~/.config/nazar`.
///
/// The same resolution order as nazar-tray's `settings_dir`, on purpose: two applications
/// that disagree about where a user's settings live are two applications one of which is
/// wrong.
///
/// **This is not the directory `nazar_core::paths::nazar_home_dir` resolves, and the two are not
/// meant to agree.** nazar-tray keeps two roots and says so in its `docs/limits-contract.md`:
/// a *data* directory, `<home>/.nazar`, holding everything a consumer reads — `limits.json`,
/// `limits.lock`, `tray.request`, `statusline/` — and this *settings* directory, holding the
/// files that are the user's rather than a consumer's. `desktop.json` belongs here for the
/// same reason `config.json` does. `NAZAR_HOME` overrides both, which is why they move
/// together whenever it is set and differ whenever it is not.
#[must_use]
pub fn settings_dir() -> Option<PathBuf> {
    if let Some(home) = std::env::var_os(NAZAR_HOME_VAR).filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(home));
    }
    if cfg!(windows) {
        return std::env::var_os("APPDATA")
            .filter(|value| !value.is_empty())
            .map(|value| PathBuf::from(value).join("nazar"));
    }
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(xdg).join("nazar"));
    }
    std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(|value| PathBuf::from(value).join(".config").join("nazar"))
}

/// `<settings dir>/desktop.json`.
#[must_use]
pub fn config_path() -> Option<PathBuf> {
    settings_dir().map(|dir| dir.join("desktop.json"))
}

impl Config {
    /// Read the settings, or the defaults.
    ///
    /// A missing file, an unreadable one and a malformed one all mean the defaults. A
    /// damaged settings file is not a reason to refuse to open a window — and refusing
    /// would leave the user with no way to fix it.
    #[must_use]
    pub fn load() -> Self {
        let Some(path) = config_path() else {
            return Config::default();
        };
        Config::read(&path).unwrap_or_default()
    }

    /// Read one file. Separated from [`Config::load`] so a test can name its own path.
    pub fn read(path: &std::path::Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|error| error.to_string())?;
        let mut config: Config = serde_json::from_str(&text).map_err(|error| error.to_string())?;
        // Written by a build that served the canvas from a Node child: the port it was
        // served on, and the ssh aliases it read. Both features are gone; the keys are read
        // without complaint and not written back.
        for gone in RETIRED_KEYS {
            config.extra.remove(gone);
        }
        Ok(config)
    }

    /// N-WP15a: may the canvas ask for task text on this machine?
    ///
    /// True unless the setting says exactly [`TASK_TEXT_OFF`]. Anything else — the
    /// default, a value from a newer build, a hand-edited typo — leaves the browser in
    /// charge, and the browser's own default is off. That direction is deliberate: the
    /// failure mode of guessing wrong here is a feature that is switched off in a
    /// browser and stays off, rather than a machine that silently stopped honouring a
    /// mode somebody turned on for a reason.
    #[must_use]
    pub fn task_text_allowed(&self) -> bool {
        self.task_text != TASK_TEXT_OFF
    }

    /// Turn recording mode on or off. Returns whether anything was written.
    pub fn set_task_text_allowed(&mut self, allowed: bool) -> Result<bool, String> {
        let wanted = if allowed { TASK_TEXT_ON } else { TASK_TEXT_OFF };
        if self.task_text == wanted {
            return Ok(false);
        }
        self.task_text = wanted.to_owned();
        self.save()?;
        Ok(true)
    }

    /// N-WP26: replace the terminals module's settings. Returns whether anything was
    /// written; settings that did not change write nothing.
    pub fn set_panes(&mut self, next: PanesSettings) -> Result<bool, String> {
        if self.panes == next {
            return Ok(false);
        }
        let before = std::mem::replace(&mut self.panes, next);
        if let Err(error) = self.save() {
            // What the file says and what this build holds must not disagree.
            self.panes = before;
            return Err(error);
        }
        Ok(true)
    }

    /// N-WP28: change the remembered arrangement and write it. `change` answers whether it
    /// changed anything; nothing changed writes nothing. A write that fails keeps the change
    /// in memory — a later write, or the one at quit, takes it to disk — and says so.
    pub fn change_arrangement(
        &mut self,
        change: impl FnOnce(&mut Stored) -> bool,
    ) -> Result<bool, String> {
        if !change(&mut self.panes_arrangement) {
            return Ok(false);
        }
        self.save()?;
        Ok(true)
    }

    /// Write the settings where [`config_path`] says, creating the directory if needed.
    pub fn save(&self) -> Result<(), String> {
        let path =
            config_path().ok_or_else(|| "no settings directory on this machine".to_owned())?;
        self.write(&path)
    }

    /// Write one file, atomically: temporary file beside the target, then a rename.
    pub fn write(&self, path: &std::path::Path) -> Result<(), String> {
        let parent = path
            .parent()
            .ok_or_else(|| format!("{} has no parent directory", path.display()))?;
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;

        let text = serde_json::to_string_pretty(self).map_err(|error| error.to_string())?;
        // The temporary file is beside the target rather than in the system temporary
        // directory, because a rename across volumes is not atomic — and `%APPDATA%` and
        // `%TEMP%` are on different volumes more often than one would like.
        let temporary = path.with_extension(format!("json.{}.tmp", std::process::id()));
        std::fs::write(&temporary, format!("{text}\n")).map_err(|error| error.to_string())?;
        match std::fs::rename(&temporary, path) {
            Ok(()) => Ok(()),
            Err(error) => {
                let _ = std::fs::remove_file(&temporary);
                Err(error.to_string())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A directory that removes itself, so the suite leaves nothing on the machine it
    /// ran on. Small enough not to be worth a dependency.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "nazar-desktop-{}-{}-{name}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|since| since.as_nanos())
                    .unwrap_or_default()
            ));
            std::fs::create_dir_all(&dir).expect("a scratch directory");
            Scratch(dir)
        }

        fn file(&self) -> PathBuf {
            self.0.join("desktop.json")
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn the_defaults_are_what_a_machine_with_no_file_gets() {
        let scratch = Scratch::new("absent");
        assert!(Config::read(&scratch.file()).is_err());
        assert!(
            !Config::default().autostart,
            "nothing starts itself uninvited"
        );
    }

    #[test]
    fn a_setting_survives_a_round_trip() {
        let scratch = Scratch::new("round-trip");
        let config = Config {
            autostart: true,
            ..Config::default()
        };
        config.write(&scratch.file()).expect("written");

        let read = Config::read(&scratch.file()).expect("read back");
        assert_eq!(read, config);
    }

    #[test]
    fn a_key_this_build_does_not_know_is_written_back_unchanged() {
        let scratch = Scratch::new("unknown-keys");
        std::fs::write(
            scratch.file(),
            r#"{"schemaVersion":1,"autostart":true,"somethingNewer":{"a":1}}"#,
        )
        .expect("seeded");

        let read = Config::read(&scratch.file()).expect("read");
        assert!(read.autostart);
        read.write(&scratch.file()).expect("written");

        let text = std::fs::read_to_string(scratch.file()).expect("re-read");
        assert!(
            text.contains("somethingNewer"),
            "an older build must not eat a newer build's settings; got {text}"
        );
    }

    #[test]
    fn a_damaged_file_reads_as_an_error_rather_than_a_panic() {
        let scratch = Scratch::new("damaged");
        std::fs::write(scratch.file(), "{ not json").expect("seeded");
        assert!(Config::read(&scratch.file()).is_err());
    }

    #[test]
    fn writing_leaves_no_temporary_file_behind() {
        let scratch = Scratch::new("atomic");
        Config::default().write(&scratch.file()).expect("written");
        let leftovers: Vec<_> = std::fs::read_dir(&scratch.0)
            .expect("listed")
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "left behind {leftovers:?}");
    }

    /* ---- the keys an older build wrote --------------------------------- */

    #[test]
    fn a_file_with_a_port_and_ssh_aliases_still_loads_and_drops_both() {
        let scratch = Scratch::new("retired-keys");
        std::fs::write(
            scratch.file(),
            r#"{"schemaVersion":1,"autostart":true,"port":49732,"taskText":"off","remotes":["box"],"somethingNewer":{"a":1}}"#,
        )
        .unwrap();
        let read = Config::read(&scratch.file()).expect("an older file loads");
        assert!(read.autostart);
        assert!(
            !read.task_text_allowed(),
            "the settings beside them survive"
        );
        assert!(!read.extra.contains_key("port"));
        assert!(!read.extra.contains_key("remotes"));
        assert!(
            read.extra.contains_key("somethingNewer"),
            "an unknown key still survives"
        );
        read.write(&scratch.file()).unwrap();
        let text = std::fs::read_to_string(scratch.file()).unwrap();
        assert!(
            !text.contains("port") && !text.contains("remotes"),
            "{text}"
        );
    }

    #[test]
    fn a_fresh_machine_leaves_the_task_text_setting_to_the_browser() {
        let config = Config::default();
        assert_eq!(config.task_text, TASK_TEXT_ON);
        assert!(
            config.task_text_allowed(),
            "the default is 'the browser decides', and every browser decides no"
        );
    }

    #[test]
    fn a_file_written_before_this_key_existed_does_not_read_as_recording_mode() {
        // The whole reason the setting is a string. A `bool` would default to
        // `false`, and every machine upgrading from an older build would come
        // up with the feature silently hard-disabled and no way to see why.
        let scratch = Scratch::new("task-text-absent");
        std::fs::write(scratch.file(), r#"{"schemaVersion":1,"autostart":true}"#).expect("seeded");
        let read = Config::read(&scratch.file()).expect("read");
        assert!(read.task_text_allowed());
        assert!(read.autostart, "the rest of the document survives it");
    }

    #[test]
    fn recording_mode_survives_a_round_trip_and_a_value_nobody_knows_does_not_break_it() {
        let scratch = Scratch::new("task-text-round-trip");
        let config = Config {
            task_text: TASK_TEXT_OFF.to_owned(),
            ..Config::default()
        };
        config.write(&scratch.file()).expect("written");
        let read = Config::read(&scratch.file()).expect("read back");
        assert_eq!(read, config);
        assert!(!read.task_text_allowed());

        // A value from a newer build, or a typo. It must not be read as "off":
        // the safe direction is the one that leaves the browser in charge, and
        // the browser is off by default anyway.
        std::fs::write(scratch.file(), r#"{"taskText":"per-project"}"#).expect("seeded");
        let odd = Config::read(&scratch.file()).expect("still parses");
        assert!(odd.task_text_allowed());
    }

    #[test]
    fn setting_the_mode_to_what_it_already_is_writes_nothing() {
        let mut config = Config::default();
        assert!(config.task_text_allowed());
        // `set_task_text_allowed` writes through `save`, which resolves its own
        // path from the environment, so the no-op branch is what is asserted
        // here.
        assert!(
            !config.set_task_text_allowed(true).expect("no write needed"),
            "a switch moved to where it already was changes nothing on disk"
        );
    }

    #[test]
    fn a_fresh_machine_has_the_terminals_off_an_empty_shell_and_writes_no_key() {
        let config = Config::default();
        assert!(!config.panes.enabled, "off on install");
        assert_eq!(config.panes.agent, Agent::None, "an empty shell on install");
        assert_eq!(config.panes.view, PaneView::Split);
        let json = serde_json::to_string(&config).expect("serialised");
        assert!(!json.contains("panes"), "{json}");

        // A file from before N-WP26 reads the same way.
        let scratch = Scratch::new("panes-absent");
        std::fs::write(scratch.file(), r#"{"schemaVersion":1,"autostart":true}"#).expect("seeded");
        let read = Config::read(&scratch.file()).expect("read");
        assert_eq!(read.panes, PanesSettings::default());
    }

    #[test]
    fn the_terminals_settings_survive_a_round_trip() {
        let scratch = Scratch::new("panes-round-trip");
        let config = Config {
            panes: PanesSettings {
                enabled: true,
                agent: Agent::Codex,
                view: PaneView::Grid,
                extra: Map::new(),
            },
            ..Config::default()
        };
        config.write(&scratch.file()).expect("written");
        let text = std::fs::read_to_string(scratch.file()).expect("re-read");
        assert!(
            text.contains(r#""enabled": true"#)
                && text.contains(r#""agent": "codex""#)
                && text.contains(r#""view": "grid""#),
            "{text}"
        );
        assert_eq!(Config::read(&scratch.file()).expect("read back"), config);
    }

    #[test]
    fn a_terminals_value_nobody_knows_costs_that_one_field_and_nothing_else() {
        let scratch = Scratch::new("panes-tolerant");
        for (body, enabled, agent, view) in [
            (
                r#"{"autostart":true,"panes":{"enabled":true,"agent":"both","view":"grid"}}"#,
                true,
                Agent::None,
                PaneView::Grid,
            ),
            (
                r#"{"autostart":true,"panes":{"enabled":"yes","agent":"claude","view":"sideways"}}"#,
                false,
                Agent::Claude,
                PaneView::Split,
            ),
            (
                r#"{"autostart":true,"panes":"on"}"#,
                false,
                Agent::None,
                PaneView::Split,
            ),
            (
                r#"{"autostart":true,"panes":null}"#,
                false,
                Agent::None,
                PaneView::Split,
            ),
            (
                r#"{"autostart":true,"panes":{"agent":7}}"#,
                false,
                Agent::None,
                PaneView::Split,
            ),
        ] {
            std::fs::write(scratch.file(), body).expect("seeded");
            let read = Config::read(&scratch.file()).expect("the document still parses");
            assert_eq!(
                (read.panes.enabled, read.panes.agent, read.panes.view),
                (enabled, agent, view),
                "{body}"
            );
            assert!(read.autostart, "the other settings survive it: {body}");
        }
    }

    #[test]
    fn a_terminals_key_from_a_newer_build_is_kept() {
        let scratch = Scratch::new("panes-newer");
        std::fs::write(
            scratch.file(),
            r#"{"panes":{"enabled":true,"agent":"none","view":"canvas","arrangement":{"t1":[1]}}}"#,
        )
        .expect("seeded");
        let read = Config::read(&scratch.file()).expect("read");
        assert!(read.panes.enabled);
        assert_eq!(read.panes.view, PaneView::Canvas);
        read.write(&scratch.file()).expect("written");
        let text = std::fs::read_to_string(scratch.file()).expect("re-read");
        assert!(text.contains("arrangement"), "{text}");
    }

    #[test]
    fn setting_the_terminals_to_what_they_already_are_writes_nothing() {
        let mut config = Config::default();
        assert!(
            !config
                .set_panes(PanesSettings::default())
                .expect("no write needed")
        );
    }

    /* ---- N-WP28: the arrangement ------------------------------------ */

    fn folder(name: &str) -> String {
        if cfg!(windows) {
            format!(r"C:\Users\someone\{name}")
        } else {
            format!("/home/someone/{name}")
        }
    }

    fn arranged() -> Config {
        let text = serde_json::json!({
            "schemaVersion": 1,
            "autostart": true,
            "panes": { "enabled": true, "agent": "claude", "view": "grid" },
            "panesArrangement": { "v": 1, "tabs": {
                "t1": { "manual": true, "tree": { "kind": "split", "dir": "row", "ratios": [0.3, 0.7],
                    "children": [ { "kind": "leaf", "folder": folder("proj ü x") },
                                  { "kind": "leaf", "folder": folder("other") } ] } },
                "all": { "manual": false, "tree": { "kind": "leaf", "folder": folder("home") } }
            } }
        });
        serde_json::from_value(text).expect("read")
    }

    #[test]
    fn the_arrangement_survives_a_round_trip_beside_the_switches() {
        let scratch = Scratch::new("arrangement-round-trip");
        let config = arranged();
        assert_eq!(config.panes_arrangement.len(), 2);
        assert!(config.panes_arrangement["t1"].manual);
        config.write(&scratch.file()).expect("written");
        let text = std::fs::read_to_string(scratch.file()).expect("re-read");
        let value: Value = serde_json::from_str(&text).expect("json");
        assert!(
            value["panesArrangement"]["tabs"]["t1"].is_object(),
            "{text}"
        );
        assert!(
            value["panes"].get("arrangement").is_none() && value["panes"]["agent"] == "claude",
            "a key of its own, and the switches untouched: {text}"
        );
        assert_eq!(Config::read(&scratch.file()).expect("read back"), config);
    }

    #[test]
    fn no_arrangement_writes_no_key() {
        let json = serde_json::to_string(&Config::default()).expect("serialised");
        assert!(!json.contains("panesArrangement"), "{json}");
        let read: Config =
            serde_json::from_str(r#"{"schemaVersion":1,"autostart":true}"#).expect("read");
        assert!(read.panes_arrangement.is_empty());
    }

    #[test]
    fn a_malformed_or_oversized_arrangement_is_dropped_and_nothing_else_is() {
        let scratch = Scratch::new("arrangement-bad");
        let many: Map<String, Value> = (0..40)
            .map(|n| {
                (
                    format!("t{n}"),
                    serde_json::json!({ "tree": { "kind": "leaf", "folder": folder("x") } }),
                )
            })
            .collect();
        // More nodes than any arrangement this shell writes: not walked, dropped whole.
        let wide = serde_json::json!({ "kind": "split", "dir": "row", "children":
            (0..5000).map(|n| serde_json::json!({ "kind": "leaf", "folder": folder(&format!("f{n}")) })).collect::<Vec<_>>() });
        for arrangement in [
            serde_json::json!("everything"),
            serde_json::json!(null),
            serde_json::json!([1, 2, 3]),
            serde_json::json!({ "tabs": "t1" }),
            serde_json::json!({ "tabs": { "t1": { "tree": { "kind": "leaf", "folder": "relative" } } } }),
            serde_json::json!({ "tabs": Value::Object(many.clone()) }),
            serde_json::json!({ "tabs": { "t1": { "tree": wide.clone() } } }),
        ] {
            let body = serde_json::json!({
                "autostart": true,
                "panes": { "enabled": true },
                "panesArrangement": arrangement,
            });
            std::fs::write(scratch.file(), body.to_string()).expect("seeded");
            let read = Config::read(&scratch.file()).expect("the document still parses");
            assert!(read.panes_arrangement.is_empty());
            assert!(read.autostart && read.panes.enabled, "the rest survives it");
            read.write(&scratch.file()).expect("written");
            let text = std::fs::read_to_string(scratch.file()).expect("re-read");
            assert!(
                !text.contains("panesArrangement"),
                "dropped from the file too"
            );
        }
    }

    #[test]
    fn a_build_that_predates_the_arrangement_keeps_it() {
        // What a build before N-WP28 is: this document without the field, every key it does
        // not know kept in `extra` and written back. Its whole reader is `Config`'s `extra`,
        // so it is modelled by a map that knows only the older keys.
        #[derive(Serialize, Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Older {
            #[serde(default)]
            autostart: bool,
            #[serde(flatten)]
            extra: Map<String, Value>,
        }
        let written = serde_json::to_string(&arranged()).expect("serialised");
        let older: Older = serde_json::from_str(&written).expect("an older build reads it");
        let rewritten = serde_json::to_string(&older).expect("and writes it back");
        let again: Config = serde_json::from_str(&rewritten).expect("this build reads that");
        assert_eq!(again.panes_arrangement, arranged().panes_arrangement);
    }

    /// The collision this module exists to avoid, asserted rather than described.
    #[test]
    fn the_file_is_not_the_one_nazar_tray_owns() {
        let path = config_path();
        if let Some(path) = path {
            assert_eq!(
                path.file_name().and_then(|name| name.to_str()),
                Some("desktop.json"),
                "config.json in this directory belongs to nazar-tray"
            );
        }
    }
}
