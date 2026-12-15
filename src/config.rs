//! The TOML configuration of the hub.

use std::collections::HashMap;
use std::path::PathBuf;

use serde::Deserialize;

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub server: Server,
    #[serde(default)]
    pub keys: Vec<Key>,
    #[serde(default)]
    pub scheduler: Scheduler,
    #[serde(default)]
    pub memory: Memory,
    #[serde(default)]
    pub languages: Languages,
    #[serde(default)]
    pub chunking: Chunking,
    pub engines: Vec<Engine>,
    /// Wyoming STT listeners, one model for each port.
    #[serde(default)]
    pub wyoming: Vec<Wyoming>,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct Server {
    pub listen: String,
    #[serde(default = "d_100")]
    pub max_upload_mb: u64,
    #[serde(default = "d_16")]
    pub field_max_kb: usize,
    pub tmp_dir: String,
    #[serde(default = "d_ffmpeg")]
    pub ffmpeg: String,
    #[serde(default = "d_60")]
    pub ffmpeg_timeout_s: u64,
    /// The largest number of ffmpeg children at one time.
    #[serde(default = "d_2")]
    pub ffmpeg_parallel: usize,
    /// `true` turns authentication off. Use it for tests only.
    #[serde(default)]
    pub open: bool,
    /// The priority class of each request in open mode.
    #[serde(default = "d_1u8")]
    pub open_class: u8,
    /// The model for a request that has no `model` field.
    pub default_model: Option<String>,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct Key {
    pub name: String,
    /// The key text. Prefer `key_env`, which keeps the key out of the file.
    pub key: Option<String>,
    /// The name of the environment variable that holds the key.
    pub key_env: Option<String>,
    /// 0 = voice, 1 = interactive, 2 = batch.
    pub class: u8,
    /// A class-0 job of this key can go to the fallback engine of its model.
    #[serde(default)]
    pub allow_fallback: bool,
    /// The resolved key text. `load` fills it.
    #[serde(skip)]
    pub secret: String,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields, default)]
pub struct Scheduler {
    /// The longest wait in the queue for each class. After it, the job gets 503.
    pub class_timeout_s: [u64; 3],
    /// The largest number of waiting jobs for each class, for each model.
    pub class_max_queue: [usize; 3],
    /// Audio longer than this value makes the job a batch job.
    pub batch_if_audio_longer_s: f64,
    /// A batch job that waits longer than this value rises to class 1.
    pub aging_after_s: u64,
    /// A class-0 or class-1 job cancels a running batch job on the same engine.
    pub preempt: bool,
    pub retry_after_s: u32,
    /// The longest run time of one job in the engine, for each class. 0 = no limit.
    /// After it, the hub cancels the job. If the engine does not stop, the hub stops it.
    pub run_timeout_s: [u64; 3],
}

impl Default for Scheduler {
    fn default() -> Self {
        Scheduler {
            class_timeout_s: [15, 120, 1800],
            class_max_queue: [8, 32, 256],
            batch_if_audio_longer_s: 60.0,
            aging_after_s: 120,
            preempt: true,
            retry_after_s: 5,
            run_timeout_s: [30, 300, 3600],
        }
    }
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields, default)]
pub struct Memory {
    /// The sum of the costs of all resident engines stays at or below this value.
    pub engine_budget_mb: u64,
    /// The system must have the cost of the engine plus this value available before a load.
    pub headroom_mb: u64,
    /// An engine stays resident for this time after a load before it can be evicted.
    pub min_resident_s: u64,
    /// At this pressure level the hub stops idle engines (macOS: 2 = warning).
    pub evict_on_pressure: u32,
    /// At this pressure level the hub does not load engines (macOS: 4 = critical).
    pub refuse_loads_on: u32,
}

impl Default for Memory {
    fn default() -> Self {
        Memory {
            engine_budget_mb: 5200,
            headroom_mb: 400,
            min_resident_s: 20,
            evict_on_pressure: 2,
            refuse_loads_on: 4,
        }
    }
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(deny_unknown_fields, default)]
pub struct Languages {
    /// More names for languages, for example `"brazilian portuguese" = "pt"`.
    pub extra: HashMap<String, String>,
}

/// How the hub cuts long audio into windows (the RMS window cutter).
#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields, default)]
pub struct Chunking {
    /// A window is at most this long (120 s at most).
    pub window_max_s: f64,
    /// The cut falls at or after this time in the window.
    pub window_min_s: f64,
    /// The cut falls in the quietest span of this length.
    pub cut_window_ms: u64,
    /// The length of one frame of the energy curve.
    pub frame_ms: u64,
}

