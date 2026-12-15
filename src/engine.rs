//! Engines are child processes. One task supervises one child: it starts
//! the child, sends one request at a time, reads the answers and stops it.
//!
//! One adapter exists, `jsonl`. It uses stdin and stdout: one line
//! `{"file","offset","len","language"?,"prompt"?}` for each request. `offset`
//! and `len` are the byte range of the audio inside the WAV file (the data
//! chunk, or a window of it). The runner reads only that range. One answer
//! line is `{"file","text","segments"?,"words"?}` or `{"file","error","kind"?}`.
//! Times are in seconds from the start of the range. `kind:"device"` means the
//! device is broken: the hub restarts the engine. The first line of the child
//! is `{"ready":true}`.

use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::mpsc::UnboundedReceiver;

use crate::config::Engine;
use crate::guard;
use crate::pipeline::Word;

/// The time that a child gets to exit after its stdin closes.
const EXIT_GRACE: Duration = Duration::from_secs(5);

/// One request for an engine. The audio is a 16 kHz mono 16-bit WAV file.
#[derive(Debug, Clone)]
pub struct Run {
    pub job: u64,
    pub wav: PathBuf,
    pub data_offset: u64,
    pub data_len: u64,
    pub language: Option<String>,
    pub prompt: Option<String>,
}

