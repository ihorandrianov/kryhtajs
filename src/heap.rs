//! Logical heap accounting: deterministic, platform-independent cost model.

pub const OBJECT_BASE: u64 = 64;
pub const ENV_BASE: u64 = 32;
pub const CONT_BASE: u64 = 64;
pub const HANDLER_BASE: u64 = 64;
/// Per array or tuple element, field, map key or value, env binding,
/// cont done-vec element, bound arg.
pub const PER_ENTRY: u64 = 16;
/// Plus the string's UTF-8 byte length.
pub const STRING_BASE: u64 = 16;

/// Cumulative counters sampled from the interpreter. All monotonically
/// increasing, so deltas against a snapshot never underflow.
#[derive(Debug, Clone, Copy)]
pub struct HeapCounters {
    pub obj_allocs: u64,
    pub env_allocs: u64,
    pub cont_allocs: u64,
    pub handler_allocs: u64,
    pub string_bytes: u64,
    pub growth_bytes: u64,
}

/// Logical live-heap meter. Exact at every GC (the mark phase sums the
/// cost of everything it marks); between GCs the estimate adds weighted
/// allocation deltas — it counts garbage, so it is strictly conservative.
#[derive(Debug, Clone)]
pub struct HeapMeter {
    /// None = unlimited (default).
    pub limit: Option<u64>,
    /// Exact live bytes computed by the last GC (pinned strings included). After
    /// a restore, the estimate that the snapshot has, until the next GC.
    pub live_at_gc: u64,
    snap: HeapCounters,
}

impl HeapMeter {
    pub fn new() -> Self {
        Self {
            limit: None,
            live_at_gc: 0,
            snap: HeapCounters {
                obj_allocs: 0,
                env_allocs: 0,
                cont_allocs: 0,
                handler_allocs: 0,
                string_bytes: 0,
                growth_bytes: 0,
            },
        }
    }

    pub fn estimate(&self, c: &HeapCounters) -> u64 {
        self.live_at_gc
            + (c.obj_allocs - self.snap.obj_allocs) * OBJECT_BASE
            + (c.env_allocs - self.snap.env_allocs) * ENV_BASE
            + (c.cont_allocs - self.snap.cont_allocs) * CONT_BASE
            + (c.handler_allocs - self.snap.handler_allocs) * HANDLER_BASE
            + (c.string_bytes - self.snap.string_bytes)
            + (c.growth_bytes - self.snap.growth_bytes)
    }

    pub fn over_limit(&self, c: &HeapCounters) -> bool {
        match self.limit {
            Some(limit) => self.estimate(c) > limit,
            None => false,
        }
    }

    pub fn rebaseline(&mut self, live: u64, c: &HeapCounters) {
        self.live_at_gc = live;
        self.snap = *c;
    }
}

impl Default for HeapMeter {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod heap_tests {
    use super::*;

    fn counters(objs: u64, strs: u64) -> HeapCounters {
        HeapCounters {
            obj_allocs: objs,
            env_allocs: 0,
            cont_allocs: 0,
            handler_allocs: 0,
            string_bytes: strs,
            growth_bytes: 0,
        }
    }

    #[test]
    fn estimate_is_live_plus_weighted_deltas() {
        let mut m = HeapMeter::new();
        m.rebaseline(1000, &counters(10, 100));
        assert_eq!(m.estimate(&counters(10, 100)), 1000);
        // 3 new objects and 50 new string bytes since the baseline.
        assert_eq!(m.estimate(&counters(13, 150)), 1000 + 3 * OBJECT_BASE + 50);
    }

    #[test]
    fn over_limit_requires_a_limit() {
        let mut m = HeapMeter::new();
        m.rebaseline(1000, &counters(0, 0));
        assert!(!m.over_limit(&counters(100, 0)), "no limit set");
        m.limit = Some(500);
        assert!(m.over_limit(&counters(0, 0)));
        m.limit = Some(2000);
        assert!(!m.over_limit(&counters(0, 0)));
    }
}
