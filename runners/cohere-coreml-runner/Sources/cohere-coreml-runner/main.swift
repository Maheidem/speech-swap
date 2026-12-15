// Cohere Transcribe 2 Nano (Core ML) runner for the hub `jsonl` adapter and scripts/stt-lab.py.
// Protocol: see the module docs of src/engine.rs. stdout carries only protocol lines.
// Usage: cohere-coreml-runner --root DIR [--language pt]
//   --root DIR      the directory that the Whisper Notes prepare.py `build` makes (profile.txt, data/, compare/).
//   --language CODE the language when a request has none. The runtime has no language detection.
import Foundation

// Keep the real stdout for protocol lines. Send all other prints to stderr.
let protoFD = dup(1)
dup2(2, 1)
let proto = FileHandle(fileDescriptor: protoFD)

func emit(_ obj: [String: Any]) {
    var data = (try? JSONSerialization.data(withJSONObject: obj, options: [])) ?? Data("{}".utf8)
    data.append(0x0A)
    proto.write(data)
}

func arg(_ name: String) -> String? {
    let a = CommandLine.arguments
    guard let i = a.firstIndex(of: name), i + 1 < a.count else { return nil }
    return a[i + 1]
}

// Reads a byte range of 16 kHz mono 16-bit little-endian PCM from a WAV file.
// The hub sends `offset` and `len` (the data chunk, or a window of it).
func readSlice(path: String, offset: UInt64, len: Int) throws -> [Float] {
    let fh = try FileHandle(forReadingFrom: URL(fileURLWithPath: path))
    defer { try? fh.close() }
    try fh.seek(toOffset: offset)
    let data = try fh.read(upToCount: len) ?? Data()
    let n = data.count / 2
    return data.withUnsafeBytes { raw -> [Float] in
        (0..<n).map { Float(Int16(littleEndian: raw.loadUnaligned(fromByteOffset: $0 * 2, as: Int16.self))) / 32768 }
    }
}

// The data chunk of a 16 kHz mono 16-bit WAV, for a request without offset and len (stt-lab, manual tests).
func dataChunk(path: String) throws -> (UInt64, Int) {
    let d = try Data(contentsOf: URL(fileURLWithPath: path), options: .alwaysMapped)
    func u(_ at: Int, _ n: Int) -> Int { (0..<n).reduce(0) { $0 | Int(d[at + $1]) << (8 * $1) } }
    var p = 12
    while p + 8 <= d.count {
        let size = u(p + 4, 4)
        let id = d.subdata(in: p..<p + 4)
        if id == Data("fmt ".utf8) {
            try require(u(p + 10, 2) == 1 && u(p + 12, 4) == 16000 && u(p + 22, 2) == 16,
                        "expected 16 kHz mono 16-bit WAV")
        }
        if id == Data("data".utf8) { return (UInt64(p + 8), min(size, d.count - p - 8)) }
        p += 8 + size + (size & 1)
    }
    throw Failure("no data chunk in WAV")
}

func ms(_ t0: Date) -> Double { Date().timeIntervalSince(t0) * 1000 }

guard let rootArg = arg("--root") else {
    emit(["error": "usage: cohere-coreml-runner --root DIR [--language pt]"])
    exit(2)
}
let root = URL(fileURLWithPath: (rootArg as NSString).expandingTildeInPath)
let defaultLanguage = arg("--language") ?? "pt"

// The runtime fixes the language per session. Keep one session per language and make it on first use.
var sessions: [String: NanoRuntime] = [:]
func session(_ language: String) throws -> NanoRuntime {
    if let s = sessions[language] { return s }
    let s = try NanoRuntime(root: root, mode: .single, language: language)
    sessions[language] = s
    return s
}

let t0 = Date()
do {
    let s = try session(defaultLanguage)
    // The encoder has 3 input lengths (vendor/Audio.swift: up to 5 s, 15 s and 35 s). The first clip of each
    // length pays a one-time setup (about 4 s on the M1, 2026-12-15). Pay it here, before the ready line.
    // Quiet noise, not zeros: the runtime skips digital silence. The result does not matter.
    var seed: UInt32 = 1
    for seconds in [4, 10, 30] {
        let noise = (0..<seconds * 16000).map { _ -> Float in
            seed = seed &* 1_664_525 &+ 1_013_904_223
            return Float(Int32(bitPattern: seed)) / Float(Int32.max) * 1e-3
        }
        _ = try? s.transcribe([noise])
    }
} catch {
    emit(["error": "load: \(error)"])
    exit(1)
}
emit(["ready": true, "load_ms": Int(ms(t0))])

while let line = readLine() {
    guard !line.isEmpty, let d = line.data(using: .utf8),
        let msg = try? JSONSerialization.jsonObject(with: d) as? [String: Any],
        let file = msg["file"] as? String
    else { continue }
    if msg["stream"] as? Bool == true {
        emit(["file": file, "error": "stream not supported by this runner"])
        continue
    }
    let samples: [Float]
    do {
        if let off = (msg["offset"] as? NSNumber)?.uint64Value, let len = (msg["len"] as? NSNumber)?.intValue {
            samples = try readSlice(path: file, offset: off, len: len)
        } else {
            let (off, len) = try dataChunk(path: file)
            samples = try readSlice(path: file, offset: off, len: len)
        }
    } catch {
        emit(["file": file, "error": "audio: \(error)"])
        continue
    }
    let language = (msg["language"] as? String).flatMap { $0.isEmpty ? nil : $0 } ?? defaultLanguage
    do {
        let t = Date()
        let r = try session(language).transcribe([samples])[0]
        let dur = Double(samples.count) / 16000
        let text = r.text.trimmingCharacters(in: .whitespacesAndNewlines)
        emit([
            "file": file, "text": text, "language": language,
            "words": r.words.map { ["text": $0.text, "start": $0.start, "end": $0.end] },
            "segments": [["start": 0.0, "end": dur, "text": text]], "engine_ms": ms(t),
        ])
    } catch let e as Failure {
        // A runtime check failed (bad input, token limit, alignment). The engine is fine.
        emit(["file": file, "error": e.description])
    } catch let e as ExampleError {
        // A runtime check failed (unknown language, bad shape). The engine is fine.
        emit(["file": file, "error": e.description])
    } catch {
        // Core ML or ANE failed. The hub restarts the engine.
        emit(["file": file, "error": "\(error)", "kind": "device"])
    }
}
