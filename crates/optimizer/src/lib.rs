//! AutoEQ correction solver.
//!
//! The solver works on the *shape* of the measured response, models all 31 GEQ
//! bands together through their influence matrix, and applies hard safety
//! constraints (absolute boost/cut, per-pass movement, adjacent slope, nulls)
//! before quantising to the console's 0.25 dB steps.
//!
//! The prediction is explicitly a prediction: it is the measured magnitude response
//! plus the change the GEQ model says the console will make. It is not a
//! promise that the room will measure that way after the write.

mod config;

pub use config::OptimizerConfig;

use geq::{band_label, GeqModel, GeqState, BAND_CENTERS_HZ, BAND_COUNT};
use measurement::{FrequencyResponse, ResponsePoint};
use target_curves::TargetCurve;

#[derive(Clone, Debug)]
pub struct EqProposal {
    pub current: GeqState,
    pub proposed: GeqState,
    pub delta_db: [f64; BAND_COUNT],
    /// Predicted post-EQ magnitude response, relative dB.
    pub prediction: Vec<ResponsePoint>,
    pub measured: Vec<ResponsePoint>,
    pub target: Vec<ResponsePoint>,
    pub frequencies: Vec<f64>,
    pub rms_error_before_db: f64,
    pub rms_error_after_db: f64,
    pub max_boost_used_db: f64,
    pub max_cut_used_db: f64,
    pub bands_changed: usize,
    /// Bands inside detected acoustic nulls; these are not boosted.
    pub blocked_bands: Vec<usize>,
    pub warnings: Vec<String>,
    pub needs_second_pass: bool,
    pub config: OptimizerConfig,
}

impl EqProposal {
    pub fn improvement_db(&self) -> f64 {
        self.rms_error_before_db - self.rms_error_after_db
    }

    pub fn is_worthwhile(&self) -> bool {
        self.bands_changed > 0 && self.improvement_db() > 0.05
    }

    pub fn changed_bands(&self) -> Vec<usize> {
        (0..BAND_COUNT)
            .filter(|&i| self.delta_db[i].abs() > 0.125)
            .collect()
    }

    /// Verify the proposal against every hard limit before it can reach the
    /// console write path. Adjacency is checked after quantisation as well:
    /// rounding a legal continuous solution can otherwise create a 0.25 dB
    /// violation that the solver never saw.
    pub fn constraints_satisfied(&self) -> bool {
        let step = self.proposed.kind.gain_step_db();
        if self.delta_db.iter().any(|d| !d.is_finite()) {
            return false;
        }
        let epsilon = 1e-6;
        for &i in self.proposed.kind.band_indices() {
            let current = self.current.gains_db[i];
            let gain = self.proposed.gains_db[i];
            let movement = gain - current;
            // Never trust a separately supplied delta. The safety gate derives
            // movement from the two states it is actually authorizing.
            if !gain.is_finite()
                || !current.is_finite()
                || (movement - self.delta_db[i]).abs() > epsilon
                || movement.abs() > self.config.max_change_per_pass_db + epsilon
                || (gain / step - (gain / step).round()).abs() > epsilon
            {
                return false;
            }
            let lo = self.config.max_cut_db;
            let hi = self.config.max_boost_db;
            if current < lo - epsilon {
                // A state inherited from outside the limit may move toward the
                // range by one pass. It may not move farther away or cross it.
                if gain < current - epsilon || gain > lo + epsilon {
                    return false;
                }
            } else if current > hi + epsilon {
                if gain > current + epsilon || gain < hi - epsilon {
                    return false;
                }
            } else if gain < lo - epsilon || gain > hi + epsilon {
                return false;
            }
            // A null cap forbids boosting into the null; it does not require
            // an already-boosted band to jump down to the cap in one pass.
            if self.blocked_bands.contains(&i) && gain > current + epsilon {
                return false;
            }
        }
        let active = self.proposed.kind.band_indices();
        active.windows(2).all(|pair| {
            let a = pair[0];
            let b = pair[1];
            let current_slope = (self.current.gains_db[b] - self.current.gains_db[a]).abs();
            let proposed_slope = (self.proposed.gains_db[b] - self.proposed.gains_db[a]).abs();
            // Do not make a pre-existing console slope worse. A one-pass move
            // out of an already-invalid state is allowed to improve it.
            proposed_slope
                <= (current_slope + epsilon).max(self.config.max_adjacent_delta_db + epsilon)
        })
    }
}

