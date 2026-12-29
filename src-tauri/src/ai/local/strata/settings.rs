//! The options one `strata launch` is given, and the flags they produce.
//!
//! Mirrors `local/settings.rs` in purpose: a settings struct that owns its own
//! argument construction, so the settings page and the launcher cannot disagree
//! about what will run. The difference is the surface: Strata exposes a small,
//! documented set of launch flags, and the rest of its engine options travel
//! through `--set key=value` or the run config it writes itself. This struct
//! covers the flags only; the page links the engine's own settings rather than
//! pretending to duplicate them.
//!
//! ## Safety
//!
//! There is deliberately **no stop flag and no automatic restart**. Strata can
//! be serving a model the user started in its own app, and a launch that
//! restarted it would end answers in progress. `restart` exists, but defaults
//! to off and is only ever set by the user ticking it.

use serde::{Deserialize, Serialize};

use super::PORT;

/// Context Strata runs at unless the user picks another size.
///
/// 128K matches the app's own fresh-launch default, and is the size this page
/// opens on.
pub const DEFAULT_CONTEXT: &str = "128k";

/// Conversation-memory formats `strata launch --kv` accepts.
pub const KV_FORMATS: [&str; 4] = ["int8", "q4_0", "k8v4", "fp16"];

/// How pictures are handled. `auto` is Strata's own default.
pub const VISION_MODES: [&str; 5] = ["auto", "on", "off", "gpu", "cpu"];

/// Which drafter guesses ahead. `auto` is Strata's own default.
pub const DRAFTING_MODES: [&str; 4] = ["auto", "mtp", "dflash2", "off"];

/// Tuning work at start. The app's default is `skip`: a settings page should not
/// quietly start a 20-minute measurement when the user pressed Load.
pub const TUNE_MODES: [&str; 3] = ["skip", "quick", "thorough"];

/// The flags the app sets itself, which the extra-arguments box may not repeat.
pub const RESERVED_ARGUMENTS: [&str; 6] = [
    "--model-path",
    "--port",
    "--access",
    "--yes",
    "--no-tui",
    "--restart",
];

/// Every tunable for one Strata launch.
///
/// `#[serde(default)]` throughout, so a record written by an older build still
/// loads: a missing field takes its default rather than failing the whole parse.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct StrataLaunchSettings {
    /// `--context`. `32k`, `128k`, or a token count.
    pub context: String,
    /// `--kv`. Conversation-memory format.
    pub kv: String,
    /// `--vision`. Picture reading.
    pub vision: String,
    /// `--parallel`. Requests answered at once. `None` leaves Strata's own
    /// fit-to-your-card default in place, which is the better answer on hardware
    /// the user has not thought about.
    pub parallel: Option<u32>,
    /// `--mtp`. The draft layer. `None` leaves Strata's default (on) alone.
    pub mtp: Option<bool>,
    /// `--drafting`. Which drafter guesses ahead.
    pub drafting: String,
    /// `--port`. Deliberately `43137`: the llama.cpp server owns `43127`, and
    /// ten ports of separation keeps the two from ever colliding or being
    /// mistaken for each other by a client.
    pub port: u16,
    /// `--data-dir`. Where new downloads go. `None` uses Strata's own folder.
    pub data_dir: Option<String>,
    /// `--tune`. Tuning at start; `skip` by default.
    pub tune: String,
    /// Whether to keep RAM free for other programs (Strata's "Leave room for my
    /// work").
    ///
    /// **Off is the app's "Full performance"**, and it is the default because it
    /// is what makes this model fast: with the Windows rule the engine reserves
    /// 7 GiB of RAM (a fifth of the PC's, 5-8 GiB), refuses its pinned expert
    /// arena, and re-reads the GGUF from disk during every cold prefill. Off
    /// asks the engine to keep only a gigabyte free, which is still enough for
    /// the arena while leaving a cushion against an out-of-memory crash.
    pub leave_room: bool,
    /// `--restart`. Stops a model serving different choices before starting.
    ///
    /// Off by default and never turned on by the app: that running model may be
    /// the user's own, started in Strata's app.
    pub restart: bool,
    /// `--preset NAME`. Start a saved Strata preset instead of assembling flags.
    pub preset: Option<String>,
    /// A free-form argument list appended to the generated one.
    ///
    /// Appended rather than replacing, unlike llama.cpp's custom list: Strata's
    /// generated flags include the model path and port, which the app needs to
    /// find the server it just started.
    pub extra_args: Option<String>,
}

