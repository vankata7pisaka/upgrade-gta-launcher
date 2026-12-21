//! Frame-time budget counter (A71 overflow for B92): the tick's own cost, against the 0.3 ms
//! budget (blueprint §4.3). `revived.log` gets one line per window; B94 reads them.

/// The tick's budget, µs.
pub const BUDGET_US: f64 = 300.0;

#[derive(Default, Clone, Debug)]
pub struct Budget {
    count: u64,
    sum_us: f64,
    max_us: f64,
    over: u64,
}

/// One window's figures.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BudgetReport {
    pub ticks: u64,
    pub avg_us: f64,
    pub max_us: f64,
    /// Ticks over [`BUDGET_US`].
    pub over: u64,
}

impl BudgetReport {
    pub fn line(&self) -> String {
        format!(
            "budget: {} ticks, avg {:.1} us, max {:.1} us, {} over {:.0} us ({})",
            self.ticks,
            self.avg_us,
            self.max_us,
            self.over,
            BUDGET_US,
            if self.avg_us <= BUDGET_US { "held" } else { "NOT held" }
        )
    }
}

impl Budget {
    pub fn record(&mut self, us: f64) {
        self.count += 1;
        self.sum_us += us;
        self.max_us = self.max_us.max(us);
        if us > BUDGET_US {
            self.over += 1;
        }
    }

    /// The window so far, and a fresh window. `None` if no tick was recorded.
    pub fn take(&mut self) -> Option<BudgetReport> {
        if self.count == 0 {
            return None;
        }
        let r = BudgetReport { ticks: self.count, avg_us: self.sum_us / self.count as f64, max_us: self.max_us, over: self.over };
        *self = Budget::default();
        Some(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_figures_and_reset() {
        let mut b = Budget::default();
        assert!(b.take().is_none());
        for us in [100.0, 200.0, 450.0] {
            b.record(us);
        }
        let r = b.take().unwrap();
        assert_eq!((r.ticks, r.over), (3, 1));
        assert!((r.avg_us - 250.0).abs() < 1e-9 && r.max_us == 450.0);
        assert!(r.line().contains("held"));
        assert!(b.take().is_none());
    }
}