#[derive(Debug, thiserror::Error)]
pub enum OptimizeError {
    #[error("invalid optimiser configuration: {0}")]
    Config(String),
    #[error("measured response is empty or invalid")]
    EmptyResponse,
    #[error("target curve is invalid")]
    InvalidTarget,
}

/// Run one correction pass.
pub fn optimize(
    measured: &FrequencyResponse,
    target: &TargetCurve,
    current: &GeqState,
    model: &GeqModel,
    config: &OptimizerConfig,
) -> Result<EqProposal, OptimizeError> {
    config.validate().map_err(OptimizeError::Config)?;
    let freqs = log_grid(config.freq_min, config.freq_max, config.grid_points);

    // Align the two curves over the midband. A mic/oscillator level difference
    // is arbitrary; only the shape is meaningful.
    let mut m: Vec<f64> = freqs.iter().map(|&f| measured.gain_at(f)).collect();
    let mut t: Vec<f64> = freqs.iter().map(|&f| target.gain_at(f)).collect();
    if m.iter().any(|v| !v.is_finite()) || t.iter().any(|v| !v.is_finite()) {
        return Err(OptimizeError::EmptyResponse);
    }
    let m_mean = mean_in_band(
        &freqs,
        &m,
        config.normalization_lo_hz,
        config.normalization_hi_hz,
    );
    let t_mean = mean_in_band(
        &freqs,
        &t,
        config.normalization_lo_hz,
        config.normalization_hi_hz,
    );
    for v in &mut m {
        *v -= m_mean;
    }
    for v in &mut t {
        *v -= t_mean;
    }

    let mut desired: Vec<f64> = t.iter().zip(&m).map(|(a, b)| a - b).collect();
    smooth_db(&freqs, &mut desired, config.smoothing_octaves);

    let weights = weights_for(&freqs, config);
    let nulls = detect_nulls(&freqs, &m, config);
    let mut effective_weights = weights.clone();
    for (i, &is_null) in nulls.iter().enumerate() {
        if is_null {
            // Do not chase a null: a modest boost cannot fill it, and the
            // energy only adds to the room.
            effective_weights[i] *= 0.1;
        }
    }

    let a = model.influence_matrix(current.kind, &freqs);
    let caps = null_caps(&freqs, &nulls, config, current.kind);

    let mut x = vec![0.0f64; BAND_COUNT];
    let mut linear_desired = desired.clone();
    let mut accepted_total = 0usize;

    // Iterative linearisation: solve, evaluate the exact cascade, correct the
    // target by the linear model's error, and solve again. Constraints apply to
    // the *total* delta from the current console state throughout.
    for outer in 0..3 {
        let mut step = 0.25;
        let mut accepted_this_outer = 0usize;
        for _ in 0..config.iterations {
            let g = project(&x, current, config, &caps);
            let base_obj = objective(&g, &a, &effective_weights, &linear_desired, current, config);
            let grad = gradient(&x, &a, &effective_weights, &linear_desired, current, config);
            let norm: f64 = grad.iter().map(|v| v * v).sum::<f64>().sqrt();
            if norm < 1e-7 {
                break;
            }
            let trial: Vec<f64> = x.iter().zip(&grad).map(|(xi, gi)| xi - step * gi).collect();
            let trial_g = project(&trial, current, config, &caps);
            let trial_obj = objective(
                &trial_g,
                &a,
                &effective_weights,
                &linear_desired,
                current,
                config,
            );
            if trial_obj.is_finite() && trial_obj <= base_obj {
                x = trial_g
                    .iter()
                    .zip(&current.gains_db)
                    .map(|(g, c)| g - c)
                    .collect();
                step = (step * 1.15).min(2.0);
                accepted_this_outer += 1;
            } else {
                step *= 0.5;
                if step < 1e-5 {
                    break;
                }
            }
        }
        accepted_total += accepted_this_outer;

        // Compare the exact model with the linear prediction and retarget.
        let mut candidate = GeqState {
            gains_db: std::array::from_fn(|i| project(&x, current, config, &caps)[i]),
            kind: current.kind,
            trim_db: current.trim_db,
        };
        candidate.clamp();
        let predicted = predict(measured, current, &candidate, model, &freqs);
        let correction: Vec<f64> = t
            .iter()
            .zip(&predicted)
            .map(|(target_db, predicted_db)| target_db - predicted_db)
            .collect();
        let change = linear_desired
            .iter()
            .zip(&correction)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f64, f64::max);
        linear_desired = correction;
        smooth_db(&freqs, &mut linear_desired, config.smoothing_octaves);
        if outer > 0 && change < 0.01 {
            break;
        }
    }

    let mut proposed = GeqState {
        gains_db: std::array::from_fn(|i| project(&x, current, config, &caps)[i]),
        kind: current.kind,
        trim_db: current.trim_db,
    };
    proposed.clamp();
    proposed = proposed.quantized();
    enforce_limits(&mut proposed, current, config, &caps);

    let exact_current = model.response_db(current, &freqs);
    let exact_new = model.response_db(&proposed, &freqs);
    let prediction: Vec<f64> = m
        .iter()
        .zip(exact_new.iter().zip(&exact_current))
        .map(|(base, (new, old))| base + new - old)
        .collect();

    let rms_before = weighted_rms(&m, &t, &effective_weights);
    let rms_after = weighted_rms(&prediction, &t, &effective_weights);

    let delta: [f64; BAND_COUNT] =
        std::array::from_fn(|i| proposed.gains_db[i] - current.gains_db[i]);
    let bands_changed = delta.iter().filter(|d| d.abs() > 0.125).count();
    // "Used" means movement from the previous console state, not the absolute
    // band value. A band already at +2 dB that moves to +3 dB used +1 dB.
    let max_boost_used = delta.iter().cloned().fold(0.0, f64::max);
    let max_cut_used = delta.iter().cloned().fold(0.0, f64::min);

    let blocked_bands: Vec<usize> = current
        .kind
        .band_indices()
        .iter()
        .copied()
        .filter(|&i| band_touches_null(i, &freqs, &nulls))
        .collect();
    let mut warnings = Vec::new();
    if !blocked_bands.is_empty() {
        let names: Vec<&str> = blocked_bands.iter().map(|&i| band_label(i)).collect();
        warnings.push(format!(
            "Deep null detected; boost is blocked at {}. Fix the acoustic cause (placement, \
             crossover, polarity) rather than forcing it with EQ.",
            names.join(", ")
        ));
    }
    if accepted_total == 0 && rms_after > 0.1 {
        warnings
            .push("No feasible change improved the predicted response inside the limits.".into());
    }
    if proposed
        .gains_db
        .iter()
        .any(|g| (*g - config.max_boost_db).abs() < 1e-9)
        && rms_after > 0.1
    {
        warnings.push(format!(
            "The +{:.1} dB boost limit was reached; the remaining dip is larger than the \
             allowed correction.",
            config.max_boost_db
        ));
    }
    if proposed
        .gains_db
        .iter()
        .any(|g| (*g - config.max_cut_db).abs() < 1e-9)
        && rms_after > 0.1
    {
        warnings.push(format!(
            "The {:.1} dB cut limit was reached.",
            config.max_cut_db
        ));
    }

    // A band at the per-pass limit with headroom left and residual error in the
    // same direction means another pass can still help. A band already at the
    // console's absolute limit cannot move further, so it must not promise one.
    let mut needs_second_pass = false;
    let predicted_at_bands = predict(measured, current, &proposed, model, &BAND_CENTERS_HZ);
    for &i in current.kind.band_indices() {
        let has_headroom = proposed.gains_db[i] > config.max_cut_db + 1e-9
            && proposed.gains_db[i] < config.max_boost_db - 1e-9;
        if has_headroom && delta[i].abs() + 1e-9 >= config.max_change_per_pass_db {
            let wanted = interp_values(&freqs, &t, BAND_CENTERS_HZ[i]);
            let residual = wanted - predicted_at_bands[i];
            if residual * delta[i] > 0.0 {
                needs_second_pass = true;
            }
        }
    }
    if needs_second_pass {
        warnings.push(
            "One or more bands reached the per-pass movement limit. Measure again and run a \
             second pass if the error is still audible."
                .into(),
        );
    }
    if current.kind.band_indices().windows(2).any(|p| {
        (proposed.gains_db[p[1]] - proposed.gains_db[p[0]]).abs()
            > config.max_adjacent_delta_db + 1e-6
    }) {
        warnings.push(
            "Adjacent-band difference limit could not be met; review the proposal before \
             applying."
                .into(),
        );
    }

    Ok(EqProposal {
        current: current.clone(),
        proposed,
        delta_db: delta,
        prediction: points(&freqs, &prediction),
        measured: points(&freqs, &m),
        target: points(&freqs, &t),
        frequencies: freqs,
        rms_error_before_db: rms_before,
        rms_error_after_db: rms_after,
        max_boost_used_db: max_boost_used,
        max_cut_used_db: max_cut_used,
        bands_changed,
        blocked_bands,
        warnings,
        needs_second_pass,
        config: config.clone(),
    })
}

