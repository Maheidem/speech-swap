# cohere-runner

A jsonl runner for Cohere Transcribe 2.0. It uses transcribe.cpp v0.6.0
(commit `fcdf11c`, repo `handy-computer/transcribe.cpp`) with the Metal backend.
It loads the model one time and answers one request line at a time.

## Build

Needs cmake 3.20 or newer and Xcode command line tools. The build downloads
transcribe.cpp (tag `v0.6.0`) and nlohmann/json 3.11.3 with FetchContent.

```
cd runners/transcribe-cpp
cmake -S . -B build -DCMAKE_BUILD_TYPE=Release
cmake --build build -j
```

The binary is `build/cohere-runner`. The Metal shaders are inside the binary.

The build sets `CMAKE_OSX_DEPLOYMENT_TARGET` to 14.0 (see `CMakeLists.txt`).
The binary then runs on the M1 (macOS 26.5), also when the build Mac has a newer macOS.
Without this setting, the binary targets the macOS of the build Mac and can refuse to start on an older Mac.

## Model files

Put the GGUF files in `~/stt-lab/models/cohere/`.

| Model | HF repo | File | Size |
|---|---|---|---|
| Full | `handy-computer/cohere-transcribe-2.0-gguf` | `cohere-transcribe-2.0-Q8_0.gguf` | 2.35 GB |
| Nano | `handy-computer/cohere-transcribe-2.0-nano-gguf` | `cohere-transcribe-2.0-nano-Q8_0.gguf` | 528 MB |

## Run

```
cohere-runner <gguf> [--threads N]
```

- `--threads N`: CPU threads. Default 4.
- Protocol lines go to the real stdout. The runner moves all other stdout
  prints (library logs) to stderr.
- The runner writes only warnings and errors of the library to stderr (commit `b109a69`).
  Older builds also wrote info and debug lines ("sched buffer") for each run.
  The M1 still runs an older build (not deployed on 2026-12-14), so its hub log still has those lines.

## Protocol

One JSON object for each line.

Start line (stdout):

- `{"ready":true,"load_ms":3309}` when the model is loaded.
- `{"error":"load: ..."}` and exit code 1 when the load fails.

Request line (stdin):

```
{"file":"/path/a.wav","id":7,"language":"en","offset":112000,"len":112000}
```

- `file`: WAV path. Must be 16 kHz, mono, int16.
- `offset`, `len`: optional. Bytes inside the WAV data chunk. Default is the whole chunk.
  The runner rounds `len` down to an even number.
- `language`: optional. `null`, absent or `"auto"` means auto detect.
- `id`: optional. The runner copies it to the answer.

Answer line (stdout):

```
{"file":"/path/a.wav","id":7,"text":"...","words":[{"text":"The","start":0.0,"end":0.09}],
 "segments":[{"start":0.0,"end":3.5,"text":"..."}],"engine_ms":83.5}
```

- Times are in seconds, from the start of the slice.
- The style is VERBATIM (the Nano model drops repeats in other styles).
- Status `OUTPUT_TRUNCATED` or `OUTPUT_REPETITION` still gives the text.
  The answer then holds `"status":"..."`.
- Error answer: `{"file":"...","error":"..."}`.
- Device error (status OOM or BACKEND): `{"file":"...","error":"...","kind":"device"}`.
- A line that is not JSON or has no `file` gives `{"error":"bad request line"}`.

## Limits

- The Cohere model has a hard input length limit. A clip that is too long gives
  the error `INPUT_TOO_LONG`. The hub must cut long audio into slices.
- The runner has no cancel. A `GGML_ABORT` inside the library ends the process.
