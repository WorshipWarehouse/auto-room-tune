// Generates a deterministic audio block plus the C++ Analyzer's output for it.
//
// The Rust audio engine is checked against these golden files in
// crates/audio-engine/tests/parity.rs, so the Rust port is validated against the
// production ProdMesh DSP rather than against a second implementation of my own
// assumptions. Build/run from wing-autoeq:
//   clang++ -std=c++17 -O2 -I tools/reference/shim -I ../src \
//       tools/reference/gen_reference.cpp -o /tmp/gen_reference
//   /tmp/gen_reference crates/audio-engine/tests/fixtures
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <string>
#include <vector>

#include "dsp.h"

namespace {

constexpr double kSampleRate = 48000.0;
constexpr double kTwoPi = 6.283185307179586476925286766559;

// Deterministic, low-level broadband component. A pure tone would hide any
// disagreement in the band-edge/bin mapping, because all of its energy sits in
// one or two bins; the noise floor exposes it.
struct Lcg {
    uint32_t s = 0x12345678u;
    double next() {
        s = s * 1664525u + 1013904223u;
        return (double(s) / double(UINT32_MAX)) * 2.0 - 1.0;
    }
};

std::vector<float> makeSignal() {
    std::vector<float> x(FFT_SIZE);
    Lcg lcg;
    for (int i = 0; i < FFT_SIZE; ++i) {
        const double t = double(i) / kSampleRate;
        x[i] = float(0.18 * std::sin(kTwoPi * 997.0 * t)
                     + 0.12 * std::sin(kTwoPi * 63.0 * t)
                     + 0.08 * std::sin(kTwoPi * 7315.0 * t)
                     + 0.025 * lcg.next());
    }
    return x;
}

}  // namespace

int main(int argc, char **argv) {
    const std::string dir = argc > 1 ? argv[1] : ".";

    const std::vector<float> x = makeSignal();
    FILE *raw = std::fopen((dir + "/input_block.f32").c_str(), "wb");
    if (!raw) {
        std::perror("input_block.f32");
        return 1;
    }
    std::fwrite(x.data(), sizeof(float), x.size(), raw);
    std::fclose(raw);

    Analyzer analyzer;
    analyzer.sr = int(kSampleRate);
    analyzer.weighting = 'Z';
    const AnalyzerResult r = analyzer.process(x, 0.05, 0.0, false);

    FILE *bands = std::fopen((dir + "/cpp_bands.csv").c_str(), "w");
    std::fprintf(bands, "# center_hz,level_db_z\n");
    for (int i = 0; i < NUM_BANDS; ++i)
        std::fprintf(bands, "%.17g,%.17g\n", THIRD_OCT_CENTERS[i], r.bands[i]);
    std::fclose(bands);

    FILE *hires = std::fopen((dir + "/cpp_hires.csv").c_str(), "w");
    std::fprintf(hires, "# freq_hz,level_db_z\n");
    for (int i = 0; i < HIRES_POINTS; ++i)
        std::fprintf(hires, "%.17g,%.17g\n", hiresFreq(i), r.hires[i]);
    std::fclose(hires);

    FILE *bb = std::fopen((dir + "/cpp_broadband.csv").c_str(), "w");
    std::fprintf(bb, "# weighting,level_db_fast\n");
    std::fprintf(bb, "A,%.17g\n", r.fastByWeight.a);
    std::fprintf(bb, "B,%.17g\n", r.fastByWeight.b);
    std::fprintf(bb, "C,%.17g\n", r.fastByWeight.c);
    std::fprintf(bb, "Z,%.17g\n", r.fastByWeight.z);
    std::fclose(bb);

    std::printf("wrote %s fixtures\n", dir.c_str());
    return 0;
}
