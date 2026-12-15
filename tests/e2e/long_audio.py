"""Long audio, short clips during it, and a device error (needs macOS `say` and ffmpeg).

Part 1: the script builds a public test file of at least 8 minutes. The speech comes from
`say` (English, then Portuguese) with silences between the sentences. No private audio.
The file goes to the hub as one batch request. The script checks:
  - status 200 and the header x-speech-swap-windows (about duration / 32);
  - the word error rate against the known script;
  - word times: not going back and inside [0, duration];
  - verbose_json with words, and srt with cue times.
While the long job runs, a voice clip (class 0) goes to Cohere Nano on Core ML and to Cohere Nano GGUF.
Each must answer within about one window time.

Part 2: the script starts a second hub with a fake runner. The runner answers
`kind:"device"` one time and then works. The first request must give 500 `engine_error`.
The engine must stop. The next request must load it again (loads == 2) and give 200.

  python3 long_audio.py --hub http://127.0.0.1:8780 --key-batch KB --key-voice KV \
      [--model cohere-transcribe-2.0] [--clip-models cohere-transcribe-2.0-nano-coreml,cohere-transcribe-2.0-nano] \
      [--binary target/release/speech-swap] [--keep-wav out.wav] [--skip-device]
"""
import argparse
import json
import os
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
import wave

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))  # PYTHONSAFEPATH=1 drops the script folder
import lib

EN = [
    "The morning train leaves the station at seven and arrives in the city before nine.",
    "A small group of engineers tested the new bridge with ten heavy trucks.",
    "She opened the window and listened to the rain on the quiet street.",
    "Please check the water level in the tank before you start the pump.",
    "The library closes early on Friday, so return the books by noon.",
    "Our team will meet tomorrow to review the plan for the next release.",
    "He packed a map, a flashlight and some bread for the long walk through the forest.",
    "The doctor explained how the medicine works and when to take it.",
    "A strong wind moved the boats away from the harbor during the night.",
    "The children painted the fence green and blue on a warm Saturday afternoon.",
    "We learned that the old clock in the square was built over two hundred years ago.",
    "Turn left at the market, then follow the river until you see the red house.",
    "The farmer sold fresh apples, honey and cheese at the village fair.",
    "Every student must bring a pencil, a notebook and a calculator to the exam.",
    "The pilot told the passengers that the flight would take about four hours.",
    "After dinner they played cards and talked about their trip to the mountains.",
    "The new software reads the sensor data and sends a short report each hour.",
    "A careful cook tastes the soup before adding more salt or pepper.",
    "The museum shows tools, letters and photographs from the early days of the town.",
    "Remember to lock the door and turn off the lights when you leave the office.",
]
PT = [
    "O trem da manhã sai da estação às sete e chega à cidade antes das nove.",
    "Um pequeno grupo de engenheiros testou a nova ponte com dez caminhões pesados.",
    "Ela abriu a janela e ficou ouvindo a chuva na rua tranquila.",
    "Por favor, confira o nível de água do tanque antes de ligar a bomba.",
    "A biblioteca fecha mais cedo na sexta, então devolva os livros até o meio dia.",
    "Nossa equipe vai se reunir amanhã para revisar o plano da próxima versão.",
    "Ele levou um mapa, uma lanterna e um pouco de pão para a longa caminhada na floresta.",
    "O médico explicou como o remédio funciona e quando tomar.",
    "Um vento forte levou os barcos para longe do porto durante a noite.",
    "As crianças pintaram a cerca de verde e azul em uma tarde quente de sábado.",
    "Descobrimos que o relógio antigo da praça foi construído há mais de duzentos anos.",
    "Vire à esquerda no mercado e siga o rio até ver a casa vermelha.",
    "O fazendeiro vendeu maçãs frescas, mel e queijo na feira da vila.",
    "Todo aluno deve trazer lápis, caderno e calculadora para a prova.",
    "O piloto avisou aos passageiros que o voo duraria cerca de quatro horas.",
    "Depois do jantar eles jogaram cartas e conversaram sobre a viagem para as montanhas.",
    "O novo programa lê os dados do sensor e envia um relatório curto a cada hora.",
    "Um cozinheiro cuidadoso prova a sopa antes de pôr mais sal ou pimenta.",
    "O museu mostra ferramentas, cartas e fotografias dos primeiros dias da cidade.",
    "Lembre de trancar a porta e apagar as luzes quando sair do escritório.",
]
VOICES = {"en": "Samantha", "pt": "Luciana"}
RATE = 16000


