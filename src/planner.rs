//! The memory planner. It is a pure function: it reads a snapshot and
//! returns a decision. The scheduler does the actions.

/// The state of one engine, as the planner sees it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Res {
    Unloaded,
    Loading,
    Idle,
    Busy,
    Stopping,
}

#[derive(Clone, Debug)]
pub struct EngineView {
    /// The configured cost or the highest footprint seen, the larger of the two.
    pub cost_mb: u64,
    pub res: Res,
}

#[derive(Clone, Debug)]
pub struct Mem {
    pub budget_mb: u64,
    pub headroom_mb: u64,
    /// The memory that the system can give now. `None` = not known.
    pub available_mb: Option<u64>,
    pub pressure: u32,
    /// The hub does not load engines at or above this pressure level.
    pub refuse_at: u32,
}

#[derive(PartialEq, Debug)]
pub enum Plan {
    /// Start the engine now.
    Load,
    /// Do nothing now. Ask again later.
    Wait(&'static str),
    /// The engine can never load with this config.
    Never(&'static str),
}

/// Decides how to make the engine `target` resident.
pub fn plan(target: usize, engines: &[EngineView], mem: &Mem) -> Plan {
    let cost = engines[target].cost_mb;
    if cost > mem.budget_mb {
        return Plan::Never("the cost of the engine is above the memory budget");
    }
    if mem.pressure >= mem.refuse_at {
        return Plan::Wait("memory pressure is critical");
    }
    let others = || engines.iter().enumerate().filter(|(i, _)| *i != target);
    // An engine that stops still holds its memory.
    if others().any(|(_, e)| e.res == Res::Stopping) {
        return Plan::Wait("an engine is stopping");
    }
    // The hub never evicts an engine. A load that does not fit waits.
    let held: u64 = others().filter(|(_, e)| e.res != Res::Unloaded).map(|(_, e)| e.cost_mb).sum();
    if held + cost > mem.budget_mb {
        return Plan::Wait("the resident engines use the memory budget");
    }
    if mem.available_mb.is_some_and(|a| a < cost + mem.headroom_mb) {
        return Plan::Wait("the system does not have enough available memory");
    }
    Plan::Load
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL: usize = 0;
    const NANO: usize = 1;

    /// The two engines of the M1: Cohere Full (2600 MB) and Cohere Nano Core ML (300 MB).
    fn m1(full: Res, nano: Res) -> Vec<EngineView> {
        vec![EngineView { cost_mb: 2600, res: full }, EngineView { cost_mb: 300, res: nano }]
    }

    fn mem(budget_mb: u64) -> Mem {
        Mem { budget_mb, headroom_mb: 400, available_mb: Some(8000), pressure: 1, refuse_at: 4 }
    }

    #[test]
    fn an_engine_loads_when_it_fits() {
        let e = m1(Res::Unloaded, Res::Unloaded);
        assert_eq!(plan(FULL, &e, &mem(5200)), Plan::Load);
        assert_eq!(plan(NANO, &e, &mem(5200)), Plan::Load);
    }

    #[test]
    fn full_and_nano_fit_together() {
        assert_eq!(plan(FULL, &m1(Res::Unloaded, Res::Idle), &mem(5200)), Plan::Load);
        assert_eq!(plan(NANO, &m1(Res::Busy, Res::Unloaded), &mem(5200)), Plan::Load);
    }

    #[test]
    fn the_planner_waits_for_an_engine_that_stops() {
        let e = m1(Res::Unloaded, Res::Stopping);
        assert!(matches!(plan(FULL, &e, &mem(5200)), Plan::Wait(_)));
    }

    #[test]
    fn a_load_above_the_free_budget_waits() {
        // Budget 2800: Full (2600) and Nano (300) do not fit together. No engine is evicted.
        let e = m1(Res::Unloaded, Res::Idle);
        assert_eq!(plan(FULL, &e, &mem(2800)), Plan::Wait("the resident engines use the memory budget"));
    }

    #[test]
    fn an_engine_above_the_budget_never_loads() {
        let e = m1(Res::Unloaded, Res::Unloaded);
        assert!(matches!(plan(FULL, &e, &mem(2000)), Plan::Never(_)));
    }

    #[test]
    fn low_available_memory_blocks_a_load() {
        let mut m = mem(5200);
        m.available_mb = Some(2000); // Full needs 2600 + 400
        let e = m1(Res::Unloaded, Res::Unloaded);
        assert_eq!(plan(FULL, &e, &m), Plan::Wait("the system does not have enough available memory"));
    }

    #[test]
    fn critical_pressure_blocks_a_load() {
        let mut m = mem(5200);
        m.pressure = 4;
        let e = m1(Res::Unloaded, Res::Unloaded);
        assert!(matches!(plan(FULL, &e, &m), Plan::Wait(_)));
    }
}
