# cohere-coreml-runner

Runs Cohere Transcribe 2 Nano on Core ML (Neural Engine), with word times.
It speaks the hub `jsonl` protocol (see `src/engine.rs`) and the `proc` protocol of `stt-lab.py`.

## Source

- Model and runtime: Whisper Notes, [WhisperNotesHQ/cohere-transcribe-2-nano-coreml](https://github.com/WhisperNotesHQ/cohere-transcribe-2-nano-coreml), Apache 2.0.
- `Sources/cohere-coreml-runner/vendor/` is `benchmarks/apple-silicon/runtime/` at commit `ffb39307cbe1f79885002b221448edf13f4167a8`: `Runtime.swift` and `Sources/*.swift`, not changed. `CLI.swift` is not copied; `main.swift` replaces it.
- `vendor/LICENSE`, `vendor/NOTICE` and `vendor/notices/` are the upstream license and notices.
- The upstream repo is not a SwiftPM package, so the sources are copied. The runtime needs Swift 5 language mode.

## Build

1. Build the runner (macOS 15 minimum is set in `Package.swift`):

   ```sh
   swift build -c release   # .build/release/cohere-coreml-runner
   ```

2. Download the weights ZIP (pinned revision, 518,807,947 bytes, SHA-256 `978146f4…ad60cd`):

   ```sh
   curl -L -o cohere-transcribe-2-nano-coreml.zip \
     https://huggingface.co/whispernotes/cohere-transcribe-2-nano-coreml/resolve/212777cb7025541cf20a715c95cfd022e6ad11d1/cohere-transcribe-2-nano-coreml.zip
   ```

3. Make the model directory with the upstream `prepare.py` (same commit). It checks every hash and compiles the Core ML models:

   ```sh
   python3 -ISB <upstream>/benchmarks/apple-silicon/runtime/prepare.py build ROOT --profile M5 \
     --weights cohere-transcribe-2-nano-coreml.zip
   ```

   `--profile` is `M5` or `A14`. Each profile has its own decoder graph. Use the profile that the bench chose for the machine.

## Run

```sh
cohere-coreml-runner --root ROOT [--language pt]
```

- The first line is `{"ready":true,"load_ms":N}`. The first start on a machine (and the first start from a new folder) compiles for the Neural Engine: about 19 s on an M5, about 60 s on the M1. Later starts take about 0.3 s, plus the warm-up.
- Warm-up: before the ready line, the runner sends quiet noise of 4, 10 and 30 s. The encoder has 3 input lengths (up to 5, 15 and 35 s), and the first clip of each length pays a one-time setup (3.96 s for a 5.2 s clip on the M1, 2026-12-15). After the warm-up the first clip is fast.
- A request is `{"file","offset"?,"len"?,"language"?}`. Without `offset` and `len`, the runner reads the data chunk of a 16 kHz mono 16-bit WAV.
- The language is the request `language`, else `--language` (default `pt`). The runtime has no language detection; `auto` sends the model's unknown-language token.
- The runtime fixes one language per session. The runner keeps one session per language. Each new language costs one more session in memory.
- One request takes 320 to 560,000 samples (20 ms to 35 s). The hub windows are 30 to 35 s.
- The answer is `{"file","text","language","words":[{text,start,end}],"segments":[one],"engine_ms"}`.
- A runtime check error (bad input, unknown language, token limit, alignment) is `{"file","error"}`. A Core ML error adds `"kind":"device"`, and the hub restarts the engine.