impl Default for Chunking {
    fn default() -> Self {
        Chunking { window_max_s: 35.0, window_min_s: 30.0, cut_window_ms: 200, frame_ms: 20 }
    }
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct Wyoming {
    pub listen: String,
    /// The id of the STT engine for this port.
    pub model: String,
    #[serde(default = "d_wy_languages")]
    pub languages: Vec<String>,
}

#[derive(Deserialize, Debug, Clone, Copy, PartialEq)]
pub enum Adapter {
    /// speech.cpp `speech worker`, JSON Lines protocol 4.
    #[serde(rename = "speech-worker")]
    SpeechWorker,
    /// One JSON line for each request and each answer (see `runners/`).
    #[serde(rename = "jsonl")]
    Jsonl,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct Engine {
    pub id: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    pub adapter: Adapter,
    pub cmd: Vec<String>,
    #[serde(default)]
    pub env: HashMap<String, String>,
    pub cwd: Option<String>,
    #[serde(default = "d_60")]
    pub ready_timeout_s: u64,
    /// The memory cost in MB that the planner uses.
    pub cost_mb: u64,
    /// The planner evicts engines with a low value first.
    #[serde(default = "d_1u32")]
    pub evict_cost: u32,
    /// The hub stops the engine after this idle time. 0 = no idle stop.
    #[serde(default)]
    pub ttl_s: u64,
    /// The hub never stops a persistent engine to make room.
    #[serde(default)]
    pub persistent: bool,
    /// The request fields that the engine takes: "language", "prompt".
    #[serde(default)]
    pub fields: Vec<String>,
    /// The language codes that the engine takes. Empty = all codes.
    #[serde(default)]
    pub languages: Vec<String>,
    /// The model that takes a class-0 job when this engine cannot start it at once.
    pub fallback: Option<String>,
}

fn d_100() -> u64 {
    100
}
fn d_60() -> u64 {
    60
}
fn d_16() -> usize {
    16
}
fn d_2() -> usize {
    2
}
fn d_1u8() -> u8 {
    1
}
fn d_1u32() -> u32 {
    1
}
fn d_wy_languages() -> Vec<String> {
    vec!["pt".into(), "pt-BR".into(), "en".into()]
}
fn d_ffmpeg() -> String {
    "ffmpeg".into()
}

/// Changes a leading `~/` into the home folder of the user.
pub fn expand_home(s: &str) -> String {
    match (s.strip_prefix("~/"), std::env::var("HOME")) {
        (Some(rest), Ok(home)) => format!("{home}/{rest}"),
        _ => s.to_string(),
    }
}

impl Config {
    pub fn parse(text: &str) -> Result<Config, String> {
        let mut cfg: Config = toml::from_str(text).map_err(|e| e.to_string())?;
        cfg.server.tmp_dir = expand_home(&cfg.server.tmp_dir);
        cfg.server.ffmpeg = expand_home(&cfg.server.ffmpeg);
        if cfg.server.open_class > 2 {
            return Err("server.open_class must be 0, 1 or 2".into());
        }
        if cfg.engines.is_empty() {
            return Err("the config has no [[engines]]".into());
        }
        for e in &mut cfg.engines {
            if e.cmd.is_empty() {
                return Err(format!("engine {}: cmd is empty", e.id));
            }
            for part in e.cmd.iter_mut() {
                *part = expand_home(part);
            }
            for value in e.env.values_mut() {
                *value = expand_home(value);
            }
            e.cwd = e.cwd.as_deref().map(expand_home);
        }
        for (i, e) in cfg.engines.iter().enumerate() {
            let mut names = vec![&e.id];
            names.extend(e.aliases.iter());
            for name in names {
                if cfg.engines.iter().enumerate().any(|(j, o)| {
                    j != i && (o.id.eq_ignore_ascii_case(name) || o.aliases.iter().any(|a| a.eq_ignore_ascii_case(name)))
                }) {
                    return Err(format!("the model name {name} is in two engines"));
                }
            }
            if let Some(fb) = &e.fallback {
                if cfg.engine_index(fb).is_none() {
                    return Err(format!("engine {}: fallback {fb} is not a model", e.id));
                }
            }
        }
        for w in &cfg.wyoming {
            match cfg.engine_index(&w.model) {
                Some(_) => {}
                _ => return Err(format!("wyoming {}: model {} is not an STT engine", w.listen, w.model)),
            }
        }
        if let Some(model) = &cfg.server.default_model {
            if cfg.engine_index(model).is_none() {
                return Err(format!("server.default_model {model} is not a model"));
            }
        }
        let c = &cfg.chunking;
        if !(c.window_min_s > 1.0 && c.window_min_s < c.window_max_s && c.window_max_s <= 120.0 && c.frame_ms > 0 && c.cut_window_ms >= c.frame_ms) {
            return Err("chunking: need 1 < window_min_s < window_max_s <= 120 and cut_window_ms >= frame_ms > 0".into());
        }
        for k in &mut cfg.keys {
            if k.class > 2 {
                return Err(format!("key {}: class must be 0, 1 or 2", k.name));
            }
            k.secret = match (&k.key, &k.key_env) {
                (Some(text), None) => text.clone(),
                (None, Some(var)) => std::env::var(var)
                    .map_err(|_| format!("key {}: the variable {var} is not set", k.name))?,
                _ => return Err(format!("key {}: give `key` or `key_env`, not both", k.name)),
            };
            if k.secret.is_empty() {
                return Err(format!("key {}: the key is empty", k.name));
            }
        }
        if cfg.keys.is_empty() && !cfg.server.open {
            return Err("the config has no [[keys]]; add keys or set server.open = true".into());
        }
        Ok(cfg)
    }