def run(cmd):
    subprocess.run(cmd, check=True, capture_output=True)


def speech_block(work, name, lang, sentences, pause_ms=1000):
    """One `say` call for a block of sentences with silences. Returns the path of a 16 kHz mono WAV."""
    text = f" [[slnc {pause_ms}]] ".join(sentences)
    aiff, wav = os.path.join(work, name + ".aiff"), os.path.join(work, name + ".wav")
    run(["say", "-v", VOICES[lang], "-o", aiff, text])
    run(["ffmpeg", "-nostdin", "-loglevel", "error", "-y", "-i", aiff, "-ar", str(RATE), "-ac", "1", "-c:a", "pcm_s16le", wav])
    return wav


def build_long_wav(path, work, min_seconds=490.0):
    """Builds the long WAV. Returns (duration in seconds, the known script)."""
    script, parts, total, i = [], [], 0.0, 0
    for lang, pool in (("en", EN), ("pt", PT)):
        goal = min_seconds / 2 if lang == "en" else min_seconds
        while total < goal:
            block = [pool[(i * 7 + k * 3) % len(pool)] for k in range(10)]  # a fixed, mixed order
            wav = speech_block(work, f"b{i}", lang, block)
            with wave.open(wav) as w:
                total += w.getnframes() / RATE + 2.0
            parts.append(wav)
            script += block
            i += 1
    with wave.open(path, "wb") as out:
        out.setnchannels(1)
        out.setsampwidth(2)
        out.setframerate(RATE)
        out.writeframes(b"\0\0" * RATE)  # 1 s of silence at the start
        for p in parts:
            with wave.open(p) as w:
                out.writeframes(w.readframes(w.getnframes()))
            out.writeframes(b"\0\0" * RATE * 2)
    return total + 1.0, script


def words_of(text):
    return re.findall(r"[a-z0-9]+", re.sub(r"[^\w\s]", " ", text.lower().replace("-", " ")))


def wer(ref, hyp):
    """Word error rate with the usual edit distance."""
    prev = list(range(len(hyp) + 1))
    for i, r in enumerate(ref, 1):
        cur = [i]
        for j, h in enumerate(hyp, 1):
            cur.append(min(prev[j] + 1, cur[j - 1] + 1, prev[j - 1] + (r != h)))
        prev = cur
    return prev[-1] / max(1, len(ref))


def short_clip(path, lang):
    text = {"en": "Turn on the light in the kitchen.", "pt": "Acenda a luz da cozinha."}[lang]
    aiff = path + ".aiff"
    run(["say", "-v", VOICES[lang], "-o", aiff, text])
    run(["ffmpeg", "-nostdin", "-loglevel", "error", "-y", "-i", aiff, "-ar", str(RATE), "-ac", "1", "-c:a", "pcm_s16le", path])
    os.remove(aiff)


results = []


def check(ok, label, detail=""):
    results.append(ok)
    print(("PASS " if ok else "FAIL ") + label + (f"  ({detail})" if detail else ""), flush=True)