/// Predicted response for any candidate state. Kept public so the UI can
/// re-draw immediately when the user edits a proposed band by hand.
pub fn predict(
    measured: &FrequencyResponse,
    current: &GeqState,
    candidate: &GeqState,
    model: &GeqModel,
    frequencies: &[f64],
) -> Vec<f64> {
    let old = model.response_db(current, frequencies);
    let new = model.response_db(candidate, frequencies);
    frequencies
        .iter()
        .zip(old.iter().zip(&new))
        .map(|(&f, (o, n))| measured.gain_at(f) + n - o)
        .collect()
}

fn interp_values(freqs: &[f64], values: &[f64], f: f64) -> f64 {
    if freqs.len() < 2 || freqs.len() != values.len() {
        return 0.0;
    }
    if f <= freqs[0] {
        return values[0];
    }
    if f >= freqs[freqs.len() - 1] {
        return values[values.len() - 1];
    }
    let hi = freqs.partition_point(|x| *x <= f);
    let lo = hi - 1;
    let u = (f.ln() - freqs[lo].ln()) / (freqs[hi].ln() - freqs[lo].ln());
    values[lo] + u * (values[hi] - values[lo])
}

fn points(freqs: &[f64], values: &[f64]) -> Vec<ResponsePoint> {
    freqs
        .iter()
        .zip(values)
        .map(|(&frequency_hz, &gain_db)| ResponsePoint {
            frequency_hz,
            gain_db,
        })
        .collect()
}

