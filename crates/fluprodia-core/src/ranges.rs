//! Range helpers — a line-by-line port of Python `fluprodia._utils`.
//!
//! The Python functions contain a few quirks (signed `min_distance`
//! updates, `i = i - 1` in loop bodies, Python's floored modulo). They are
//! reproduced *faithfully* here because default isoline values
//! (`set_isolines_subcritical`, axis tick candidates) depend on them;
//! each quirk is annotated where it occurs. Behaviour was verified
//! against `fixtures/ranges.json` generated from Python.

/// Python float modulo: the result has the sign of the divisor
/// (for positive divisor, Rust `rem_euclid` matches Python `%`).
pub(crate) fn py_rem(a: f64, b: f64) -> f64 {
    a.rem_euclid(b)
}

/// `numpy.arange(start, stop, step)` semantics:
/// `n = ceil((stop - start) / step)` values `start + i*step`.
pub fn arange(start: f64, stop: f64, step: f64) -> Vec<f64> {
    if step == 0.0 || !step.is_finite() {
        return Vec::new();
    }
    let n = ((stop - start) / step).ceil();
    if n.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) || !n.is_finite() {
        return Vec::new();
    }
    let n = n as usize;
    (0..n).map(|i| start + i as f64 * step).collect()
}

/// `numpy.linspace(start, stop, num, endpoint)` semantics.
pub fn linspace(start: f64, stop: f64, num: usize, endpoint: bool) -> Vec<f64> {
    if num == 0 {
        return Vec::new();
    }
    if num == 1 {
        return vec![start];
    }
    let denom = if endpoint {
        (num - 1) as f64
    } else {
        num as f64
    };
    (0..num)
        .map(|i| {
            let step = (stop - start) / denom;
            // numpy computes start + i*step (with an exact final value
            // when endpoint=True); replicate the exact endpoint.
            if endpoint && i == num - 1 {
                stop
            } else {
                start + i as f64 * step
            }
        })
        .collect()
}

/// `numpy.geomspace(start, stop, num, endpoint)` semantics.
pub fn geomspace(start: f64, stop: f64, num: usize, endpoint: bool) -> Vec<f64> {
    if num == 0 {
        return Vec::new();
    }
    if num == 1 {
        return vec![start];
    }
    // numpy geomspace: exp(linspace(log(start), log(stop), ...)).
    let lo = start.ln();
    let hi = stop.ln();
    linspace(lo, hi, num, endpoint)
        .into_iter()
        .map(f64::exp)
        .collect()
}

/// `_create_pattern_from_base` in Python.
fn create_pattern_from_base(base_pattern: &[f64], minimum: f64, maximum: f64) -> Vec<f64> {
    let magnitude_min = minimum.log10().floor();
    let magnitude_max = maximum.log10().ceil();
    let count = (magnitude_max - magnitude_min + 1.0) as i64;
    let mut out = Vec::new();
    for k in 0..count.max(0) {
        let mag = 10f64.powf(magnitude_min + k as f64);
        for &b in base_pattern {
            out.push(b * mag);
        }
    }
    out
}

/// `_generate_pattern_candidate` in Python.
fn generate_pattern_candidate(
    base_pattern: &[f64],
    minimum: f64,
    maximum: f64,
    include_endpoints: bool,
) -> Vec<f64> {
    let pattern = create_pattern_from_base(base_pattern, minimum, maximum);

    // Python: last index with pattern <= minimum + 1e-6 (or None).
    let last_below = pattern.iter().rposition(|v| *v <= minimum + 1e-6);
    // Python: first index with pattern >= maximum - 1e-6, plus one.
    let first_above = pattern
        .iter()
        .position(|v| *v >= maximum - 1e-6)
        .map(|idx| idx + 1);

    let (mut start, mut end) = (last_below, first_above);
    if !include_endpoints {
        start = Some(start.map(|i| i + 1).unwrap_or(0));
        end = Some(end.map(|i| i - 1).unwrap_or(pattern.len()));
        // Python with start=None uses slice start None == 0; the branch
        // above assigns 0 explicitly, matching `last_below_range = 0`.
        if last_below.is_none() {
            start = Some(0);
        }
        if first_above.is_none() {
            end = Some(pattern.len());
        }
    }
    let start_idx = start.unwrap_or(0);
    let end_idx = end.unwrap_or(pattern.len());
    if start_idx >= end_idx || start_idx >= pattern.len() {
        return Vec::new();
    }
    pattern[start_idx..end_idx.min(pattern.len())].to_vec()
}