pub enum Cmd {
    Run(Run),
    /// Stop the request that runs now.
    Cancel,
    /// Stop the child.
    Stop,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Segment {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Output {
    pub text: String,
    pub segments: Vec<Segment>,
    /// The language that the engine heard, when the engine tells it.
    pub language: Option<String>,
    /// Word times in seconds from the start of the audio (when the engine gives them).
    pub words: Vec<Word>,
}

#[derive(Debug, PartialEq)]
pub enum Fail {
    // Kept for a jsonl cancel later.
    #[allow(dead_code)]
    Cancelled,
    Error(String),
    /// The engine is broken (a device error or a Metal out of memory error). The request fails and the scheduler stops the engine.
    Broken(String),
}

pub enum Event {
    Ready { load_ms: u64 },
    Done { job: u64, result: Result<Output, Fail> },
    /// The child is gone. This is always the last event of a task.
    Exited { reason: String },
}

/// Starts the child in its own process group. A signal to the group also
/// stops the children of the child. The guard stops the group if the hub dies.
pub fn spawn(cfg: &Engine) -> std::io::Result<Child> {
    let mut cmd = Command::new(&cfg.cmd[0]);
    cmd.args(&cfg.cmd[1..])
        .envs(&cfg.env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .process_group(0);
    if let Some(cwd) = &cfg.cwd {
        cmd.current_dir(cwd);
    }
    let child = cmd.spawn()?;
    if let Some(pid) = child.id() {
        guard::add(pid);
    }
    Ok(child)
}

/// Sends a signal to the process group of a child.
pub fn kill_group(pid: u32, signal: i32) {
    // SAFETY: killpg has no memory effects. A group that is gone gives ESRCH.
    unsafe {
        libc::killpg(pid as i32, signal);
    }
}

/// What the answer line of an engine means for the request that runs.
#[derive(Debug, PartialEq)]
enum Parsed {
    /// The line ends the request.
    Terminal(Result<Output, Fail>),
    /// The line is for another request or it is a progress message.
    Other,
}

fn segments(value: &Value) -> Vec<Segment> {
    let list = value.get("segments").and_then(Value::as_array);
    list.into_iter()
        .flatten()
        .filter_map(|s| {
            Some(Segment {
                start: s.get("start")?.as_f64()?,
                end: s.get("end")?.as_f64()?,
                text: s.get("text")?.as_str()?.trim().to_string(),
            })
        })
        .collect()
}

/// The words of an answer: `[{"text","start","end"}]`, in seconds.
fn words(value: &Value) -> Vec<Word> {
    let list = value.get("words").and_then(Value::as_array);
    list.into_iter()
        .flatten()
        .filter_map(|w| Some(Word { text: w.get("text")?.as_str()?.trim().to_string(), start: w.get("start")?.as_f64()?, end: w.get("end")?.as_f64()? }))
        .collect()
}

/// True when an error text says that the GPU ran out of memory.
fn is_metal_oom(text: &str) -> bool {
    let t = text.to_lowercase();
    t.contains("kiogpucommandbuffercallbackerroroutofmemory")
        || (t.contains("metal") || t.contains("mtl")) && (t.contains("out of memory") || t.contains("outofmemory") || t.contains("insufficient memory"))
}

/// An engine error. A device error or a Metal out of memory error is `Broken`.
fn failure(message: String, kind: Option<&str>) -> Fail {
    if kind == Some("device") || is_metal_oom(&message) {
        Fail::Broken(message)
    } else {
        Fail::Error(message)
    }
}

fn text_of(value: &Value) -> String {
    value.get("text").and_then(Value::as_str).unwrap_or("").trim().to_string()
}

/// Reads one answer line of a `jsonl` runner. `file` names the request that runs.
fn parse_jsonl(line: &str, file: Option<&str>) -> Result<Parsed, String> {
    let v: Value = serde_json::from_str(line).map_err(|_| "the runner wrote a line that is not JSON".to_string())?;
    if file.is_none() || v.get("file").and_then(Value::as_str) != file {
        return Ok(Parsed::Other);
    }
    if let Some(err) = v.get("error") {
        let message = format!("engine error: {}", err.as_str().unwrap_or("?"));
        return Ok(Parsed::Terminal(Err(failure(message, v.get("kind").and_then(Value::as_str)))));
    }
    Ok(Parsed::Terminal(Ok(Output { text: text_of(&v), segments: segments(&v), words: words(&v), ..Output::default() })))
}

/// The request line for a `jsonl` runner. `offset` and `len` give the byte
/// range of the audio in the WAV file.
fn jsonl_request(file: &str, offset: u64, len: u64, language: Option<String>, prompt: Option<String>) -> Value {
    json!({"file": file, "offset": offset, "len": len, "language": language, "prompt": prompt, "stream": false})
}

/// The request that the child works on now.
struct Current {
    job: u64,
    /// The file path of the request.
    tag: String,
    cancelled: bool,
}

struct Task {
    cfg: Engine,
    stdin: ChildStdin,
    current: Option<Current>,
}

impl Task {
    async fn send(&mut self, value: &Value) -> std::io::Result<()> {
        let mut line = value.to_string();
        line.push('\n');
        self.stdin.write_all(line.as_bytes()).await
    }

    fn takes(&self, field: &str) -> bool {
        self.cfg.fields.iter().any(|f| f == field)
    }

    /// Sends one request to the child. Only the fields in `fields` go to the engine.
    async fn start(&mut self, run: Run) -> std::io::Result<()> {
        let language = run.language.filter(|_| self.takes("language"));
        let prompt = run.prompt.filter(|p| !p.is_empty() && self.takes("prompt"));
        let tag = run.wav.to_string_lossy().to_string();
        self.send(&jsonl_request(&tag, run.data_offset, run.data_len, language, prompt)).await?;
        self.current = Some(Current { job: run.job, tag, cancelled: false });
        Ok(())
    }

    /// Marks the request that runs as cancelled. A `jsonl` runner has no
    /// cancel: the task waits for its answer and then drops it.
    fn cancel(&mut self) {
        if let Some(current) = self.current.as_mut() {
            current.cancelled = true;
        }
    }

    fn parse(&self, line: &str) -> Result<Parsed, String> {
        parse_jsonl(line, self.current.as_ref().map(|c| c.tag.as_str()))
    }
}

/// Waits for the first line of the child and checks it.
async fn wait_ready(cfg: &Engine, lines: &mut Lines<BufReader<ChildStdout>>) -> Result<(), String> {
    let wait = Duration::from_secs(cfg.ready_timeout_s);
    let line = match tokio::time::timeout(wait, lines.next_line()).await {
        Err(_) => return Err(format!("not ready after {} s", wait.as_secs())),
        Ok(Ok(Some(line))) => line,
        Ok(_) => return Err("the child closed stdout before it was ready".into()),
    };
    let v: Value = serde_json::from_str(&line).map_err(|_| "the first line is not JSON".to_string())?;
    if v["ready"] != true {
        return Err(format!("runner load error: {}", v["error"].as_str().unwrap_or("?")));
    }
    Ok(())
}

/// Supervises one child until it exits. `emit` sends the events to the scheduler.
pub async fn supervise(cfg: Engine, mut child: Child, mut rx: UnboundedReceiver<Cmd>, emit: impl Fn(Event)) {
    let pid = child.id().unwrap_or(0);
    let started = Instant::now();
    let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        emit(Event::Exited { reason: "the child has no pipes".into() });
        return;
    };
    let mut lines = BufReader::new(stdout).lines();
    let mut task = Task { cfg, stdin, current: None };

    let mut reason = match wait_ready(&task.cfg, &mut lines).await {
        Ok(()) => {
            emit(Event::Ready { load_ms: started.elapsed().as_millis() as u64 });
            String::new()
        }
        Err(why) => why,
    };

    while reason.is_empty() {
        tokio::select! {
            cmd = rx.recv() => {
                let sent = match cmd {
                    None | Some(Cmd::Stop) => break,
                    Some(Cmd::Run(run)) => task.start(run).await,
                    Some(Cmd::Cancel) => {
                        task.cancel();
                        Ok(())
                    }
                };
                if let Err(e) = sent {
                    reason = format!("write to the child failed: {e}");
                }
            }
            line = lines.next_line() => {
                let Ok(Some(line)) = line else {
                    reason = "the child closed stdout".into();
                    break;
                };
                match task.parse(&line) {
                    Ok(Parsed::Terminal(result)) => {
                        if let Some(current) = task.current.take() {
                            emit(Event::Done { job: current.job, result });
                        }
                    }
                    Ok(Parsed::Other) => {}
                    Err(why) => reason = why,
                }
            }
        }
    }

    // Stop: close stdin and wait for the exit.
    let Task { stdin, current, .. } = task;
    drop(stdin);
    let status = match tokio::time::timeout(EXIT_GRACE, child.wait()).await {
        Ok(status) => status,
        Err(_) => {
            kill_group(pid, libc::SIGKILL);
            child.wait().await
        }
    };
    // The child is gone. Stop the processes that it left in its group.
    kill_group(pid, libc::SIGKILL);
    guard::remove(pid);
    if let Some(current) = current {
        let why = if reason.is_empty() { "the engine stopped".to_string() } else { reason.clone() };
        emit(Event::Done { job: current.job, result: Err(Fail::Error(why)) });
    }
    if reason.is_empty() {
        reason = match status {
            Ok(s) => format!("stopped ({s})"),
            Err(e) => format!("stopped ({e})"),
        };
    }
    emit(Event::Exited { reason });
}

/// A 44-byte header for 16 kHz mono 16-bit PCM of `len` bytes.
pub fn wav_header(len: u32) -> [u8; 44] {
    let mut h = [0u8; 44];
    h[0..4].copy_from_slice(b"RIFF");
    h[4..8].copy_from_slice(&(36 + len).to_le_bytes());
    h[8..16].copy_from_slice(b"WAVEfmt ");
    h[16..20].copy_from_slice(&16u32.to_le_bytes());
    h[20..22].copy_from_slice(&1u16.to_le_bytes());
    h[22..24].copy_from_slice(&1u16.to_le_bytes());
    h[24..28].copy_from_slice(&16000u32.to_le_bytes());
    h[28..32].copy_from_slice(&32000u32.to_le_bytes());
    h[32..34].copy_from_slice(&2u16.to_le_bytes());
    h[34..36].copy_from_slice(&16u16.to_le_bytes());
    h[36..40].copy_from_slice(b"data");
    h[40..44].copy_from_slice(&len.to_le_bytes());
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_jsonl_answer_gives_text_and_segments() {
        let line = r#"{"file":"/t/a.wav","text":"Hello.","segments":[{"start":0.0,"end":2.5,"text":"Hello."}],"engine_ms":80}"#;
        let seg = Segment { start: 0.0, end: 2.5, text: "Hello.".into() };
        let expect = Output { text: "Hello.".into(), segments: vec![seg], language: None, words: vec![] };
        assert_eq!(parse_jsonl(line, Some("/t/a.wav")), Ok(Parsed::Terminal(Ok(expect))));
        assert_eq!(parse_jsonl(line, Some("/t/b.wav")), Ok(Parsed::Other));
    }

    #[test]
    fn the_jsonl_error_line_ends_the_request() {
        let line = r#"{"file":"/t/a.wav","error":"bad audio"}"#;
        let expect = Fail::Error("engine error: bad audio".into());
        assert_eq!(parse_jsonl(line, Some("/t/a.wav")), Ok(Parsed::Terminal(Err(expect))));
    }

    #[test]
    fn the_jsonl_request_has_offset_and_len() {
        let v = jsonl_request("/t/a.wav", 44, 640000, Some("pt".into()), None);
        assert_eq!(v["file"], "/t/a.wav");
        assert_eq!(v["offset"], 44);
        assert_eq!(v["len"], 640000);
        assert_eq!(v["language"], "pt");
        assert!(v["prompt"].is_null());
    }

    #[test]
    fn the_jsonl_answer_gives_words() {
        let line = r#"{"file":"/t/a.wav","text":"Oi tudo","words":[{"text":"Oi","start":0.1,"end":0.4},{"text":"tudo","start":0.5,"end":0.9},{"text":"bad"}]}"#;
        let Ok(Parsed::Terminal(Ok(out))) = parse_jsonl(line, Some("/t/a.wav")) else { panic!("no answer") };
        assert_eq!(out.words, [Word { text: "Oi".into(), start: 0.1, end: 0.4 }, Word { text: "tudo".into(), start: 0.5, end: 0.9 }]);
        // No `words` key: no words.
        let Ok(Parsed::Terminal(Ok(out))) = parse_jsonl(r#"{"file":"/t/a.wav","text":"x"}"#, Some("/t/a.wav")) else { panic!("no answer") };
        assert!(out.words.is_empty());
    }

    #[test]
    fn a_device_error_or_a_metal_oom_is_broken() {
        let device = r#"{"file":"/t/a.wav","error":"gpu lost","kind":"device"}"#;
        assert_eq!(parse_jsonl(device, Some("/t/a.wav")), Ok(Parsed::Terminal(Err(Fail::Broken("engine error: gpu lost".into())))));
        let other = r#"{"file":"/t/a.wav","error":"gpu lost","kind":"input"}"#;
        assert_eq!(parse_jsonl(other, Some("/t/a.wav")), Ok(Parsed::Terminal(Err(Fail::Error("engine error: gpu lost".into())))));
        let oom = r#"{"file":"/t/a.wav","error":"Metal: kIOGPUCommandBufferCallbackErrorOutOfMemory"}"#;
        assert!(matches!(parse_jsonl(oom, Some("/t/a.wav")), Ok(Parsed::Terminal(Err(Fail::Broken(_))))));
    }

    #[test]
    fn the_wav_header_is_44_bytes_and_names_the_length() {
        let h = wav_header(64000);
        assert_eq!(&h[0..4], b"RIFF");
        assert_eq!(u32::from_le_bytes([h[4], h[5], h[6], h[7]]), 64036);
        assert_eq!(u32::from_le_bytes([h[40], h[41], h[42], h[43]]), 64000);
        assert_eq!(u32::from_le_bytes([h[24], h[25], h[26], h[27]]), 16000);
    }
}