fn objective(
    g: &[f64],
    a: &[[f64; BAND_COUNT]],
    w: &[f64],
    d: &[f64],
    current: &GeqState,
    cfg: &OptimizerConfig,
) -> f64 {
    let mut sum = 0.0;
    for (row, (&weight, &target)) in a.iter().zip(w.iter().zip(d)) {
        let mut model = 0.0;
        for j in 0..BAND_COUNT {
            model += row[j] * (g[j] - current.gains_db[j]);
        }
        let r = model - target;
        sum += weight * r * r;
    }
    for (i, &v) in g.iter().enumerate() {
        // Penalise movement from the current console state, not the absolute
        // value. Otherwise a pre-existing +3 dB band is pulled toward zero even
        // when the measurement says it is already correct.
        let delta = v - current.gains_db[i];
        sum += cfg.regularization * delta * delta;
    }
    for pair in current.kind.band_indices().windows(2) {
        let diff = g[pair[1]] - g[pair[0]];
        sum += cfg.smoothness_penalty * diff * diff;
    }
    sum
}

fn gradient(
    x: &[f64],
    a: &[[f64; BAND_COUNT]],
    w: &[f64],
    d: &[f64],
    current: &GeqState,
    cfg: &OptimizerConfig,
) -> Vec<f64> {
    let mut grad = vec![0.0; BAND_COUNT];
    for (row, (&weight, &target)) in a.iter().zip(w.iter().zip(d)) {
        let mut model = 0.0;
        for j in 0..BAND_COUNT {
            model += row[j] * x[j];
        }
        let r = model - target;
        if r.abs() < 1e-15 {
            continue;
        }
        let scale = 2.0 * weight * r;
        for j in 0..BAND_COUNT {
            grad[j] += scale * row[j];
        }
    }
    let g: Vec<f64> = x
        .iter()
        .zip(&current.gains_db)
        .map(|(xi, c)| xi + c)
        .collect();
    for &j in current.kind.band_indices() {
        // `x` is the delta from the current state, which is what the objective
        // regularises.
        grad[j] += 2.0 * cfg.regularization * x[j];
    }
    for j in 0..BAND_COUNT {
        let mut lap = 0.0;
        let active = current.kind.band_indices();
        if let Some(pos) = active.iter().position(|&b| b == j) {
            if pos > 0 {
                lap += g[j] - g[active[pos - 1]];
            }
            if pos + 1 < active.len() {
                lap += g[j] - g[active[pos + 1]];
            }
        }
        grad[j] += 2.0 * cfg.smoothness_penalty * lap;
    }
    grad
}

