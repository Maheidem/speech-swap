// swift-tools-version: 6.0
// Cohere Transcribe 2 Nano (Core ML, Whisper Notes) runner for the hub `jsonl` adapter and scripts/stt-lab.py.
// vendor/ holds the Whisper Notes runtime, unchanged, at commit ffb39307 (see README.md). It needs Swift 5 mode.
import PackageDescription

let package = Package(
    name: "cohere-coreml-runner",
    // macOS 15 is the minimum of the runtime. Set it here so the binary does not take the build host's version.
    platforms: [.macOS(.v15)],
    targets: [
        .executableTarget(
            name: "cohere-coreml-runner",
            exclude: ["vendor/LICENSE", "vendor/NOTICE", "vendor/notices"]
        )
    ],
    swiftLanguageModes: [.v5]
)
