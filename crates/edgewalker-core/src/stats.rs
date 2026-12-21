//! Latency statistics for the link benchmark (synthetic data only).

#[derive(Default, Debug, Clone)]
pub struct LatencyStats {
    samples_us: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Summary {
    pub n: usize,
    pub min_ms: f64,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub p99_ms: f64,
    pub max_ms: f64,
    pub mean_ms: f64,
    /// Standard deviation (jitter).
    pub stddev_ms: f64,
}

impl LatencyStats {
    pub fn add_us(&mut self, us: u32) {
        self.samples_us.push(us);
    }
    pub fn len(&self) -> usize {
        self.samples_us.len()
    }
    pub fn is_empty(&self) -> bool {
        self.samples_us.is_empty()
    }
    pub fn summary(&self) -> Option<Summary> {
        if self.samples_us.is_empty() {
            return None;
        }
        let mut v = self.samples_us.clone();
        v.sort_unstable();
        let pct = |p: f64| v[(((v.len() - 1) as f64) * p).round() as usize] as f64 / 1000.0;
        let mean = v.iter().map(|&x| x as f64).sum::<f64>() / v.len() as f64;
        let var = v.iter().map(|&x| (x as f64 - mean).powi(2)).sum::<f64>() / v.len() as f64;
        Some(Summary {
            n: v.len(),
            min_ms: v[0] as f64 / 1000.0,
            p50_ms: pct(0.5),
            p95_ms: pct(0.95),
            p99_ms: pct(0.99),
            max_ms: *v.last().unwrap() as f64 / 1000.0,
            mean_ms: mean / 1000.0,
            stddev_ms: var.sqrt() / 1000.0,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn percentiles() {
        let mut s = LatencyStats::default();
        for i in 1..=100 {
            s.add_us(i * 1000);
        }
        let m = s.summary().unwrap();
        assert_eq!(m.n, 100);
        assert_eq!(m.min_ms, 1.0);
        assert_eq!(m.p50_ms, 51.0);
        assert_eq!(m.p95_ms, 95.0);
        assert_eq!(m.max_ms, 100.0);
    }
}
