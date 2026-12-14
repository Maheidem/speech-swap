// JSONL runner for Cohere Transcribe 2.0 (transcribe.cpp). Protocol: see README.md.
// stdout carries only protocol lines. Library prints go to stderr.
#include <fcntl.h>
#include <unistd.h>

#include <algorithm>
#include <chrono>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <fstream>
#include <iostream>
#include <string>
#include <vector>

#include <nlohmann/json.hpp>
#include "transcribe.h"

using json = nlohmann::json;

static int g_proto_fd = -1;

static void emit(const json& j) {
    // replace: keep the output valid UTF-8 whatever the model writes.
    std::string s = j.dump(-1, ' ', false, json::error_handler_t::replace) + "\n";
    const char* p = s.data();
    size_t left = s.size();
    while (left > 0) {
        ssize_t n = write(g_proto_fd, p, left);
        if (n <= 0) return;
        p += n;
        left -= (size_t)n;
    }
}

static std::string trim(const char* s) {
    std::string t = s ? s : "";
    size_t a = t.find_first_not_of(" \t\r\n");
    if (a == std::string::npos) return "";
    return t.substr(a, t.find_last_not_of(" \t\r\n") - a + 1);
}

// Finds the data chunk of a 16 kHz mono int16 WAV. Returns an error text, or "" on success.
static std::string wav_data(std::ifstream& f, uint64_t& off, uint64_t& len) {
    char h[12];
    if (!f.read(h, 12) || memcmp(h, "RIFF", 4) || memcmp(h + 8, "WAVE", 4)) return "not a WAV file";
    bool fmt_ok = false;
    for (;;) {
        char id[4];
        uint8_t szb[4];
        if (!f.read(id, 4) || !f.read((char*)szb, 4)) return "WAV has no data chunk";
        uint32_t sz = szb[0] | szb[1] << 8 | szb[2] << 16 | (uint32_t)szb[3] << 24;
        if (!memcmp(id, "fmt ", 4)) {
            uint8_t b[16];
            if (sz < 16 || !f.read((char*)b, 16)) return "bad WAV fmt chunk";
            unsigned tag = b[0] | b[1] << 8, ch = b[2] | b[3] << 8;
            uint32_t rate = b[4] | b[5] << 8 | b[6] << 16 | (uint32_t)b[7] << 24;
            unsigned bits = b[14] | b[15] << 8;
            if ((tag != 1 && tag != 0xFFFE) || ch != 1 || rate != 16000 || bits != 16)
                return "WAV must be 16 kHz mono int16";
            fmt_ok = true;
            f.seekg((sz - 16) + (sz & 1), std::ios::cur);
        } else if (!memcmp(id, "data", 4)) {
            if (!fmt_ok) return "WAV data before fmt";
            off = (uint64_t)f.tellg();
            len = sz;
            return "";
        } else {
            f.seekg(sz + (sz & 1), std::ios::cur);
        }
    }
}

struct Runner {
    transcribe_model* model = nullptr;
    transcribe_session* session = nullptr;
};

static json fail(const std::string& file, const json& id, const std::string& msg, bool device = false) {
    json r = {{"file", file}, {"error", msg}};
    if (device) r["kind"] = "device";
    if (!id.is_null()) r["id"] = id;
    return r;
}