/// `_log_range` in Python: roughly log-spaced "nice" numbers.
///
/// Faithful port, including the signed `min_distance` update
/// (`min_distance = distance`, not `abs(distance)`) and the
/// `i = i - 1; break` branch.
pub fn log_range(
    minimum: f64,
    maximum: f64,
    include_endpoints: bool,
    target_num_points: usize,
) -> Vec<f64> {
    let patterns: [&[f64]; 7] = [
        &[1.0],
        &[1.0, 3.0],
        &[1.0, 2.0, 5.0],
        &[1.0, 2.0, 3.0, 5.0],
        &[1.0, 2.0, 4.0, 6.0, 8.0],
        &[1.0, 1.5, 2.0, 3.0, 5.0, 8.0],
        &[1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0],
    ];
    // patterns[::-1]
    let reversed: Vec<&[f64]> = patterns.iter().rev().copied().collect();

    let mut min_distance: i64 = 1000;
    let mut i: i64 = (reversed.len() - 1) as i64;
    let target = target_num_points as i64;
    for (idx, pattern) in reversed.iter().enumerate() {
        i = idx as i64;
        let candidate = generate_pattern_candidate(pattern, minimum, maximum, include_endpoints);
        let distance = candidate.len() as i64 - target;
        if distance.abs() < min_distance {
            if distance == 0 {
                break;
            }
            min_distance = distance; // Python quirk: signed assignment.
        } else if distance < 0 {
            i -= 1;
            break;
        }
    }
    // Python indexing patterns[::-1][i] wraps for i == -1.
    let idx = if i < 0 {
        (reversed.len() as i64 + i) as usize
    } else {
        i as usize
    };
    generate_pattern_candidate(reversed[idx], minimum, maximum, include_endpoints)
}

/// `_log_range` with Python defaults (`include_endpoints=True`, 8 points).
pub fn log_range_default(minimum: f64, maximum: f64) -> Vec<f64> {
    log_range(minimum, maximum, true, 8)
}

/// `_linear_range_including_endpoints` in Python.
fn linear_range_including(minimum: f64, maximum: f64, stepsizes: &[f64]) -> (Vec<f64>, Vec<f64>) {
    let minima: Vec<f64> = stepsizes
        .iter()
        .map(|s| minimum - py_rem(minimum, *s))
        .collect();
    let maxima: Vec<f64> = stepsizes
        .iter()
        .map(|s| maximum + *s - py_rem(maximum, *s))
        .collect();
    (minima, maxima)
}

/// `_linear_range_excluding_endpoints` in Python.
fn linear_range_excluding(minimum: f64, maximum: f64, stepsizes: &[f64]) -> (Vec<f64>, Vec<f64>) {
    let minima: Vec<f64> = stepsizes
        .iter()
        .map(|s| minimum + *s - py_rem(minimum, *s))
        .collect();
    let maxima: Vec<f64> = stepsizes
        .iter()
        .map(|s| maximum - py_rem(maximum, *s))
        .collect();
    (minima, maxima)
}

/// `_linear_range` in Python: linearly spaced "nice" numbers.
///
/// Faithful port, including the extra `maxima[mask] += stepsizes[mask]`
/// step (needed so `arange` includes the rounded maximum) and the
/// signed-`min_distance` loop quirk.
pub fn linear_range(
    minimum: f64,
    maximum: f64,
    include_endpoints: bool,
    target_num_steps: usize,
) -> Vec<f64> {
    let base_steps = [1.0, 2.0, 2.5, 3.0, 4.0, 5.0, 7.5];
    let step_magnitude = (maximum - minimum).log10().floor();
    let mut stepsizes: Vec<f64> = base_steps
        .iter()
        .map(|b| 10f64.powf(step_magnitude - 1.0) * b)
        .collect();
    stepsizes.extend(base_steps.iter().map(|b| 10f64.powf(step_magnitude) * b));

    let (minima, mut maxima) = if include_endpoints {
        linear_range_including(minimum, maximum, &stepsizes)
    } else {
        linear_range_excluding(minimum, maximum, &stepsizes)
    };
    for (max, step) in maxima.iter_mut().zip(stepsizes.iter()) {
        if py_rem(maximum, *step) != 0.0 {
            *max += *step;
        }
    }

    let target = target_num_steps as i64;
    let mut min_distance: i64 = 100;
    let mut i: i64 = (stepsizes.len() - 1) as i64;
    for idx in 0..stepsizes.len() {
        i = idx as i64;
        let pattern = arange(minima[idx], maxima[idx], stepsizes[idx]);
        let distance = pattern.len() as i64 - target;
        if distance.abs() < min_distance {
            if distance == 0 {
                break;
            }
            min_distance = distance; // Python quirk: signed assignment.
        } else if distance < 0 {
            i -= 1;
            break;
        }
    }
    let idx = if i < 0 {
        (stepsizes.len() as i64 + i) as usize
    } else {
        i as usize
    };
    arange(minima[idx], maxima[idx], stepsizes[idx])
}

