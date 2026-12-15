# speech-swap

speech-swap is a small hub for local speech engines.
It puts different engines behind one OpenAI-style API.
It queues requests, loads and stops engines by available memory, and makes each client request look the same to each engine.

The idea comes from [llama-swap](https://github.com/mostlygeek/llama-swap), which does this for LLM servers.
speech-swap is a separate program. It does not share code with llama-swap.
The design is in [docs/DESIGN.md](docs/DESIGN.md).

## Status

**Version 0.1.0. The hub is in service on an 8 GB M1 MacBook Air since 2026-11-25.**
It runs there as a launchd job, with HTTP on port 80 and two Wyoming STT ports. The template for the job is in `contrib/launchd/`.
The hub serves speech-to-text (STT) only. Word times come from the STT engine. The forced aligner was removed on 2026-12-14. The hub has no text-to-speech (TTS).

Implemented:

- Routes: `POST /v1/audio/transcriptions`, `GET /v1/models`, `GET /health`, `GET /running`, `GET /metrics` (Prometheus text).
- Bearer keys from the config. Each key has a priority class: 0 voice, 1 interactive, 2 batch. `open = true` turns authentication off for tests.
- Input normalization, so clients need no change:
  - Any audio format (WAV, OGG/Opus, MP3, M4A, FLAC, WebM) goes through an ffmpeg child process and becomes 16 kHz mono.
  - The language can be an ISO code, a BCP-47 tag (`pt-BR`) or a full name (`English`). No language means `auto`.
  - Each engine gets only the fields that it takes (`fields` in the config). A documented OpenAI field never gives a 400.
  - An unknown model gives 404 with the list of model ids. An upload above the limit gives 413.
  - `response_format`: `json`, `text`, `verbose_json`, `srt`, `vtt`. `stream=true` gives one SSE delta and one done event.
- Two engine adapters. Each engine is a child process in its own process group.
  - `speech-worker`: speech.cpp `speech worker` (JSON Lines protocol 4). Tested with Qwen3-ASR-1.7B Q8_0.
  - `jsonl`: one JSON line for each request and each answer (`file`, `offset`, `len`, `language`). The answer has `text` and can have `segments` and `words`. `kind:"device"` in an error answer means the device is broken: the hub stops the engine and starts it again at the next request. Runners: Cohere Transcribe 2.0 Full and Nano on GGUF (`runners/transcribe-cpp`) and Cohere Transcribe 2.0 Nano on Core ML (`runners/cohere-coreml-runner`).
- Long audio and word times. Plain audio longer than `batch_if_audio_longer_s` goes to the engine in windows. The hub cuts the audio at the quietest 200 ms (20 ms RMS frames, inside 30 to 35 s of the window). At most 2 windows of one request are in the scheduler at one time. The hub adds the window starts and returns the text, `segments[]`, `words[]` (when the engine gives them), SRT or VTT. The header `x-speech-swap-windows` gives the number of windows.
- A Wyoming STT server (Home Assistant). Each `[[wyoming]]` port serves one model with class 0. It answers `describe` with `info`, accepts `pt` and `pt-BR`, and resamples audio that is not 16 kHz mono 16-bit with ffmpeg.
- A scheduler. One task owns all state. It has a queue for each model, ordered by (class, arrival). A batch job that waits long moves up one class (the windows of one request do not age). Each engine runs one request at a time. A full queue gives 503 with `Retry-After`. A job leaves the queue when its client disconnects. A job that runs longer than `run_timeout_s` of its class is cancelled (504); an engine that does not stop in 5 s is stopped.
- Preemption: a voice or interactive job cancels a running batch job on the same engine. The batch job goes back to the front of its class and starts again from the beginning.
- A memory planner (a pure function with unit tests) and a live gate. The gate reads `host_statistics64` (available = max(free + inactive + purgeable, free + speculative + purgeable + file-backed)), `kern.memorystatus_vm_pressure_level` and the `phys_footprint` of each child (`proc_pid_rusage`). Idle engines stop after `ttl_s`. A `persistent` engine loads at hub start. When a load must wait, the hub logs the reason one time.
- A guard process. The hub starts itself once with `--guard` and holds a pipe to it. The hub lists the process group of each engine in the pipe. If the hub dies, also from `kill -9`, the kernel closes the pipe and the guard stops all engines (SIGTERM, then SIGKILL after 3 s).

Not built yet:

- Admin routes, a log route and `GET /v1/models/{id}`.
- The fallback to another model (`fallback`, `allow_fallback`) passed a test on a local hub (2026-12-15). On the M1 no key has `allow_fallback`, so no live client uses it.

## Requirements

- A Mac with Apple Silicon and macOS. The memory gate reads macOS counters.
- Rust and Cargo, to build the hub.
- `ffmpeg`, for audio normalization. Set its path in `[server] ffmpeg`.
- The engines that you list in the config. The hub does not include them. The example uses the Cohere runner (`runners/transcribe-cpp`) and the Cohere Core ML runner (`runners/cohere-coreml-runner`).

## Build

Rust 1.100 builds it. Older versions are not tested.
The release profile optimizes for size.

```sh
cargo build --release
cargo test --release
```

The binary is `target/release/speech-swap` (about 870 KB). It links only system libraries.
To build for another Mac, use `--target aarch64-apple-darwin` and copy the binary.

## Run

```sh
export SSW_KEY_VOICE=... SSW_KEY_APP=... SSW_KEY_BATCH=...   # one long random value for each key
./speech-swap examples/m1.toml
```

Each `[[keys]]` entry names an environment variable (`key_env`) or holds the key (`key`). Prefer `key_env`.
The temporary folder (`tmp_dir`) has mode 0700. The hub removes old `ssw-*` files in it at start and at stop.
SIGTERM or SIGINT stops the engines and then the hub.
If the hub dies from SIGKILL, the guard process stops its engines within about 3 s.
To run the hub as a launchd job, copy and change the template in `contrib/launchd/`.
`examples/m1.toml` and the launchd template are examples: the config uses the test port 8780 and the Wyoming ports 10300 and 10301. Set your own ports for a deployment.

Test it:

```sh
curl -H "Authorization: Bearer $SSW_KEY_APP" \
  -F file=@clip.ogg -F model=cohere-transcribe-2.0 -F language=pt \
  http://127.0.0.1:8780/v1/audio/transcriptions

HUB=http://127.0.0.1:8780 KEY=$SSW_KEY_APP PT_WAV=pt.wav EN_WAV=en.wav tests/e2e/contract.sh
```

`tests/e2e/load.py` runs the mixed-load test and the preemption test. `tests/e2e/long_audio.py` builds a public 8-minute file with `say`, checks windows, WER, word times and SRT, sends short clips during the long job, and tests the device-error restart with a second hub. The other scripts in `tests/e2e/` are `contract.sh`, `contract_m2.sh` (word times and subtitles), `disconnect.sh`, `killtest.sh`, `priority.py` and `wyoming_client.py`.

## Routes

| Route | Key | What it does |
|---|---|---|
| `POST /v1/audio/transcriptions` | yes | OpenAI-style transcription (multipart). |
| `GET /v1/models` | yes | The model ids. |
| `GET /running` | yes | The engines and jobs now in the scheduler. |
| `GET /metrics` | yes | Prometheus text. |
| `GET /health` | no | The state of each engine. It gives 503 if the scheduler does not answer. |

Any other route gives 404.

## Priority classes

Each key has a class. A lower number goes first.

| Class | Name | Typical use |
|---|---|---|
| 0 | voice | Voice commands (the Wyoming ports use it). |
| 1 | interactive | An app that waits for an answer. |
| 2 | batch | Long files and subtitles. |

- A client can lower its class with `X-Priority: batch` or `X-Priority: interactive`. It cannot raise it.
- Audio longer than `batch_if_audio_longer_s` is batch. 
- A class 0 or 1 job cancels a running batch job on the same engine, if `preempt = true`. The batch job starts again from the beginning. A `jsonl` runner has no cancel, so a running window ends first (the cancel has effect only on `speech-worker`). The waiting windows of the batch job go behind the short job.

## Known limits

- Each engine runs one request at a time. Other requests for it wait in the queue.
- Priority is strict. While interactive requests keep arriving, batch requests wait until they age (`aging_after_s`, 120 s in the example). Measured: two batch requests did not start in 55 s during a continuous interactive stream.
- The guard process protects against a hub that dies. It has no protection if the guard itself dies.
- The fallback to another model is not used by a live client. It passed a test on a local hub only.
- Cohere Transcribe 2.0 Full follows the language hint (or the language it detects) and drops sentences in the other language. Example (2026-12-14, mixed PT+EN clip): Full with `language=pt` 18.8 % WER (42 deleted words), Nano 7.9 %. On one-language audio Full is as good as Nano or better. All clients stay on Full by decision of the owner.
- The hub has no TLS, no rate limit for each key and no disk limit for `tmp_dir`. The Wyoming ports have no authentication.
- The hub does not install its launchd job. Copy and change the template in `contrib/launchd/`.

## Config

See [examples/m1.toml](examples/m1.toml). The file is TOML. An unknown key is an error.

| Section | What it sets |
|---|---|
| `[server]` | `listen`, `max_upload_mb`, `tmp_dir`, `ffmpeg` (path), `ffmpeg_timeout_s`, `default_model`, `open` |
| `[[keys]]` | `name`, `key_env` or `key`, `class` (0, 1, 2), `allow_fallback` |
| `[scheduler]` | `class_timeout_s`, `class_max_queue`, `run_timeout_s` (the longest run of one job for each class, 0 = none), `batch_if_audio_longer_s`, `aging_after_s`, `preempt` |
| `[memory]` | `engine_budget_mb`, `headroom_mb`, `min_resident_s`, `evict_on_pressure`, `refuse_loads_on` |
| `[languages]` | `extra`: more language names |
| `[chunking]` | `window_min_s`, `window_max_s`, `cut_window_ms`, `frame_ms` (the window cutter for long audio) |
| `[[engines]]` | `id`, `aliases`, `adapter`, `cmd`, `env`, `cwd`, `cost_mb`, `evict_cost`, `ttl_s`, `persistent`, `fields`, `languages`, `fallback` |
| `[[wyoming]]` | `listen`, `model`, `languages`: one Wyoming port for each model |

Rules:

- A client can lower its class with the header `X-Priority: batch`. It cannot raise it. Audio longer than `batch_if_audio_longer_s` is always batch.
- A batch job that waits longer than `aging_after_s` moves up to class 1.
- The planner uses `max(cost_mb, highest footprint seen)` for each engine. The sum of the costs of the resident engines stays at or below `engine_budget_mb`.
- The hub never stops a `persistent` engine to make room.
- At memory pressure level 2 (warning), the hub stops idle engines that are not persistent. At level 4 (critical), it does not load engines.

## Measured on the M1 (2026-12-15, Core ML Nano replaces Parakeet)

Cohere Transcribe 2.0 Nano on Core ML (`cohere-transcribe-2.0-nano-coreml`) replaces Parakeet TDT 0.6B v3 on the M1. It is the engine of Wyoming :10311 and the fallback of Cohere Full.
Bench: stt-lab on the M1, 138 Portuguese HA clips and 12 noise clips (`neg`), 1 cold run, 1 warm-up run and 3 timed runs.

| Engine | WER [S,D,I] | Names | Neg | Engine ms median/p90 | Wall s median/p90 | Warm load | Peak |
|---|---|---|---|---|---|---|---|
| Core ML Nano, profile M5 (live) | 16.20 % [75,12,41] | 3/7 | 3/12 | 36/75 | 0.04/0.08 | 0.59 s | 140 MiB phys_footprint, 288 MB RSS |
| Core ML Nano, profile A14 | 16.20 % [75,12,41] | 3/7 | 3/12 | 36/75 | 0.04/0.07 | 0.54 s | 209 MiB (the run had the first compile), 274 MB RSS |
| Parakeet (same day) | 21.27 % [90,33,45] | 3/7 | 3/12 | 63/97 | 0.06/0.10 | 0.16-0.28 s | 145 MB RSS |

- The texts of M5 and A14 are equal on all 414 timed requests. GGUF Nano gave 16.71 % on 2026-12-14.
- **ptsyn** (6 clips, 1847 words, hub windows 30-35 s): Core ML Nano 7.53 % [71,55,13] (en 8.19 %, pt 6.89 %). GGUF Nano 7.74 % [72,59,12] (en 8.75 %, pt 6.78 %).
- **Through the live hub** (HTTP, 138 HA clips, language `pt`): Core ML Nano 16.33 % [76,12,41], wall median 0.08 s, p90 0.12 s. Cohere Full 13.67 %, the same as before the swap.
- **Home Assistant end to end** (HA STT API, 138 clips): 138 of 138 texts equal to the bench. WER 16.20 %. Wall median 0.115 s, p90 0.171 s. Parakeet through HA on 2026-11-25: median 0.119 s, p90 0.169 s.
- **Load.** A 491 s job on Full (HTTP 200, 35.9 s, 16 windows) ran while :10311 clips came every 2 s. All 15 clips had the correct text. Hub run 78-562 ms, wait 0 ms.
- **First start.** A start from a new model folder compiles for the Neural Engine: 58-62 s, one time. Later loads take 0.54-0.7 s, plus a warm-up of about 4.4 s.
- **Warm-up.** The encoder has 3 input lengths (up to 5, 15 and 35 s). Without a warm-up, the first 5.2 s clip took 3961 ms. The runner now warms up the 3 lengths before its ready line. The hub loads persistent engines at start. After a restart the engine was ready in 5.1 s, and the first 5.2 s clip ran in 322 ms.
- **Memory gate fix.** On 2026-12-15 (about 09:33-09:38) Cohere Full could not load after a restart. The gate saw 2875 MB available, below the cost 2600 MB plus the headroom 400 MB. The file cache held 5.2 GB. The gate now also counts file-backed pages (see "Implemented").

## Measured on the M1 (2026-11-25, old setup: Qwen3-ASR and an aligner; kept as history)

Host: M1 MacBook Air, 8 GB, macOS 26.5.1. The hub listened on port 8780.
Engines: Qwen3-ASR-1.7B Q8_0 (`speech worker`, speech.cpp 0.11.2) and Parakeet TDT 0.6B v3 (FluidAudio 0.18.4).

- **WER through the hub.** 138 Portuguese Home Assistant clips, language `pt`. Qwen 0.1684. Parakeet 0.2127. Both match the direct runs. Qwen: 138 of 138 texts equal. Parakeet: 137 of 138 equal. The same HA numbers hold with the number and date normalization of 2026-12-14 (Cohere Full 0.1367, Nano 0.1671).
- **Request time through the hub.** Qwen median 0.50 s, p90 0.90 s. Parakeet median 0.10 s, p90 0.13 s.
- **Mixed load, 5 minutes.** A 300 s file runs on Qwen (6 jobs, 51 to 56 s each, 764 words each). A clip of 2 to 8 s goes to Parakeet every 10 s (30 clips). Clip time: p50 0.17 s, p90 0.49 s, max 0.63 s. No error.
- **Preemption.** A short interactive clip arrived 15 s into a 300 s batch job on Qwen. It got its answer in 0.57 s. The batch job started again and finished with the full text (764 words), 71.8 s in total.
- **Hub memory** (`footprint`, phys_footprint). 1.2 MB at start with no engine. 1.8 MB with both engines loaded. 4.4 MB at the peak during the load (a 9.6 MB upload). 2.1 MB after the load. Swap did not change (168 MB before and after). The hub writes the upload with synchronous writes, not `tokio::fs`. The M0 test with 20 parallel uploads (12 MB idle afterwards) was not repeated.
- **Memory planner, live.** With a budget of 2600 MB, Qwen (2500 MB) and Parakeet (300 MB) never ran together. A request for the other model stopped the idle one first. The swap took 5.5 s and 7.1 s, including the 5 s minimum resident time.

## Measured on the M1 for M2 (2026-11-25, old setup with aligner and pipeline; kept as history)

Same host. The hub had 3 engines: the Qwen worker, the Parakeet runner and the aligner child.

- **Alignment equal to the direct aligner.** Three cases (2 HA clips, 25 s of a long file), `/align` and `/v1/audio/alignments`: same words, 0.0 ms difference. The direct aligner ran after the hub, in sequence.
- **Pipeline `qwen3-asr+align`.** A file of 180 s: 7 windows, 403 words, 38 s, 1 swap (2 when the aligner was resident). A file of 300 s: 764 words in 61.6 s. WER on a 164 s Portuguese file and a 134 s English file with an exact reference: 0.0533 and 0.0774 with windows, 0.0533 and 0.0943 for the whole file. `vm.swapusage` did not change.
- **Wyoming.** 20 HA clips on each port: all texts equal to the texts of the HTTP test. Parakeet p50 0.072 s, p90 0.322 s. Qwen p50 0.466 s, p90 0.927 s.
- **Priority.** Parakeet clips every 10 s during a 300 s pipeline: 7 clips, p50 0.139 s, max 0.146 s. A class-1 Qwen request during the align phase waits for the end of that phase (10 to 14 s).
- **`kill -9` of the hub.** No engine process left after 0.6 s. The next start removes the temporary files.
- **Hub memory.** 1.2 MB idle, 9.6 MiB at the peak of a pipeline request, 5.2 MB after. The binary has 1,006,192 bytes.

For windowed audio, the headers `x-speech-swap-wait-ms` and `x-speech-swap-run-ms` are sums over the window jobs.

The M0 probe numbers (the HTTP layer alone) follow.

## The M0 probe

The probe is a minimal HTTP server. It tests the memory cost of the HTTP layer of the hub.
It uses tokio (`current_thread`), hyper 1.x and multer.

Routes:

- `GET /health`
- `GET /v1/models` (a static list)
- `POST /v1/audio/transcriptions`: streams the upload to a temporary file, deletes the file, and returns `{"text":""}`. The header `x-probe-bytes` gives the size of the file part.

Build and run:

```sh
cargo build --release
./target/release/probe 127.0.0.1:8780
curl -F model=probe -F file=@audio.wav http://127.0.0.1:8780/v1/audio/transcriptions
```

### Measurements (M0)

Measured on 2026-11-25. Host: an 8 GB M1 MacBook Air, macOS 26.5.1.
Build: rustc 1.100.0, target `aarch64-apple-darwin`, the release profile in `Cargo.toml`.
A second Mac sent the uploads through the local network with `curl --limit-rate`.
The test file was a 30,080,078 byte WAV. Each upload returned status 200 and the correct `x-probe-bytes`.
A script read the values every 0.5 s.

**Binary size:** 537,696 bytes (525 KB), stripped. It links only `libSystem` and `libiconv`.

| State | `footprint` | phys_footprint | `ps` RSS | `vmmap` dirty total | Threads |
|---|---|---|---|---|---|
| Idle, after start | 993 KB | 1009 KB | 1712 KB | 1025 KB | 1 |
| During 1 upload of 30 MB (3 MB/s, 9.6 s) | 1681 KB | 1697 KB | 2416 KB | 1713 KB | 2 |
| End of that upload | 2673 KB | 2689 KB | 3408 KB | not read | 2 |
| During 20 parallel uploads of 30 MB (2 MB/s each, 14.4 s) | 12 MB | not read | 12752 KB | not read | 11 |
| About 10 s after the 20 uploads | 12 MB | 12 MB | 12752 KB | 11.6 MB | 11 |
| Idle, about 45 s after the 20 uploads | 12,157,888 B | 12,174,272 B | 12592 KB | not read | 1 |

`/usr/bin/time -l` for the full run (idle, 1 upload, 20 parallel uploads; 108 s):

- maximum resident set size: 13,058,048 bytes
- peak memory footprint: 12,338,112 bytes
- CPU time: 0.70 s user, 2.47 s system, for 21 uploads (632 MB in total)

`ps` VSZ was about 435,300,000 KB in all states. That value is address space, not memory in use.

**Proposed gate:** idle ≤ 6 MB, load ≤ 15 MB of phys_footprint.

- Idle after start: 1.0 MB. The gate passes.
- Peak with 20 parallel uploads: 12.3 MB. The gate passes.
- Idle after the load: 12.2 MB. This is above the 6 MB idle value. The process did not give the memory back in 45 s.

**Findings:**

- No upload was held in memory. The 20 temporary files were on disk during the load, and 0 files stayed after it.
- The cost per parallel upload was about 0.55 MB (11 MB for 20 uploads). The design estimated "tens of KB".
- After the load, `vmmap` showed 48 KB allocated and 10.8 MB of free space in the malloc zone. The memory is free for the process, but the system still counts it.
- The cause of the 0.55 MB per upload is not verified. A possible cause is the write buffer of `tokio::fs::File`.
- Asynchronous file writes use extra threads from the tokio blocking pool (11 threads at the peak). The threads stopped after the load.

**Port 80 without root:** a process of a normal user (uid 501) can bind `0.0.0.0:80` on macOS 26.5.1.
The probe answered `GET /health` with status 200 from a second host.
The test used a process from an SSH shell. A launchd job was not tested.

## License

MIT. See [LICENSE](LICENSE).