static json handle(Runner& rn, const json& req) {
    std::string file = req["file"].get<std::string>();
    json id = req.contains("id") ? req["id"] : json();
    std::ifstream f(file, std::ios::binary);
    if (!f) return fail(file, id, "cannot open file");
    uint64_t doff = 0, dlen = 0;
    std::string e = wav_data(f, doff, dlen);
    if (!e.empty()) return fail(file, id, e);

    // Slice: offset and len are bytes inside the data chunk.
    uint64_t off = 0, len = dlen;
    if (req.contains("offset") && req["offset"].is_number_unsigned()) off = req["offset"].get<uint64_t>();
    if (req.contains("len") && req["len"].is_number_unsigned()) len = req["len"].get<uint64_t>();
    if (off > dlen) return fail(file, id, "offset is past the end of the data chunk");
    len = std::min(len, dlen - off) & ~(uint64_t)1;
    if (len == 0) return fail(file, id, "no audio in the requested range");

    std::vector<int16_t> pcm16(len / 2);
    f.seekg((std::streamoff)(doff + off));
    if (!f.read((char*)pcm16.data(), (std::streamsize)len)) return fail(file, id, "WAV data is cut short");
    std::vector<float> pcm(pcm16.size());
    for (size_t i = 0; i < pcm.size(); i++) pcm[i] = pcm16[i] / 32768.0f;

    std::string lang;
    if (req.contains("language") && req["language"].is_string()) lang = req["language"].get<std::string>();

    transcribe_run_params p;
    transcribe_run_params_init(&p);
    p.task = TRANSCRIBE_TASK_TRANSCRIBE;
    p.timestamps = TRANSCRIBE_TIMESTAMPS_WORD;
    p.language = (lang.empty() || lang == "auto") ? nullptr : lang.c_str();
    p.transcript_style = TRANSCRIBE_TRANSCRIPT_STYLE_VERBATIM;

    transcribe_reset_timings(rn.session);
    auto t0 = std::chrono::steady_clock::now();
    transcribe_status st = transcribe_run(rn.session, pcm.data(), (int)pcm.size(), &p);
    double ms = std::chrono::duration<double, std::milli>(std::chrono::steady_clock::now() - t0).count();

    if (st != TRANSCRIBE_OK && st != TRANSCRIBE_ERR_OUTPUT_TRUNCATED && st != TRANSCRIBE_ERR_OUTPUT_REPETITION) {
        bool device = st == TRANSCRIBE_ERR_OOM || st == TRANSCRIBE_ERR_BACKEND;
        return fail(file, id, std::string("transcribe_run: ") + transcribe_status_string(st), device);
    }

    json words = json::array(), segs = json::array();
    int nw = transcribe_n_words(rn.session);
    for (int i = 0; i < nw; i++) {
        transcribe_word w;
        transcribe_word_init(&w);
        if (transcribe_get_word(rn.session, i, &w) != TRANSCRIBE_OK || !w.text) continue;
        words.push_back({{"text", trim(w.text)}, {"start", w.t0_ms / 1000.0}, {"end", w.t1_ms / 1000.0}});
    }
    int ns = transcribe_n_segments(rn.session);
    for (int i = 0; i < ns; i++) {
        transcribe_segment s;
        transcribe_segment_init(&s);
        if (transcribe_get_segment(rn.session, i, &s) != TRANSCRIBE_OK) continue;
        segs.push_back({{"start", s.t0_ms / 1000.0}, {"end", s.t1_ms / 1000.0}, {"text", trim(s.text)}});
    }
    json r = {{"file", file}, {"text", trim(transcribe_full_text(rn.session))},
              {"words", words}, {"segments", segs}, {"engine_ms", ms}};
    if (st != TRANSCRIBE_OK) r["status"] = transcribe_status_string(st);  // truncated or repetition
    if (!id.is_null()) r["id"] = id;
    return r;
}

// Library log: keep warnings and errors only. Info and debug lines come for
// each run and fill the hub log. CONT continues the line before it.
static void log_cb(transcribe_log_level level, const char* msg, void*) {
    static thread_local bool keep = false;
    if (level != TRANSCRIBE_LOG_LEVEL_CONT)
        keep = level == TRANSCRIBE_LOG_LEVEL_WARN || level == TRANSCRIBE_LOG_LEVEL_ERROR;
    if (keep) fputs(msg, stderr);
}

int main(int argc, char** argv) {
    // Keep the real stdout for protocol lines. Send library prints to stderr.
    g_proto_fd = dup(1);
    dup2(2, 1);
    transcribe_log_set(log_cb, nullptr);

    std::string path;
    int threads = 4;
    for (int i = 1; i < argc; i++) {
        if (!strcmp(argv[i], "--threads") && i + 1 < argc) threads = atoi(argv[++i]);
        else if (path.empty()) path = argv[i];
    }
    if (path.empty()) {
        emit({{"error", "usage: cohere-runner <gguf> [--threads N]"}});
        return 2;
    }

    auto t0 = std::chrono::steady_clock::now();
    transcribe_init_backends_default();

    Runner rn;
    transcribe_model_load_params lp;
    transcribe_model_load_params_init(&lp);
    lp.backend = TRANSCRIBE_BACKEND_AUTO;
    transcribe_status st = transcribe_model_load_file(path.c_str(), &lp, &rn.model);
    if (st != TRANSCRIBE_OK || !rn.model) {
        emit({{"error", std::string("load: ") + transcribe_status_string(st) + ": " + path}});
        return 1;
    }
    transcribe_session_params sp;
    transcribe_session_params_init(&sp);
    sp.n_threads = threads;
    st = transcribe_session_init(rn.model, &sp, &rn.session);
    if (st != TRANSCRIBE_OK || !rn.session) {
        emit({{"error", std::string("session: ") + transcribe_status_string(st)}});
        return 1;
    }
    double load_ms = std::chrono::duration<double, std::milli>(std::chrono::steady_clock::now() - t0).count();
    emit({{"ready", true}, {"load_ms", (int)load_ms}});

    std::string line;
    while (std::getline(std::cin, line)) {
        if (line.empty()) continue;
        json req = json::parse(line, nullptr, false);
        if (!req.is_object() || !req.contains("file") || !req["file"].is_string()) {
            emit({{"error", "bad request line"}});
            continue;
        }
        try {
            emit(handle(rn, req));
        } catch (const std::exception& ex) {
            emit(fail(req["file"].get<std::string>(), req.contains("id") ? req["id"] : json(), ex.what()));
        }
    }
    transcribe_session_free(rn.session);
    transcribe_model_free(rn.model);
    return 0;
}
