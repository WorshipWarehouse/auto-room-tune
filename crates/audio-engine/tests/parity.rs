//! Golden-file parity with the production C++ `Analyzer`.
//!
//! The fixtures are produced by `tools/reference/gen_reference.cpp`, which
//! includes `src/dsp.h` directly. If the Rust scaling, window, band mapping or
//! weighting drifts, these tests fail with the exact band and delta.

use audio_engine::{Analyzer, THIRD_OCTAVE_CENTERS};

const SIGNAL: &[u8] = include_bytes!("fixtures/input_block.f32");
const CPP_BANDS: &str = include_str!("fixtures/cpp_bands.csv");
const CPP_HIRES: &str = include_str!("fixtures/cpp_hires.csv");
const CPP_BROADBAND: &str = include_str!("fixtures/cpp_broadband.csv");

fn load_signal() -> Vec<f32> {
    SIGNAL
        .chunks_exact(4)
        .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .collect()
}

fn parse_pairs(text: &str) -> Vec<(f64, f64)> {
    text.lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
        .map(|l| {
            let mut it = l.split(',');
            let f: f64 = it.next().unwrap().trim().parse().unwrap();
            let v: f64 = it.next().unwrap().trim().parse().unwrap();
            (f, v)
        })
        .collect()
}

#[test]
fn thirty_one_bands_match_cpp() {
    let samples = load_signal();
    assert_eq!(samples.len(), 16_384);
    let mut analyzer = Analyzer::new(48_000, 16_384);
    analyzer.set_averaging_tau(0.0);
    let frame = analyzer.process(&samples, 0.05).unwrap();

    let expected = parse_pairs(CPP_BANDS);
    assert_eq!(expected.len(), 31);
    let mut worst = 0.0f64;
    for (i, (center, db)) in expected.iter().enumerate() {
        assert!((center - THIRD_OCTAVE_CENTERS[i]).abs() < 1e-9);
        let delta = (frame.bands_db[i] - db).abs();
        worst = worst.max(delta);
        assert!(
            delta < 1e-6,
            "band {center} Hz: rust {:.12} vs cpp {:.12} (delta {delta:.3e})",
            frame.bands_db[i],
            db
        );
    }
    println!("worst 1/3-octave delta: {worst:.3e} dB");
}

#[test]
fn line_spectrum_matches_cpp() {
    let samples = load_signal();
    let mut analyzer = Analyzer::new(48_000, 16_384);
    analyzer.set_averaging_tau(0.0);
    let frame = analyzer.process(&samples, 0.05).unwrap();

    let expected = parse_pairs(CPP_HIRES);
    assert_eq!(expected.len(), 240);
    let mut worst = 0.0f64;
    for (i, (_, db)) in expected.iter().enumerate() {
        let delta = (frame.hires_db[i] - db).abs();
        worst = worst.max(delta);
        assert!(delta < 1e-6, "hires point {i}: delta {delta:.3e} dB");
    }
    println!("worst 1/24-octave delta: {worst:.3e} dB");
}

#[test]
fn broadband_weightings_match_cpp() {
    let samples = load_signal();
    let mut analyzer = Analyzer::new(48_000, 16_384);
    analyzer.set_averaging_tau(0.0);
    let frame = analyzer.process(&samples, 0.05).unwrap();

    let expected: Vec<(String, f64)> = CPP_BROADBAND
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
        .map(|l| {
            let mut it = l.split(',');
            (
                it.next().unwrap().trim().to_string(),
                it.next().unwrap().trim().parse().unwrap(),
            )
        })
        .collect();

    for (weighting, db) in expected {
        let idx = match weighting.as_str() {
            "A" => 0,
            "B" => 1,
            "C" => 2,
            _ => 3,
        };
        let delta = (frame.broadband[idx] - db).abs();
        assert!(delta < 1e-6, "weighting {weighting}: delta {delta:.3e} dB");
    }
}