impl Default for StrataLaunchSettings {
    fn default() -> Self {
        Self {
            context: DEFAULT_CONTEXT.to_string(),
            // Strata's documented default. Spelled out rather than omitted so
            // the page can show what will run.
            kv: "int8".to_string(),
            vision: "auto".to_string(),
            parallel: None,
            mtp: None,
            drafting: "auto".to_string(),
            port: PORT,
            data_dir: None,
            tune: "skip".to_string(),
            // Full performance, exactly like the app's current mode.
            leave_room: false,
            restart: false,
            preset: None,
            extra_args: None,
        }
    }
}

impl StrataLaunchSettings {
    /// The context one conversation actually receives, in tokens.
    ///
    /// Accepts both forms Strata documents: `32k` and a plain token count. An
    /// unreadable value falls back to the default rather than to zero, because a
    /// zero window would make the composer's ring divide by nothing.
    pub fn context_tokens(&self) -> u64 {
        parse_context(&self.context).unwrap_or_else(|| parse_context(DEFAULT_CONTEXT).unwrap_or(32_768))
    }

    /// The flags this configuration produces, in a stable order.
    ///
    /// A pure function of the settings, so a test can assert the exact list
    /// without starting anything.
    pub fn to_args(&self) -> Vec<String> {
        let mut args: Vec<String> = Vec::new();
        fn push(args: &mut Vec<String>, flag: &str, value: &str) {
            args.push(flag.to_string());
            args.push(value.to_string());
        }

        // A preset already carries a whole configuration; adding individual
        // flags on top is meaningful to Strata ("other flags change that start
        // only"), so both are passed when both are set.
        if let Some(preset) = &self.preset {
            if !preset.trim().is_empty() {
                push(&mut args, "--preset", preset.trim());
            }
        }
        if self.preset.as_deref().map_or(true, |preset| preset.trim().is_empty()) {
            // Only values that differ from Strata's own defaults are sent. Its
            // default is already 128K and int8; repeating them made the command
            // look like choices the user had made, and made a change to those
            // defaults upstream something this app had pinned.
            if self.context.trim() != DEFAULT_CONTEXT {
                push(&mut args, "--context", self.context.trim());
            }
            if self.kv != "int8" {
                push(&mut args, "--kv", self.kv.trim());
            }
            if self.vision != "auto" {
                push(&mut args, "--vision", self.vision.trim());
            }
        }
        if let Some(parallel) = self.parallel {
            push(&mut args, "--parallel", &parallel.clamp(1, 64).to_string());
        }
        if let Some(mtp) = self.mtp {
            push(&mut args, "--mtp", if mtp { "on" } else { "off" });
        }
        if self.drafting != "auto" {
            push(&mut args, "--drafting", self.drafting.trim());
        }
        if self.tune != "skip" {
            push(&mut args, "--tune", self.tune.trim());
        }
        // The app's "Leave room for my work" switch. Off is an explicit value
        // rather than "leave it out": Strata's Windows default is the
        // room-keeping rule, so omitting it would pin us back to the slow path.
        // One gigabyte, not zero: the arena still fits, and a stray allocation
        // has somewhere to go before the machine starts swapping.
        if !self.leave_room {
            args.push("--set".to_string());
            args.push("STRATA_RAM_KEEP_GIB=1".to_string());
        }
        if let Some(dir) = &self.data_dir {
            if !dir.trim().is_empty() {
                push(&mut args, "--data-dir", dir.trim());
            }
        }
        args
    }

    /// The generated flags plus whatever the user typed in the extra box.
    ///
    /// The shared splitter is the llama.cpp one, so quoted paths behave the same
    /// way in both settings pages.
    pub fn effective_args(&self) -> Vec<String> {
        let mut args = self.to_args();
        if let Some(extra) = &self.extra_args {
            if !extra.trim().is_empty() {
                args.extend(crate::ai::local::settings::split_arguments(extra));
            }
        }
        args
    }

    /// Clamps every choice to a value Strata documents.
    ///
    /// The page offers only these values; this is the backstop for a record
    /// edited by hand or written by an older build. An unknown value becomes the
    /// default rather than reaching the CLI as an error at spawn time.
    pub fn sanitised(mut self) -> Self {
        if !KV_FORMATS.contains(&self.kv.as_str()) {
            self.kv = "int8".to_string();
        }
        if !VISION_MODES.contains(&self.vision.as_str()) {
            self.vision = "auto".to_string();
        }
        if !DRAFTING_MODES.contains(&self.drafting.as_str()) {
            self.drafting = "auto".to_string();
        }
        if !TUNE_MODES.contains(&self.tune.as_str()) {
            self.tune = "skip".to_string();
        }
        if self.context.trim().is_empty() || parse_context(&self.context).is_none() {
            self.context = DEFAULT_CONTEXT.to_string();
        }
        if self.port == 0 {
            self.port = PORT;
        }
        if let Some(preset) = self.preset.as_deref() {
            if preset.trim().is_empty() {
                self.preset = None;
            }
        }
        self
    }