/// `_linear_range` with Python defaults (`include_endpoints=True`, 8 steps).
pub fn linear_range_default(minimum: f64, maximum: f64) -> Vec<f64> {
    linear_range(minimum, maximum, true, 8)
}

/// `_isolines_log` in Python: default logarithmic isoline values
/// (`1ek, 2ek, 5ek, …` between `val_min` and `val_max`, endpoints kept).
pub fn isolines_log(val_min: f64, val_max: f64) -> Vec<f64> {
    let mut arr = vec![val_min];
    let mut digits = val_min.log10().floor() as i32;
    while *arr.last().unwrap() < val_max {
        arr.push(1.0 * 10f64.powi(digits));
        arr.push(2.0 * 10f64.powi(digits));
        arr.push(5.0 * 10f64.powi(digits));
        digits += 1;
    }
    arr.push(val_max);
    arr.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    arr.dedup();
    arr.into_iter()
        .filter(|v| *v >= val_min && *v <= val_max)
        .collect()
}

/// `_hampel_filter` in Python.
///
/// Returns `(filtered_values, outlier_mask)`. The window is
/// `padded[i .. i + 2*window_size + 1]` over reflect-padded values
/// (`numpy.pad(..., mode='reflect')`: mirror without repeating the edge
/// element). Threshold: `n_sigmas * 1.4826 * MAD` (no epsilon — with
/// MAD = 0 any deviation is an outlier, exactly as in Python).
pub fn hampel_filter(values: &[f64], window_size: usize, n_sigmas: f64) -> (Vec<f64>, Vec<bool>) {
    let n = values.len();
    let mut filtered = values.to_vec();
    let mut outliers = vec![false; n];
    if n == 0 || window_size == 0 {
        return (filtered, outliers);
    }
    // np.pad(mode='reflect'): [3,2 | v0..vn-1 | vn-2, vn-3 ...]
    // For window_size >= n numpy still reflects repeatedly; handle the
    // general case by index reflection (period 2*(n-1)).
    let reflect = |idx: i64| -> f64 {
        if n == 1 {
            return values[0];
        }
        let period = 2 * (n as i64 - 1);
        let mut m = idx.rem_euclid(period);
        if m >= n as i64 {
            m = period - m;
        }
        values[m as usize]
    };
    let padded: Vec<f64> = (-(window_size as i64)..(n as i64 + window_size as i64))
        .map(reflect)
        .collect();
    // padded index of values[i] is i + window_size.
    for i in 0..n {
        let window = &padded[i..i + 2 * window_size + 1];
        let mut sorted = window.to_vec();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let local_median = median_sorted(&sorted);
        let mut devs: Vec<f64> = window.iter().map(|v| (v - local_median).abs()).collect();
        devs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let mad = median_sorted(&devs);
        let threshold = n_sigmas * 1.4826 * mad;
        if (values[i] - local_median).abs() > threshold {
            filtered[i] = local_median;
            outliers[i] = true;
        }
    }
    (filtered, outliers)
}

fn median_sorted(sorted: &[f64]) -> f64 {
    let n = sorted.len();
    if n == 0 {
        return f64::NAN;
    }
    if n % 2 == 1 {
        sorted[n / 2]
    } else {
        (sorted[n / 2 - 1] + sorted[n / 2]) / 2.0
    }
}

/// Python `round(x, ndigits)` uses round-half-to-even; so does
/// `f64::round_ties_even` (stable since Rust 1.77). `numpy.round(8)`
/// in `set_isolines` is likewise half-to-even.
pub(crate) fn round_half_even(value: f64, ndigits: i32) -> f64 {
    let factor = 10f64.powi(ndigits);
    (value * factor).round_ties_even() / factor
}

/// Round to 8 decimal places, ties-to-even (numpy `.round(8)`).
pub(crate) fn round8(value: f64) -> f64 {
    round_half_even(value, 8)
}