def part_long(a, work):
    wav = os.path.join(work, "long.wav")
    t = time.time()
    duration, script = build_long_wav(wav, work)
    print(f"built {wav}: {duration:.1f} s, {len(script)} sentences, in {time.time() - t:.0f} s", flush=True)
    check(duration >= 480, "the test file has at least 8 minutes", f"{duration:.1f} s")
    clip = os.path.join(work, "clip.wav")
    short_clip(clip, "en")
    if a.keep_wav:
        shutil.copy(wav, a.keep_wav)

    # Warm up the clip engines, so that the clip times show the scheduler and not a model load.
    for m in a.clip_models:
        lib.post_audio(a.hub, a.key_voice, "/v1/audio/transcriptions", [("model", m), ("language", "en")], clip)

    # --- 1. the long request (batch) with words
    box = {}

    def long_job():
        t0 = time.time()
        box["r"] = lib.post_audio(a.hub, a.key_batch, "/v1/audio/transcriptions",
                                  [("model", a.model), ("response_format", "verbose_json"), ("timestamp_granularities[]", "word")], wav)
        box["wall"] = time.time() - t0

    th = threading.Thread(target=long_job)
    th.start()
    # The first window must run before the clips go.
    t_start = time.time()
    while time.time() - t_start < 120:
        _, _, raw = lib.request("GET", a.hub + "/running", a.key_batch, timeout=10)
        eng = {e["model"]: e for e in json.loads(raw)["engines"]}
        if eng[a.model]["job"] or not th.is_alive():
            break
        time.sleep(0.05)
    # --- 2. short voice clips during the long job (class 0, one after the other)
    lat = {m: [] for m in a.clip_models}
    during = 0
    while th.is_alive():
        for m in a.clip_models:
            alive = th.is_alive()
            t0 = time.time()
            status, hdr, body = lib.post_audio(a.hub, a.key_voice, "/v1/audio/transcriptions", [("model", m), ("language", "en")], clip)
            wall = time.time() - t0
            during += alive
            lat[m].append(wall)
            text = json.loads(body).get("text", "") if status == 200 else ""
            print(f"  clip to {m}: status {status}, {wall:.2f} s, long job running at the start: {alive}, text {text!r}", flush=True)
            check(status == 200 and "light" in text.lower(), f"clip answer from {m}", f"{wall:.2f} s")
        th.join(timeout=a.clip_every)
    th.join()
    status, hdr, body = box["r"]
    check(status == 200, "long request status 200", f"{status}, wall {box['wall']:.1f} s")
    if status != 200:
        print(body[:500])
        return
    windows = int(hdr.get("x-speech-swap-windows", 0))
    check(windows > 1 and duration / 36 <= windows <= duration / 20, "x-speech-swap-windows is about duration / 32",
          f"{windows} windows, duration/32 = {duration / 32:.1f}")
    print(f"  headers: wait_ms {hdr.get('x-speech-swap-wait-ms')} run_ms {hdr.get('x-speech-swap-run-ms')} "
          f"preempted {hdr.get('x-speech-swap-preempted')} model {hdr.get('x-speech-swap-model')}")
    window_s = float(hdr.get("x-speech-swap-run-ms", 0)) / 1000 / max(1, windows)
    limit = max(5.0, 2 * window_s + 3)
    for m, v in lat.items():
        check(bool(v) and max(v) <= limit, f"clips to {m} answer within about one window time",
              f"n={len(v)} p50 {lib.percentile(v, .5) or 0:.2f} s max {max(v or [0]):.2f} s, limit {limit:.1f} s, window run {window_s:.1f} s")
    check(during >= 2 * len(a.clip_models) - 1, "clips ran while the long job ran", f"{during} clips started during the job")

    v = json.loads(body)
    rate = wer(words_of(" ".join(script)), words_of(v["text"]))
    check(rate <= 0.15, "WER against the known script", f"WER {rate:.4f}, ref {len(words_of(' '.join(script)))} words, hyp {len(words_of(v['text']))} words")
    words = v.get("words", [])
    check(len(words) > 0.8 * len(words_of(v["text"])), "verbose_json has words", f"{len(words)} words")
    starts = [w["start"] for w in words]
    check(all(b >= a_ - 1e-6 for a_, b in zip(starts, starts[1:])), "word starts do not go back")
    check(all(0 <= w["start"] <= w["end"] <= v["duration"] + 0.1 for w in words), "word times are inside [0, duration]",
          f"first {words[0]['start']:.2f} last end {words[-1]['end']:.2f}, duration {v['duration']:.2f}")
    check(bool(v.get("segments")), "verbose_json has segments", f"{len(v.get('segments', []))}")

    # --- 3. srt on the long file
    t0 = time.time()
    status, hdr, body = lib.post_audio(a.hub, a.key_batch, "/v1/audio/transcriptions", [("model", a.model), ("response_format", "srt")], wav)
    cues = re.findall(r"(\d+):(\d+):(\d+),(\d+) --> (\d+):(\d+):(\d+),(\d+)", body.decode())
    secs = [(int(c[0]) * 3600 + int(c[1]) * 60 + int(c[2]) + int(c[3]) / 1000, int(c[4]) * 3600 + int(c[5]) * 60 + int(c[6]) + int(c[7]) / 1000) for c in cues]
    check(status == 200 and len(secs) > 10 and all(0 <= s <= e <= duration + 0.1 for s, e in secs) and secs == sorted(secs),
          "srt has cues with times", f"status {status}, {len(secs)} cues, {time.time() - t0:.1f} s, windows {hdr.get('x-speech-swap-windows')}")


