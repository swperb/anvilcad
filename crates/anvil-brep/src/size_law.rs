//! How a variable fillet's radius or chamfer's distance changes along its run.
//!
//! The size is set at stations: points of the run's edges, each a fraction of its edge's
//! length from the edge's start vertex. Between stations it is interpolated by length along
//! the run, straight (linearly) or smoothly (a monotone piecewise cubic, which has a
//! continuous slope and never overshoots its stations). The behaviour is specified in
//! `docs/re/variable-size-blends.md`.

use crate::topo::EdgeId;
use crate::{KernelError, Result};

/// A size set at one point of a run.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Station {
    /// The edge the station lies on.
    pub edge: EdgeId,
    /// How far along the edge, as a fraction of its length from its start vertex (0 and 1
    /// are its vertices).
    pub at: f64,
    /// The fillet's radius, or the chamfer's distance, there.
    pub size: f64,
    /// A two-distance chamfer's second distance there, when it is not the blend's own.
    pub other: Option<f64>,
}

/// How the size goes from one station to the next.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Transition {
    /// Linearly with length.
    #[default]
    Straight,
    /// Along a monotone cubic with a continuous slope through every station.
    Smooth,
}

/// A variable blend's sizes along its run.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SizeLaw {
    pub stations: Vec<Station>,
    pub transition: Transition,
}

/// One channel of a law laid out along a run's length: values at knots, and the slope
/// there.
#[derive(Debug, Clone)]
struct Channel {
    xs: Vec<f64>,
    ys: Vec<f64>,
    slopes: Vec<f64>,
}

impl Channel {
    fn new(xs: Vec<f64>, ys: Vec<f64>, smooth: bool) -> Channel {
        let n = xs.len();
        let d: Vec<f64> =
            (0..n.saturating_sub(1)).map(|k| (ys[k + 1] - ys[k]) / (xs[k + 1] - xs[k])).collect();
        let slopes = if !smooth || n < 3 {
            Vec::new()
        } else {
            // Fritsch and Carlson's slopes: zero where the data turns, otherwise a weighted
            // harmonic mean of the neighbouring secants, which keeps each piece monotone.
            (0..n)
                .map(|k| {
                    if k == 0 {
                        d[0]
                    } else if k == n - 1 {
                        d[n - 2]
                    } else {
                        let (d0, d1) = (d[k - 1], d[k]);
                        if d0 * d1 <= 0.0 {
                            0.0
                        } else {
                            let (h0, h1) = (xs[k] - xs[k - 1], xs[k + 1] - xs[k]);
                            let (w1, w2) = (2.0 * h1 + h0, h1 + 2.0 * h0);
                            (w1 + w2) / (w1 / d0 + w2 / d1)
                        }
                    }
                })
                .collect()
        };
        Channel { xs, ys, slopes }
    }

    /// The value at `x`, held at the end values beyond the knots.
    fn eval(&self, x: f64) -> f64 {
        let n = self.xs.len();
        if n == 1 || x <= self.xs[0] {
            return self.ys[0];
        }
        if x >= self.xs[n - 1] {
            return self.ys[n - 1];
        }
        let k = self.xs.partition_point(|v| *v <= x).clamp(1, n - 1) - 1;
        let (x0, x1, y0, y1) = (self.xs[k], self.xs[k + 1], self.ys[k], self.ys[k + 1]);
        let h = x1 - x0;
        let s = (x - x0) / h;
        if self.slopes.is_empty() {
            return y0 + (y1 - y0) * s;
        }
        let (m0, m1) = (self.slopes[k] * h, self.slopes[k + 1] * h);
        let (s2, s3) = (s * s, s * s * s);
        y0 * (2.0 * s3 - 3.0 * s2 + 1.0)
            + m0 * (s3 - 2.0 * s2 + s)
            + y1 * (3.0 * s2 - 2.0 * s3)
            + m1 * (s3 - s2)
    }
}

/// A law laid out along a run of length `length`: the size and the second distance as
/// functions of length along it.
#[derive(Debug, Clone)]
pub(crate) struct RunLaw {
    size: Channel,
    other: Channel,
    /// A closed run's length: positions wrap round it.
    period: Option<f64>,
    /// Where the stations lie along the run, where the size's slope may jump.
    pub(crate) knots: Vec<f64>,
}