    pub fn load(path: &str) -> Result<Config, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
        Config::parse(&text).map_err(|e| format!("{path}: {e}"))
    }

    /// Finds an engine by its id or by one of its aliases. Case does not matter.
    pub fn engine_index(&self, model: &str) -> Option<usize> {
        self.engines.iter().position(|e| {
            e.id.eq_ignore_ascii_case(model) || e.aliases.iter().any(|a| a.eq_ignore_ascii_case(model))
        })
    }

    /// The ids of all models.
    pub fn model_ids(&self) -> Vec<&str> {
        self.engines.iter().map(|e| e.id.as_str()).collect()
    }

    pub fn tmp_dir(&self) -> PathBuf {
        PathBuf::from(&self.server.tmp_dir)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_example_config_parses() {
        let text = include_str!("../examples/m1.toml");
        std::env::set_var("SSW_KEY_VOICE", "k0");
        std::env::set_var("SSW_KEY_APP", "k1");
        std::env::set_var("SSW_KEY_BATCH", "k2");
        let cfg = Config::parse(text).unwrap();
        assert_eq!(cfg.model_ids(), ["cohere-transcribe-2.0", "cohere-transcribe-2.0-nano-coreml"]);
        assert_eq!(cfg.server.default_model.as_deref(), Some("cohere-transcribe-2.0"));
        assert_eq!(cfg.scheduler.run_timeout_s, [30, 300, 300]);
        assert_eq!(cfg.wyoming.len(), 2);
        assert_eq!((cfg.wyoming[0].listen.as_str(), cfg.wyoming[0].model.as_str()), ("0.0.0.0:10310", "cohere-transcribe-2.0"));
        assert_eq!((cfg.wyoming[1].listen.as_str(), cfg.wyoming[1].model.as_str()), ("0.0.0.0:10311", "cohere-transcribe-2.0-nano-coreml"));
        assert_eq!(cfg.engine_index("cohere"), Some(0));
        assert_eq!(cfg.engine_index("COHERE-NANO-COREML"), Some(1));
        assert_eq!(cfg.engine_index("cohere-nano"), None);
        assert_eq!((cfg.engines[0].cost_mb, cfg.engines[1].cost_mb), (2600, 300));
        assert!(cfg.engines.iter().all(|e| e.adapter == Adapter::Jsonl));
        assert_eq!(cfg.engines[0].fields, ["language"]);
        assert!(cfg.engines[0].cmd.iter().all(|c| !c.starts_with('~')));
        assert!(cfg.engines[0].cmd[1].ends_with("cohere-transcribe-2.0-Q8_0.gguf"));
        assert!(cfg.engines[1].persistent);
    }

    #[test]
    fn a_config_without_keys_needs_open_mode() {
        let base = "[server]\nlisten='127.0.0.1:1'\ntmp_dir='/tmp/x'\n[[engines]]\nid='a'\nadapter='jsonl'\ncmd=['x']\ncost_mb=1\n";
        assert!(Config::parse(base).is_err());
        assert!(Config::parse(&base.replace("tmp_dir", "open=true\ntmp_dir")).is_ok());
    }

    #[test]
    fn an_unknown_config_key_is_an_error() {
        let text = "[server]\nlisten='x'\ntmp_dir='/tmp/x'\nopen=true\nwrong=1\n[[engines]]\nid='a'\nadapter='jsonl'\ncmd=['x']\ncost_mb=1\n";
        assert!(Config::parse(text).is_err());
    }
}