    /// Refuses a custom list that would take over a flag the app needs.
    ///
    /// The same rule and wording as the llama.cpp page: the app has to know the
    /// path, port and access it launched with, so those four stay out of the box.
    pub fn check_reserved(&self) -> Result<(), String> {
        if let Some(argument) = self
            .effective_args()
            .into_iter()
            .find(|argument| RESERVED_ARGUMENTS.contains(&argument.as_str()))
        {
            return Err(format!(
                "{argument} is set by the app, so it cannot appear in the extra arguments."
            ));
        }
        Ok(())
    }
}

/// Parses `32k`, `131072`, or `32000` into a token count.
pub fn parse_context(raw: &str) -> Option<u64> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return None;
    }
    let (number, scale) = match trimmed.strip_suffix('k') {
        Some(number) => (number.trim(), 1024),
        None => (trimmed.as_str(), 1),
    };
    number
        .parse::<u64>()
        .ok()
        .filter(|tokens| *tokens > 0)
        .map(|tokens| tokens * scale)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The port rule from the brief: ten above the llama.cpp server.
    #[test]
    fn the_default_port_is_ten_above_llama_cpp() {
        assert_eq!(PORT, 43_127 + 10);
    }

    /// Both documented context spellings reach the CLI unchanged.
    #[test]
    fn the_context_is_passed_as_written() {
        for value in ["32k", "64k", "131072"] {
            let settings = StrataLaunchSettings {
                context: value.to_string(),
                ..StrataLaunchSettings::default()
            };
            assert!(settings
                .to_args()
                .windows(2)
                .any(|pair| pair[0] == "--context" && pair[1] == value));
        }
    }

    /// The default record asks for full performance and nothing else.
    #[test]
    fn the_default_settings_use_full_performance() {
        assert_eq!(
            StrataLaunchSettings::default().to_args(),
            vec!["--set", "STRATA_RAM_KEEP_GIB=1"]
        );
    }

    /// Choosing to leave room lets Strata apply its own Windows RAM rule.
    #[test]
    fn leaving_room_passes_no_override() {
        let settings = StrataLaunchSettings {
            leave_room: true,
            ..StrataLaunchSettings::default()
        };
        assert!(settings.to_args().is_empty());
    }

    /// The window the composer draws comes from the same string the CLI gets.
    #[test]
    fn the_context_tokens_match_the_flag() {
        assert_eq!(parse_context("32k"), Some(32_768));
        assert_eq!(parse_context("131072"), Some(131_072));
        assert_eq!(parse_context("wat"), None);
        assert_eq!(StrataLaunchSettings::default().context_tokens(), 131_072);
    }

    /// Off is left out entirely rather than sent as an empty or false flag.
    #[test]
    fn an_unset_option_passes_nothing() {
        let args = StrataLaunchSettings::default().to_args();
        assert!(!args.iter().any(|arg| arg == "--parallel"));
        assert!(!args.iter().any(|arg| arg == "--mtp"));
        assert!(!args.iter().any(|arg| arg == "--restart"));
        // `auto` and `skip` are Strata's own defaults; repeating them is noise.
        assert!(!args.iter().any(|arg| arg == "--vision"));
        assert!(!args.iter().any(|arg| arg == "--drafting"));
        assert!(!args.iter().any(|arg| arg == "--tune"));
    }

    /// An unknown value from an older record cannot reach the CLI.
    #[test]
    fn unknown_choices_fall_back_to_defaults() {
        let settings = StrataLaunchSettings {
            kv: "q9".to_string(),
            vision: "telepathy".to_string(),
            drafting: "oracle".to_string(),
            tune: "forever".to_string(),
            ..StrataLaunchSettings::default()
        }
        .sanitised();
        assert_eq!(settings.kv, "int8");
        assert_eq!(settings.vision, "auto");
        assert_eq!(settings.drafting, "auto");
        assert_eq!(settings.tune, "skip");
    }

    /// The app's own flags cannot be redefined from the extra box.
    #[test]
    fn the_extra_arguments_cannot_take_the_model_or_port() {
        let settings = StrataLaunchSettings {
            extra_args: Some("--port 9999".to_string()),
            ..StrataLaunchSettings::default()
        };
        assert!(settings.check_reserved().is_err());
    }
}