impl RunLaw {
    /// Lays out stations already placed along a run of length `length` (closed when
    /// `closed`), each as its length along the run, its size and its second distance.
    pub(crate) fn new(
        mut placed: Vec<(f64, f64, f64)>,
        length: f64,
        closed: bool,
        smooth: bool,
    ) -> Result<RunLaw> {
        if placed.is_empty() {
            return Err(KernelError::InvalidInput(
                "a variable blend needs a size at one point at least".into(),
            ));
        }
        placed.sort_by(|a, b| a.0.total_cmp(&b.0));
        // Stations at the same place (a vertex shared by two edges, or a closed run's
        // start and end) count once; they must agree.
        let tol = 1e-9 * length.max(1.0);
        let mut merged: Vec<(f64, f64, f64)> = Vec::new();
        for p in placed {
            let p = if closed && length - p.0 < tol { (0.0, p.1, p.2) } else { p };
            if let Some(q) = merged.iter().find(|q| (q.0 - p.0).abs() < tol) {
                if (q.1 - p.1).abs() > 1e-12 * q.1.abs().max(1.0)
                    || (q.2 - p.2).abs() > 1e-12 * q.2.abs().max(1.0)
                {
                    return Err(KernelError::InvalidInput(
                        "two sizes are set at the same point of the edges; give it one size".into(),
                    ));
                }
                continue;
            }
            merged.push(p);
        }
        merged.sort_by(|a, b| a.0.total_cmp(&b.0));
        let knots: Vec<f64> = merged.iter().map(|p| p.0).collect();
        let (mut xs, mut ys, mut os): (Vec<f64>, Vec<f64>, Vec<f64>) = (Vec::new(), Vec::new(), Vec::new());
        if closed && merged.len() > 1 {
            // Wrapped copies either side, so the pieces across the start join up.
            for shift in [-length, 0.0, length] {
                for p in &merged {
                    xs.push(p.0 + shift);
                    ys.push(p.1);
                    os.push(p.2);
                }
            }
        } else {
            for p in &merged {
                xs.push(p.0);
                ys.push(p.1);
                os.push(p.2);
            }
        }
        Ok(RunLaw {
            size: Channel::new(xs.clone(), ys, smooth),
            other: Channel::new(xs, os, smooth),
            period: (closed && merged.len() > 1).then_some(length),
            knots,
        })
    }

    /// The size and the second distance at length `x` along the run.
    pub(crate) fn at(&self, x: f64) -> (f64, f64) {
        let x = match self.period {
            Some(p) => x.rem_euclid(p),
            None => x,
        };
        (self.size.eval(x), self.other.eval(x))
    }

    /// The largest size and second distance anywhere.
    pub(crate) fn largest(&self) -> (f64, f64) {
        let max = |c: &Channel| c.ys.iter().copied().fold(0.0, f64::max);
        (max(&self.size), max(&self.other))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn straight_and_smooth_through_their_stations() {
        let placed = vec![(0.0, 1.0, 2.0), (4.0, 3.0, 2.0), (10.0, 2.0, 2.0)];
        let s = RunLaw::new(placed.clone(), 10.0, false, false).expect("law");
        assert_eq!(s.at(2.0), (2.0, 2.0));
        assert_eq!(s.at(7.0), (2.5, 2.0));
        assert_eq!(s.at(-1.0).0, 1.0);
        assert_eq!(s.at(11.0).0, 2.0);
        let m = RunLaw::new(placed, 10.0, false, true).expect("law");
        for (x, y) in [(0.0, 1.0), (4.0, 3.0), (10.0, 2.0)] {
            assert!((m.at(x).0 - y).abs() < 1e-12);
        }
        // Monotone: never above the peak station or below the lower neighbour.
        for k in 0..=100 {
            let v = m.at(k as f64 / 10.0).0;
            assert!((1.0 - 1e-12..=3.0 + 1e-12).contains(&v), "{v}");
        }
        // The slope is continuous at the middle station (zero there, a turning point).
        let h = 1e-6;
        assert!(((m.at(4.0 + h).0 - m.at(4.0 - h).0) / (2.0 * h)).abs() < 1e-5);
    }

    #[test]
    fn closed_runs_wrap() {
        let placed = vec![(0.0, 1.0, 0.0), (5.0, 2.0, 0.0)];
        let s = RunLaw::new(placed, 10.0, true, false).expect("law");
        assert!((s.at(7.5).0 - 1.5).abs() < 1e-12);
        assert!((s.at(-2.5).0 - 1.5).abs() < 1e-12);
        assert!((s.at(10.0).0 - 1.0).abs() < 1e-12);
    }

    #[test]
    fn disagreeing_sizes_at_one_point_are_refused() {
        assert!(RunLaw::new(vec![(5.0, 1.0, 0.0), (5.0, 2.0, 0.0)], 10.0, false, false).is_err());
        assert!(RunLaw::new(vec![(5.0, 1.0, 0.0), (5.0, 1.0, 0.0)], 10.0, false, false).is_ok());
    }
}
