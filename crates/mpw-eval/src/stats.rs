//! The statistics the experiment calls for, written out so the report can be rebuilt without
//! external tooling: Wilcoxon signed-rank, McNemar (exact), a seeded bootstrap interval and the
//! learning curve. Every function is pure and deterministic.

use serde::Serialize;

/// Largest sample for which the exact Wilcoxon distribution is enumerated.
const EXACT_LIMIT: usize = 25;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Method {
    /// Nothing to test (no non-zero pairs, or no discordant pairs).
    None,
    Exact,
    /// Normal approximation with tie and continuity correction.
    Normal,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Wilcoxon {
    /// Pairs with a non-zero difference; zero differences are dropped.
    pub n: usize,
    pub w_plus: f64,
    pub w_minus: f64,
    pub p_value: f64,
    pub method: Method,
}

pub fn mean(values: &[f64]) -> Option<f64> {
    (!values.is_empty()).then(|| values.iter().sum::<f64>() / values.len() as f64)
}

pub fn median(values: &[f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let mid = sorted.len() / 2;
    Some(if sorted.len() % 2 == 1 {
        sorted[mid]
    } else {
        (sorted[mid - 1] + sorted[mid]) / 2.0
    })
}

/// Average ranks (1-based) of `values`, with the size of each tie group.
fn average_ranks(values: &[f64]) -> (Vec<f64>, Vec<usize>) {
    let mut order: Vec<usize> = (0..values.len()).collect();
    order.sort_by(|a, b| values[*a].total_cmp(&values[*b]));
    let mut ranks = vec![0.0; values.len()];
    let mut groups = Vec::new();
    let mut start = 0;
    while start < order.len() {
        let mut end = start;
        while end + 1 < order.len() && values[order[end + 1]] == values[order[start]] {
            end += 1;
        }
        let rank = (start + end) as f64 / 2.0 + 1.0;
        for index in &order[start..=end] {
            ranks[*index] = rank;
        }
        groups.push(end - start + 1);
        start = end + 1;
    }
    (ranks, groups)
}

/// Two-sided Wilcoxon signed-rank test on paired differences.
pub fn wilcoxon_signed_rank(differences: &[f64]) -> Wilcoxon {
    let nonzero: Vec<f64> = differences
        .iter()
        .copied()
        .filter(|value| *value != 0.0 && value.is_finite())
        .collect();
    let n = nonzero.len();
    if n == 0 {
        return Wilcoxon {
            n,
            w_plus: 0.0,
            w_minus: 0.0,
            p_value: 1.0,
            method: Method::None,
        };
    }
    let magnitudes: Vec<f64> = nonzero.iter().map(|value| value.abs()).collect();
    let (ranks, groups) = average_ranks(&magnitudes);
    let (mut w_plus, mut w_minus) = (0.0, 0.0);
    for (value, rank) in nonzero.iter().zip(&ranks) {
        if *value > 0.0 {
            w_plus += rank;
        } else {
            w_minus += rank;
        }
    }
    let smaller = w_plus.min(w_minus);
    let tied = groups.iter().any(|size| *size > 1);
    if n <= EXACT_LIMIT && !tied {
        let p_value = (2.0 * exact_lower_tail(n, smaller as usize)).min(1.0);
        return Wilcoxon {
            n,
            w_plus,
            w_minus,
            p_value,
            method: Method::Exact,
        };
    }
    let count = n as f64;
    let mean = count * (count + 1.0) / 4.0;
    let tie_term: f64 = groups
        .iter()
        .map(|size| {
            let size = *size as f64;
            size * size * size - size
        })
        .sum();
    let variance = count * (count + 1.0) * (2.0 * count + 1.0) / 24.0 - tie_term / 48.0;
    let p_value = if variance <= 0.0 {
        1.0
    } else {
        let deviation = ((smaller - mean).abs() - 0.5).max(0.0);
        (2.0 * normal_upper_tail(deviation / variance.sqrt())).min(1.0)
    };
    Wilcoxon {
        n,
        w_plus,
        w_minus,
        p_value,
        method: Method::Normal,
    }
}

/// P(W <= w) for the signed-rank statistic of `n` untied pairs under the null.
fn exact_lower_tail(n: usize, w: usize) -> f64 {
    let top = n * (n + 1) / 2;
    let mut ways = vec![0.0_f64; top + 1];
    ways[0] = 1.0;
    for rank in 1..=n {
        for sum in (rank..=top).rev() {
            ways[sum] += ways[sum - rank];
        }
    }
    let total = 2.0_f64.powi(n as i32);
    ways[..=w.min(top)].iter().sum::<f64>() / total
}

/// Upper tail of the standard normal, 1 - Phi(z), for z >= 0.
fn normal_upper_tail(z: f64) -> f64 {
    0.5 * erfc(z / std::f64::consts::SQRT_2)
}

/// Complementary error function (Numerical Recipes `erfc` Chebyshev fit, error < 1.2e-7 and
/// far smaller than the rounding the report applies).
fn erfc(x: f64) -> f64 {
    let z = x.abs();
    let t = 1.0 / (1.0 + 0.5 * z);
    let poly = -z * z - 1.265_512_23
        + t * (1.000_023_68
            + t * (0.374_091_96
                + t * (0.096_784_18
                    + t * (-0.186_288_06
                        + t * (0.278_868_07
                            + t * (-1.135_203_98
                                + t * (1.488_515_87 + t * (-0.822_152_23 + t * 0.170_872_77))))))));
    let value = t * poly.exp();
    if x >= 0.0 {
        value
    } else {
        2.0 - value
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct McNemar {
    /// Pairs where only the first condition passed.
    pub only_first: usize,
    /// Pairs where only the second condition passed.
    pub only_second: usize,
    pub p_value: f64,
    pub method: Method,
}

/// Exact two-sided McNemar test on the discordant counts.
pub fn mcnemar(only_first: usize, only_second: usize) -> McNemar {
    let discordant = only_first + only_second;
    if discordant == 0 {
        return McNemar {
            only_first,
            only_second,
            p_value: 1.0,
            method: Method::None,
        };
    }
    let smaller = only_first.min(only_second);
    let mut term = 0.5_f64.powi(discordant as i32);
    let mut tail = 0.0;
    for k in 0..=smaller {
        tail += term;
        term *= (discordant - k) as f64 / (k + 1) as f64;
    }
    McNemar {
        only_first,
        only_second,
        p_value: (2.0 * tail).min(1.0),
        method: Method::Exact,
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Interval {
    pub mean: f64,
    pub low: f64,
    pub high: f64,
    pub resamples: usize,
}

/// SplitMix64: a tiny generator that is identical on every platform.
struct SplitMix(u64);

impl SplitMix {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound as u64) as usize
    }
}

/// Percentile bootstrap interval of the mean. `level` is the coverage, for example 0.95.
pub fn bootstrap_mean(values: &[f64], resamples: usize, seed: u64, level: f64) -> Option<Interval> {
    let observed = mean(values)?;
    if resamples == 0 || !(0.0..1.0).contains(&level) {
        return None;
    }
    let mut rng = SplitMix(seed);
    let mut means: Vec<f64> = (0..resamples)
        .map(|_| {
            let sum: f64 = (0..values.len())
                .map(|_| values[rng.below(values.len())])
                .sum();
            sum / values.len() as f64
        })
        .collect();
    means.sort_by(f64::total_cmp);
    let tail = (1.0 - level) / 2.0;
    let pick = |fraction: f64| {
        let index = (fraction * (resamples - 1) as f64).round() as usize;
        means[index.min(resamples - 1)]
    };
    Some(Interval {
        mean: observed,
        low: pick(tail),
        high: pick(1.0 - tail),
        resamples,
    })
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct CurvePoint {
    /// Position in the chronological task order, starting at 1.
    pub position: usize,
    /// Share of trials at this position that passed, over every replicate.
    pub rate: f64,
    /// Share of all trials up to and including this position that passed.
    pub cumulative: f64,
}

/// Learning curve from `(position, passed)` observations, one per trial. Positions with no
/// trial are skipped.
pub fn learning_curve(observations: &[(usize, bool)]) -> Vec<CurvePoint> {
    let mut positions: Vec<usize> = observations.iter().map(|(position, _)| *position).collect();
    positions.sort_unstable();
    positions.dedup();
    let (mut seen, mut passed) = (0usize, 0usize);
    positions
        .into_iter()
        .map(|position| {
            let at: Vec<bool> = observations
                .iter()
                .filter(|(other, _)| *other == position)
                .map(|(_, ok)| *ok)
                .collect();
            seen += at.len();
            passed += at.iter().filter(|ok| **ok).count();
            CurvePoint {
                position,
                rate: at.iter().filter(|ok| **ok).count() as f64 / at.len() as f64,
                cumulative: passed as f64 / seen as f64,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64, tolerance: f64) {
        assert!((a - b).abs() <= tolerance, "{a} differs from {b}");
    }

    #[test]
    fn wilcoxon_exact_matches_scipy() {
        let all_positive = wilcoxon_signed_rank(&[1.0, 2.0, 3.0, 4.0, 5.0]);
        assert_eq!(all_positive.method, Method::Exact);
        assert_eq!((all_positive.w_plus, all_positive.w_minus), (15.0, 0.0));
        close(all_positive.p_value, 0.0625, 1e-12);

        let mixed = wilcoxon_signed_rank(&[0.5, -1.2, 2.3, 0.7, -0.3, 1.9, 2.4, -0.8, 1.1, 3.0]);
        close(mixed.p_value, 0.105_468_75, 1e-12);
    }

    #[test]
    fn wilcoxon_with_ties_uses_the_corrected_normal_approximation() {
        let ties = [
            1.0, 1.0, 2.0, -2.0, 3.0, -1.0, 4.0, 1.0, 2.0, 5.0, -3.0, 2.0,
        ];
        let result = wilcoxon_signed_rank(&ties);
        assert_eq!(result.method, Method::Normal);
        close(result.p_value, 0.113_705_09, 1e-5);
    }

    #[test]
    fn wilcoxon_drops_zero_differences_and_handles_empty_input() {
        let result = wilcoxon_signed_rank(&[0.0, 0.0]);
        assert_eq!(
            (result.n, result.method, result.p_value),
            (0, Method::None, 1.0)
        );
        let mixed = wilcoxon_signed_rank(&[0.0, 1.0, 2.0, 3.0]);
        assert_eq!(mixed.n, 3);
        let flipped = wilcoxon_signed_rank(&[0.0, -1.0, -2.0, -3.0]);
        close(mixed.p_value, flipped.p_value, 1e-12);
    }

    #[test]
    fn mcnemar_exact_matches_scipy() {
        close(mcnemar(2, 8).p_value, 0.109_375, 1e-12);
        close(mcnemar(0, 5).p_value, 0.0625, 1e-12);
        close(mcnemar(4, 4).p_value, 1.0, 1e-12);
        let none = mcnemar(0, 0);
        assert_eq!((none.p_value, none.method), (1.0, Method::None));
    }

    #[test]
    fn bootstrap_is_seeded_and_brackets_the_mean() {
        let values = [1.0, 2.0, 2.0, 3.0, 5.0, 8.0, 1.0, 4.0];
        let a = bootstrap_mean(&values, 2000, 7, 0.95).unwrap();
        let b = bootstrap_mean(&values, 2000, 7, 0.95).unwrap();
        assert_eq!(a, b);
        assert!(a.low <= a.mean && a.mean <= a.high);
        let spread: Vec<f64> = (1..=30).map(|n| f64::from(n * n % 17)).collect();
        assert_ne!(
            bootstrap_mean(&spread, 2000, 7, 0.95),
            bootstrap_mean(&spread, 2000, 8, 0.95)
        );

        let flat = bootstrap_mean(&[3.0, 3.0, 3.0], 500, 1, 0.95).unwrap();
        assert_eq!((flat.low, flat.mean, flat.high), (3.0, 3.0, 3.0));
        assert!(bootstrap_mean(&[], 100, 1, 0.95).is_none());
    }

    #[test]
    fn median_and_mean() {
        assert_eq!(median(&[3.0, 1.0, 2.0]), Some(2.0));
        assert_eq!(median(&[4.0, 1.0, 2.0, 3.0]), Some(2.5));
        assert_eq!(median(&[]), None);
        assert_eq!(mean(&[1.0, 2.0, 6.0]), Some(3.0));
    }

    #[test]
    fn learning_curve_accumulates_over_positions() {
        let curve = learning_curve(&[(1, false), (1, true), (2, true), (2, true), (4, false)]);
        assert_eq!(curve.len(), 3);
        close(curve[0].rate, 0.5, 1e-12);
        close(curve[1].cumulative, 0.75, 1e-12);
        assert_eq!(curve[2].position, 4);
        close(curve[2].cumulative, 0.6, 1e-12);
    }
}