fn project(
    x: &[f64],
    current: &GeqState,
    cfg: &OptimizerConfig,
    caps: &[f64; BAND_COUNT],
) -> Vec<f64> {
    let mut g: Vec<f64> = (0..BAND_COUNT)
        .map(|i| current.gains_db[i] + x[i])
        .collect();
    for _ in 0..200 {
        let mut changed = false;
        for &i in current.kind.band_indices() {
            let (lo, hi) = limits(i, current, cfg);
            let mut clamped = g[i].clamp(lo, hi);
            if clamped > caps[i] {
                // A cap below the per-pass window is infeasible in one pass.
                // Move toward it by at most one pass instead of jumping to it.
                clamped = caps[i].max(lo);
            }
            if (clamped - g[i]).abs() > 1e-12 {
                g[i] = clamped;
                changed = true;
            }
        }
        let active = current.kind.band_indices();
        for pair in active.windows(2) {
            let (i, next) = (pair[0], pair[1]);
            let diff = g[next] - g[i];
            if diff > cfg.max_adjacent_delta_db {
                let e = (diff - cfg.max_adjacent_delta_db) / 2.0;
                g[i] += e;
                g[next] -= e;
                changed = true;
            } else if diff < -cfg.max_adjacent_delta_db {
                let e = (-diff - cfg.max_adjacent_delta_db) / 2.0;
                g[i] -= e;
                g[next] += e;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    g
}

fn limits(index: usize, current: &GeqState, cfg: &OptimizerConfig) -> (f64, f64) {
    let value = current.gains_db[index];
    let kind = current.kind;
    let abs_lo = cfg.max_cut_db.max(kind.min_gain_db());
    let abs_hi = cfg.max_boost_db.min(kind.max_gain_db());

    // If the console band is already outside the absolute range, do not let a
    // single pass jump to the nearest legal value. Move toward the range by at
    // most max_change_per_pass_db. The next pass can continue from there.
    if value < abs_lo {
        (value, (value + cfg.max_change_per_pass_db).min(abs_hi))
    } else if value > abs_hi {
        ((value - cfg.max_change_per_pass_db).max(abs_lo), value)
    } else {
        (
            (value - cfg.max_change_per_pass_db).max(abs_lo),
            (value + cfg.max_change_per_pass_db).min(abs_hi),
        )
    }
}

fn enforce_limits(
    state: &mut GeqState,
    current: &GeqState,
    cfg: &OptimizerConfig,
    caps: &[f64; BAND_COUNT],
) {
    for &i in state.kind.band_indices() {
        let (lo, hi) = limits(i, current, cfg);
        // Quantise the bounds inward so the final value is both a legal
        // console step and inside every limit.
        let step = state.kind.gain_step_db();
        let q_lo = (lo / step).ceil() * step;
        let q_hi = (hi / step).floor() * step;
        let cap = (caps[i].min(hi) / step).floor() * step;
        let upper = q_hi.min(cap);
        // When the cap is below the per-pass window, move toward the cap by one
        // pass instead of jumping to it. Setting the lower bound to the cap here
        // was the source of the multi-pass limit violation.
        let (lower, upper) = if upper < q_lo {
            (q_lo, q_lo)
        } else {
            (q_lo, upper)
        };
        state.gains_db[i] =
            geq::quantize_gain_for(state.gains_db[i], state.kind).clamp(lower, upper);
    }
}

fn weights_for(freqs: &[f64], cfg: &OptimizerConfig) -> Vec<f64> {
    freqs
        .iter()
        .map(|&f| {
            if f < cfg.freq_min || f > cfg.freq_max {
                return 0.0;
            }
            let low = if f <= cfg.weight_lo_hz {
                let span = (cfg.weight_lo_hz / cfg.freq_min).ln().max(1e-9);
                let u = (f / cfg.freq_min).ln() / span;
                0.25 + 0.75 * u.clamp(0.0, 1.0)
            } else {
                1.0
            };
            let high = if f >= cfg.weight_hi_hz {
                let span = (cfg.freq_max / cfg.weight_hi_hz).ln().max(1e-9);
                let u = (cfg.freq_max / f).ln() / span;
                0.25 + 0.75 * u.clamp(0.0, 1.0)
            } else {
                1.0
            };
            (low * high).clamp(0.0, 1.0)
        })
        .collect()
}

/// A point is a null when it lies at least `null_threshold_db` below the
/// loudest point within a third of an octave. The narrowness check keeps a
/// broad, gently rolling response from being labelled a null.
fn detect_nulls(freqs: &[f64], levels: &[f64], cfg: &OptimizerConfig) -> Vec<bool> {
    let mut out = vec![false; freqs.len()];
    for i in 0..freqs.len() {
        let mut reference = f64::NEG_INFINITY;
        for j in 0..freqs.len() {
            if (freqs[j].log2() - freqs[i].log2()).abs() <= 1.0 / 3.0 {
                reference = reference.max(levels[j]);
            }
        }
        if reference - levels[i] < cfg.null_threshold_db {
            continue;
        }
        let mut recovered = false;
        for j in 0..freqs.len() {
            let d = (freqs[j].log2() - freqs[i].log2()).abs();
            if (1.0 / 6.0..=1.0 / 3.0).contains(&d)
                && levels[j] > levels[i] + cfg.null_threshold_db / 2.0
            {
                recovered = true;
                break;
            }
        }
        out[i] = recovered;
    }
    out
}

fn null_caps(
    freqs: &[f64],
    nulls: &[bool],
    cfg: &OptimizerConfig,
    kind: geq::GeqType,
) -> [f64; BAND_COUNT] {
    let mut caps = [cfg.max_boost_db; BAND_COUNT];
    for &i in kind.band_indices() {
        if band_touches_null(i, freqs, nulls) {
            caps[i] = caps[i].min(cfg.null_boost_limit_db);
        }
    }
    caps
}

fn band_touches_null(band: usize, freqs: &[f64], nulls: &[bool]) -> bool {
    let center = BAND_CENTERS_HZ[band];
    nulls
        .iter()
        .enumerate()
        .any(|(k, &is_null)| is_null && (freqs[k] / center).log2().abs() <= 1.0 / 6.0)
}

fn weighted_rms(a: &[f64], b: &[f64], w: &[f64]) -> f64 {
    let mut num = 0.0;
    let mut den = 0.0;
    for i in 0..a.len().min(b.len()).min(w.len()) {
        let e = a[i] - b[i];
        num += w[i] * e * e;
        den += w[i];
    }
    if den > 0.0 {
        (num / den).sqrt()
    } else {
        f64::NAN
    }
}

fn mean_in_band(freqs: &[f64], values: &[f64], lo: f64, hi: f64) -> f64 {
    let mut sum = 0.0;
    let mut n = 0;
    for (f, v) in freqs.iter().zip(values) {
        if *f >= lo && *f <= hi {
            sum += v;
            n += 1;
        }
    }
    if n > 0 {
        sum / n as f64
    } else {
        0.0
    }
}

fn smooth_db(freqs: &[f64], values: &mut [f64], octaves: f64) {
    if octaves <= 0.0 {
        return;
    }
    let sigma = octaves / 2.354_820_045;
    let reach = 3.0 * sigma;
    let src = values.to_vec();
    let log2: Vec<f64> = freqs.iter().map(|f| f.log2()).collect();
    for i in 0..values.len() {
        let mut sum = 0.0;
        let mut wsum = 0.0;
        for j in 0..src.len() {
            let d = log2[j] - log2[i];
            if d.abs() > reach || !src[j].is_finite() {
                continue;
            }
            let w = (-0.5 * (d / sigma) * (d / sigma)).exp();
            sum += src[j] * w;
            wsum += w;
        }
        if wsum > 0.0 {
            values[i] = sum / wsum;
        }
    }
}

pub fn log_grid(lo: f64, hi: f64, points: usize) -> Vec<f64> {
    geq::log_grid(lo, hi, points)
}

#[cfg(test)]
mod tests;