# ------------------------------------------------------------ device error

FAKE_RUNNER = r'''#!/usr/bin/env python3
# A fake jsonl runner. The first request in the life of the test gives a device error. The next ones work.
import json, os, sys
flag = sys.argv[1]
print(json.dumps({"ready": True}), flush=True)
for line in sys.stdin:
    req = json.loads(line)
    if not os.path.exists(flag):
        open(flag, "w").close()
        out = {"file": req["file"], "error": "x", "kind": "device"}
    else:
        out = {"file": req["file"], "text": "hello after the restart"}
    print(json.dumps(out), flush=True)
'''


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def part_device(a, work):
    port = free_port()
    runner = os.path.join(work, "fake_runner.py")
    open(runner, "w").write(FAKE_RUNNER)
    os.chmod(runner, 0o755)
    tmp = os.path.join(work, "hubtmp")
    cfg = os.path.join(work, "device.toml")
    open(cfg, "w").write(f"""[server]
listen = "127.0.0.1:{port}"
tmp_dir = "{tmp}"
ffmpeg = "{shutil.which('ffmpeg')}"
open = true
[[engines]]
id = "fake"
adapter = "jsonl"
cmd = ["{sys.executable}", "{runner}", "{os.path.join(work, 'flag')}"]
cost_mb = 10
""")
    clip = os.path.join(work, "silence.wav")
    with wave.open(clip, "wb") as w:
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(RATE)
        w.writeframes(b"\0\0" * RATE * 2)
    hub = f"http://127.0.0.1:{port}"
    proc = subprocess.Popen([a.binary, cfg], stdout=subprocess.DEVNULL, stderr=open(os.path.join(work, "device-hub.log"), "w"))
    try:
        for _ in range(40):
            try:
                if lib.request("GET", hub + "/health", timeout=2)[0] == 200:
                    break
            except OSError:
                time.sleep(0.25)
        post = lambda: lib.post_audio(hub, None, "/v1/audio/transcriptions", [("model", "fake")], clip, timeout=60)
        running = lambda: json.loads(lib.request("GET", hub + "/running", None, timeout=5)[2])["engines"][0]
        status, _, body = post()
        err = json.loads(body).get("error", {})
        check(status == 500 and err.get("code") == "engine_error", "device error: first request gives 500 engine_error", f"{status} {err.get('code')}")
        state = running()["state"]
        for _ in range(40):
            if state in ("stopping", "unloaded"):
                break
            time.sleep(0.25)
            state = running()["state"]
        check(state in ("stopping", "unloaded"), "device error: the engine is stopped", f"state {state}")
        status, _, body = post()
        e = running()
        check(status == 200 and json.loads(body)["text"] == "hello after the restart" and e["loads"] == 2,
              "device error: the next request loads the engine again and works", f"status {status}, loads {e['loads']}, state {e['state']}")
    finally:
        proc.terminate()
        try:
            proc.wait(10)
        except subprocess.TimeoutExpired:
            proc.kill()


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--hub", default=os.environ.get("HUB"))
    ap.add_argument("--key-batch", default=os.environ.get("SSW_KEY_BATCH"))
    ap.add_argument("--key-voice", default=os.environ.get("SSW_KEY_VOICE"))
    ap.add_argument("--model", default="cohere-transcribe-2.0")
    ap.add_argument("--clip-models", default="cohere-transcribe-2.0-nano-coreml,cohere-transcribe-2.0-nano")
    ap.add_argument("--clip-every", type=float, default=0.2)
    ap.add_argument("--binary", default=os.path.join(os.path.dirname(os.path.abspath(__file__)), "../../target/release/speech-swap"))
    ap.add_argument("--keep-wav", help="copy the long WAV here")
    ap.add_argument("--skip-device", action="store_true")
    a = ap.parse_args()
    a.clip_models = a.clip_models.split(",")
    work = tempfile.mkdtemp(prefix="ssw-long-")
    try:
        if a.hub:
            part_long(a, work)
        if not a.skip_device:
            part_device(a, work)
    finally:
        shutil.rmtree(work, ignore_errors=True)
    print("RESULT PASS" if results and all(results) else "RESULT FAIL")
    sys.exit(0 if results and all(results) else 1)


if __name__ == "__main__":
    main()
