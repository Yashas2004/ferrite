//! Register allocation for the `-O2` backend: linear scan, after Poletto
//! and Sarkar, "Linear Scan Register Allocation" (TOPLAS 1999).
//!
//! 1. Linearize: number every instruction, block by block in layout
//!    order (reverse postorder, the order the backend emits them in), with
//!    each block's terminator taking a number too. Number 0 is the
//!    function's entry, where the parameters and the hidden return
//!    pointer arrive.
//! 2. Live intervals: each vreg gets one interval, from the first point
//!    where it is defined or live to the last point where it is read or
//!    live. A vreg live into a block covers the block from its first
//!    number; one live out of a block covers it to its terminator. The
//!    interval is conservative: it has no holes, so a vreg live in two
//!    separate stretches (say, the two arms of an `if` that both assign
//!    it) occupies its register in between too. Splitting intervals at
//!    their holes, so that one vreg can live in different places over
//!    its lifetime, is a possible future direction.
//! 3. An interval *crosses a call* if a call lies strictly inside it: the
//!    vreg holds a value from before the call that is read after it. Its
//!    register must survive the call.
//! 4. Linear scan: walk the intervals by start, keeping the *active* ones
//!    (those that hold a register at the current point). Intervals that
//!    ended before the current one starts give their registers back. The
//!    current interval takes a free register if there is one; if not, of
//!    it and the active intervals that could give it their register, the
//!    one that ends furthest away is spilled, since it would hold a
//!    register longest. A spilled vreg lives in its own frame slot for its
//!    whole life, as every vreg does in the naive backend.
//!
//! The register pool:
//!
//! - %rbx, %r12, %r13, %r14 and %r15 are callee-saved: a call preserves
//!   them, so any interval may use them, including one that crosses a
//!   call. A function that uses one saves it in its prologue and restores
//!   it in its epilogue.
//! - %r10 is caller-saved: a call may overwrite it, so only intervals
//!   that cross no call may use it. It costs no save and restore, so
//!   those intervals take it first.
//! - %rax, %rcx, %rdx and %r11 are never allocated: the backend uses them
//!   as scratch registers, for operands that live in the frame, division
//!   (`idivq` uses %rax and %rdx), and memory-to-memory copies.
//! - The argument registers (%rdi, %rsi, %rdx, %rcx, %r8, %r9) are never
//!   allocated either. That avoids the *parallel move* problem: setting up
//!   a call means moving every argument into its register at once. If a
//!   vreg could live in, say, %rsi while it was the first argument, then
//!   moving it to %rdi and the second argument to %rsi would have to be
//!   ordered so that no move overwrites a value another move still has to
//!   read, and a cycle (%rdi and %rsi swapped) would need a temporary.
//!   With no vreg in an argument register, the moves can't interfere and
//!   go in any order. The same holds for parameters on entry. The cost is
//!   six registers the allocator can't use.

use std::fmt::Write;

use crate::asm::Reg;
use crate::cfg;
use crate::liveness::{self, Liveness};
use crate::tac::{self, BlockId, Function, Inst, Param, VReg};

/// Registers that calls preserve, in the order the allocator hands them
/// out. Any interval may use them.
pub const CALLEE_SAVED: [Reg; 5] = [Reg::Rbx, Reg::R12, Reg::R13, Reg::R14, Reg::R15];

/// Registers that calls may overwrite. Only intervals that cross no call
/// may use them.
pub const CALLER_SAVED: [Reg; 1] = [Reg::R10];

/// The number of every instruction and terminator.
pub struct Linear {
    /// The blocks in layout order: the ones reachable from the entry, in
    /// reverse postorder.
    pub order: Vec<BlockId>,
    /// Indexed by `BlockId`: the number of the block's first instruction
    /// (or of its terminator, if it has none), and of its terminator.
    /// Unreachable blocks have neither.
    pub first: Vec<Option<usize>>,
    pub last: Vec<Option<usize>>,
    /// The numbers of the `Call` instructions, in order.
    pub calls: Vec<usize>,
}

/// The order the backend lays blocks out in.
pub fn layout(function: &Function) -> Vec<BlockId> {
    cfg::reverse_postorder(function)
}

pub fn linearize(function: &Function) -> Linear {
    let order = layout(function);
    let mut first = vec![None; function.blocks.len()];
    let mut last = vec![None; function.blocks.len()];
    let mut calls = Vec::new();
    // 0 is the entry.
    let mut next = 1;
    for id in &order {
        let block = function.block(*id);
        first[id.0 as usize] = Some(next);
        for inst in &block.insts {
            if let Inst::Call { .. } = inst {
                calls.push(next);
            }
            next += 1;
        }
        last[id.0 as usize] = Some(next);
        next += 1;
    }
    Linear {
        order,
        first,
        last,
        calls,
    }
}

/// The live interval of one vreg: the numbers `start..=end`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Interval {
    pub vreg: VReg,
    pub start: usize,
    pub end: usize,
    /// Does a call lie strictly between `start` and `end`?
    pub crosses_call: bool,
}

/// The live interval of every vreg that appears in the reachable code (or
/// is a parameter), sorted by start, then by vreg.
pub fn intervals(function: &Function, liveness: &Liveness, linear: &Linear) -> Vec<Interval> {
    let mut ranges: Vec<Option<(usize, usize)>> = vec![None; function.vregs.len()];
    let mut extend = |vreg: VReg, point: usize| {
        let range = &mut ranges[vreg.0 as usize];
        *range = match *range {
            None => Some((point, point)),
            Some((start, end)) => Some((start.min(point), end.max(point))),
        };
    };

    for param in &function.params {
        if let Param::Scalar(vreg) = param {
            extend(*vreg, 0);
        }
    }
    if let Some(sret) = function.sret {
        extend(sret, 0);
    }
    for id in &linear.order {
        let index = id.0 as usize;
        let block = function.block(*id);
        let first = linear.first[index].expect("blocks in the order are numbered");
        let last = linear.last[index].expect("blocks in the order are numbered");
        for vreg in &liveness.live_in[index] {
            extend(*vreg, first);
        }
        for vreg in &liveness.live_out[index] {
            extend(*vreg, last);
        }
        for (position, inst) in block.insts.iter().enumerate() {
            let point = first + position;
            if let Some(dst) = cfg::inst_def(inst) {
                extend(dst, point);
            }
            for vreg in cfg::inst_reads(inst) {
                extend(vreg, point);
            }
        }
        if let Some(term) = &block.term {
            for vreg in cfg::term_reads(term) {
                extend(vreg, last);
            }
        }
    }

    let mut result = Vec::new();
    for (index, range) in ranges.iter().enumerate() {
        let Some((start, end)) = *range else {
            continue;
        };
        let mut crosses_call = false;
        for call in &linear.calls {
            if start < *call && *call < end {
                crosses_call = true;
            }
        }
        result.push(Interval {
            vreg: VReg(index as u32),
            start,
            end,
            crosses_call,
        });
    }
    // Already in vreg order; a stable sort keeps it within equal starts.
    result.sort_by_key(|interval| interval.start);
    result
}

/// The function's TAC with every instruction numbered, as the intervals
/// count them.
pub fn print_numbered(function: &Function, linear: &Linear) -> String {
    let mut out = String::new();
    let mut params = Vec::new();
    for param in &function.params {
        if let Param::Scalar(vreg) = param {
            params.push(function.vreg_name(*vreg).to_string());
        }
    }
    if let Some(sret) = function.sret {
        params.push(function.vreg_name(sret).to_string());
    }
    if params.is_empty() {
        let _ = writeln!(out, "{:>4}  entry", 0);
    } else {
        let _ = writeln!(out, "{:>4}  entry: {}", 0, params.join(", "));
    }
    for id in &linear.order {
        let index = id.0 as usize;
        let block = function.block(*id);
        let _ = writeln!(out, "      bb{}:", id.0);
        let first = linear.first[index].expect("numbered");
        for (position, inst) in block.insts.iter().enumerate() {
            let _ = writeln!(
                out,
                "{:>4}    {}",
                first + position,
                tac::print_inst(function, inst)
            );
        }
        if let Some(term) = &block.term {
            let last = linear.last[index].expect("numbered");
            let _ = writeln!(out, "{:>4}    {}", last, tac::print_term(function, term));
        }
    }
    out
}

/// Where a vreg lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Location {
    Reg(Reg),
    /// Spill slot `n`: one 8-byte slot in the frame per spilled vreg.
    Spill(usize),
}

/// The registers the allocator may use. Tests use smaller pools, to force
/// spills.
#[derive(Debug, Clone)]
pub struct Pool {
    pub callee_saved: Vec<Reg>,
    pub caller_saved: Vec<Reg>,
}

impl Pool {
    /// Every register the allocator may use.
    pub fn full() -> Pool {
        Pool {
            callee_saved: CALLEE_SAVED.to_vec(),
            caller_saved: CALLER_SAVED.to_vec(),
        }
    }

    /// The registers `interval` may use, in order of preference:
    /// caller-saved first, since they cost no save and restore.
    fn candidates(&self, interval: &Interval) -> Vec<Reg> {
        let mut regs = Vec::new();
        if !interval.crosses_call {
            regs.extend_from_slice(&self.caller_saved);
        }
        regs.extend_from_slice(&self.callee_saved);
        regs
    }
}

pub struct Allocation {
    /// Indexed by `VReg`; `None` for a vreg that appears nowhere.
    pub locations: Vec<Option<Location>>,
    /// The intervals the allocation was made from (empty for the naive
    /// allocation, which needs none).
    pub intervals: Vec<Interval>,
    pub linear: Option<Linear>,
    pub spill_slots: usize,
    /// The callee-saved registers used, in `CALLEE_SAVED` order: the ones
    /// the function must save and restore.
    pub callee_saved_used: Vec<Reg>,
}

impl Allocation {
    pub fn location(&self, vreg: VReg) -> Location {
        self.locations[vreg.0 as usize].expect("only vregs that appear are asked for")
    }

    /// The `-O2 --no-regalloc` allocation: every vreg in its own frame
    /// slot, numbered like the vregs, as in the naive backend.
    pub fn naive(function: &Function) -> Allocation {
        let mut locations = Vec::new();
        for index in 0..function.vregs.len() {
            locations.push(Some(Location::Spill(index)));
        }
        Allocation {
            locations,
            intervals: Vec::new(),
            linear: None,
            spill_slots: function.vregs.len(),
            callee_saved_used: Vec::new(),
        }
    }
}

/// Allocates registers from `pool` for every vreg of `function`.
pub fn allocate(function: &Function, pool: &Pool) -> Allocation {
    let (linear, intervals) = compute_intervals(function);
    let mut locations: Vec<Option<Location>> = vec![None; function.vregs.len()];
    let mut spill_slots = 0;
    // Indices into `intervals` of the intervals holding a register.
    let mut active: Vec<usize> = Vec::new();

    for current in 0..intervals.len() {
        let interval = intervals[current];

        // Expire the intervals that ended before this one starts. Ending
        // *at* its start is not enough: that point may read the old value
        // and write the new one (`t2 = t1 + 1`), so the two need different
        // registers.
        let mut still_active = Vec::new();
        for index in active {
            if intervals[index].end >= interval.start {
                still_active.push(index);
            }
        }
        active = still_active;

        let candidates = pool.candidates(&interval);
        let mut free = None;
        for reg in &candidates {
            let mut taken = false;
            for index in &active {
                if locations[intervals[*index].vreg.0 as usize] == Some(Location::Reg(*reg)) {
                    taken = true;
                }
            }
            if !taken {
                free = Some(*reg);
                break;
            }
        }
        if let Some(reg) = free {
            locations[interval.vreg.0 as usize] = Some(Location::Reg(reg));
            active.push(current);
            continue;
        }

        // No register is free: spill whichever ends furthest away, of this
        // interval and the active ones holding a register it may use.
        let mut furthest: Option<usize> = None;
        for index in &active {
            let Some(Location::Reg(reg)) = locations[intervals[*index].vreg.0 as usize] else {
                continue;
            };
            if !candidates.contains(&reg) {
                continue;
            }
            let ends_later = match furthest {
                None => true,
                Some(best) => intervals[*index].end > intervals[best].end,
            };
            if ends_later {
                furthest = Some(*index);
            }
        }
        match furthest {
            Some(victim) if intervals[victim].end > interval.end => {
                let victim_vreg = intervals[victim].vreg.0 as usize;
                let reg = locations[victim_vreg];
                locations[victim_vreg] = Some(Location::Spill(spill_slots));
                spill_slots += 1;
                locations[interval.vreg.0 as usize] = reg;
                let mut still_active = Vec::new();
                for index in active {
                    if index != victim {
                        still_active.push(index);
                    }
                }
                active = still_active;
                active.push(current);
            }
            _ => {
                locations[interval.vreg.0 as usize] = Some(Location::Spill(spill_slots));
                spill_slots += 1;
            }
        }
    }

    let mut callee_saved_used = Vec::new();
    for reg in CALLEE_SAVED {
        if locations.contains(&Some(Location::Reg(reg))) {
            callee_saved_used.push(reg);
        }
    }
    Allocation {
        locations,
        intervals,
        linear: Some(linear),
        spill_slots,
        callee_saved_used,
    }
}

/// What `--regalloc` prints for a function: its numbered TAC, then every
/// interval with where its vreg lives.
pub fn print_allocation(function: &Function, allocation: &Allocation) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "fn {}", function.name);
    if let Some(linear) = &allocation.linear {
        out.push_str(&print_numbered(function, linear));
    }
    out.push_str("  intervals:\n");
    for interval in &allocation.intervals {
        let range = format!("[{}, {}]", interval.start, interval.end);
        let crosses = if interval.crosses_call {
            "crosses a call"
        } else {
            ""
        };
        let place = match allocation.location(interval.vreg) {
            Location::Reg(reg) => reg.name().to_string(),
            Location::Spill(slot) => format!("spill slot {slot}"),
        };
        let _ = writeln!(
            out,
            "    {:<10} {range:<10} {crosses:<15} -> {place}",
            function.vreg_name(interval.vreg)
        );
    }
    let mut saved = Vec::new();
    for reg in &allocation.callee_saved_used {
        saved.push(reg.name());
    }
    if saved.is_empty() {
        saved.push("none");
    }
    let _ = writeln!(out, "  callee-saved registers used: {}", saved.join(", "));
    let _ = writeln!(out, "  spill slots: {}", allocation.spill_slots);
    out
}

/// Intervals of `function`, computed from scratch.
pub fn compute_intervals(function: &Function) -> (Linear, Vec<Interval>) {
    let liveness = liveness::analyze(function);
    let linear = linearize(function);
    let intervals = intervals(function, &liveness, &linear);
    (linear, intervals)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::tokenize;
    use crate::lower::lower_program;
    use crate::parser::parse_program;
    use crate::simplify;
    use crate::typeck::check_program;

    /// The function `name` of `source`, through every -O2 pass.
    fn optimized(source: &str, name: &str) -> Function {
        let tokens = tokenize(source).unwrap();
        let hir = check_program(&parse_program(&tokens).unwrap()).unwrap();
        for mut function in lower_program(&hir) {
            if function.name == name {
                cfg::optimize(&mut function);
                simplify::optimize(&mut function);
                return function;
            }
        }
        panic!("no function {name}");
    }

    const FIB: &str =
        "fn fib(n: i64) -> i64 { if n < 2 { n } else { fib(n - 1) + fib(n - 2) } }\nfn main() {}";

    /// `name [start, end]`, with `*` for a call-crossing interval.
    fn describe(function: &Function, intervals: &[Interval]) -> Vec<String> {
        let mut out = Vec::new();
        for interval in intervals {
            let star = if interval.crosses_call { "*" } else { "" };
            out.push(format!(
                "{} [{}, {}]{star}",
                function.vreg_name(interval.vreg),
                interval.start,
                interval.end
            ));
        }
        out
    }

    #[test]
    fn fib_is_numbered_in_layout_order() {
        let function = optimized(FIB, "fib");
        let (linear, _) = compute_intervals(&function);
        let expected = "   0  entry: n
      bb0:
   1    branch n < 2 then bb1 else bb2
      bb1:
   2    t1 = n
   3    jump bb3
      bb2:
   4    t2 = n - 1
   5    t3 = call fib(t2)
   6    t4 = n - 2
   7    t5 = call fib(t4)
   8    t1 = t3 + t5
   9    jump bb3
      bb3:
  10    return t1
";
        assert_eq!(print_numbered(&function, &linear), expected);
        assert_eq!(linear.calls, [5, 7]);
    }

    #[test]
    fn fib_intervals() {
        let function = optimized(FIB, "fib");
        let (_, intervals) = compute_intervals(&function);
        // n is read last at 6, after the first call. t1 has no holes: it
        // covers the whole of bb2, both calls included, between its two
        // definitions. A call's arguments end at the call (t2, t4) and its
        // result starts there (t3, t5): neither crosses it.
        assert_eq!(
            describe(&function, &intervals),
            [
                "n [0, 6]*",
                "t1 [2, 10]*",
                "t2 [4, 5]",
                "t3 [5, 8]*",
                "t4 [6, 7]",
                "t5 [7, 8]",
            ]
        );
    }

    #[test]
    fn print_is_a_call_for_intervals() {
        // A runtime routine clobbers the caller-saved registers like any
        // function: a and c live across a print, so they can't use r10.
        let source = "fn f(a: i64) -> i64 {\n\
            let b = a * 2; print(b); let c = a + 1; print(c > 2); a + c }\n\
            fn main() {}";
        let function = optimized(source, "f");
        let (linear, intervals) = compute_intervals(&function);
        assert_eq!(linear.calls, [2, 5]);
        assert_eq!(
            describe(&function, &intervals),
            [
                "a [0, 6]*",
                "b [1, 2]",
                "c [3, 6]*",
                "t3 [4, 5]",
                "ret [6, 7]"
            ]
        );
        let allocation = allocate(&function, &Pool::full());
        for interval in &allocation.intervals {
            if interval.crosses_call {
                let location = allocation.locations[interval.vreg.0 as usize];
                assert_ne!(location, Some(Location::Reg(Reg::R10)));
            }
        }
    }

    /// Every function of `source`, through every -O2 pass.
    fn optimized_all(source: &str) -> Vec<Function> {
        let tokens = tokenize(source).unwrap();
        let mut hir = check_program(&parse_program(&tokens).unwrap()).unwrap();
        crate::fold::fold_program(&mut hir);
        let mut functions = lower_program(&hir);
        for function in &mut functions {
            cfg::optimize(function);
            simplify::optimize(function);
        }
        functions
    }

    /// Every test program and example.
    fn all_programs() -> Vec<(String, String)> {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut programs = Vec::new();
        for dir in ["tests/run", "examples"] {
            let mut paths = Vec::new();
            for entry in std::fs::read_dir(root.join(dir)).unwrap() {
                let path = entry.unwrap().path();
                if path.extension().is_some_and(|ext| ext == "rs") {
                    paths.push(path);
                }
            }
            paths.sort();
            for path in paths {
                let source = std::fs::read_to_string(&path).unwrap();
                programs.push((path.display().to_string(), source));
            }
        }
        programs
    }

    /// Checks the allocator's promises for one function:
    ///
    /// - Every vreg that appears has a location, and every register used
    ///   is in the pool.
    /// - Two intervals that overlap never share a register.
    /// - Independently of the intervals: at every instruction, the vregs
    ///   it reads, the one it writes and the ones live after it are in
    ///   different registers.
    /// - An interval that crosses a call never gets a caller-saved
    ///   register.
    fn check_allocation(function: &Function, allocation: &Allocation, pool: &Pool) {
        let name = &function.name;
        let reg_of = |vreg: VReg| match allocation.location(vreg) {
            Location::Reg(reg) => Some(reg),
            Location::Spill(_) => None,
        };
        for interval in &allocation.intervals {
            if let Some(reg) = reg_of(interval.vreg) {
                assert!(
                    pool.callee_saved.contains(&reg) || pool.caller_saved.contains(&reg),
                    "{name}: {reg:?} is not in the pool"
                );
                if interval.crosses_call {
                    assert!(
                        !pool.caller_saved.contains(&reg),
                        "{name}: {} crosses a call but is in {reg:?}",
                        function.vreg_name(interval.vreg)
                    );
                }
            }
        }
        let intervals = &allocation.intervals;
        for i in 0..intervals.len() {
            for j in i + 1..intervals.len() {
                let (a, b) = (intervals[i], intervals[j]);
                let overlap = a.start <= b.end && b.start <= a.end;
                if overlap && reg_of(a.vreg).is_some() && reg_of(a.vreg) == reg_of(b.vreg) {
                    panic!(
                        "{name}: {} {a:?} and {} {b:?} share {:?}",
                        function.vreg_name(a.vreg),
                        function.vreg_name(b.vreg),
                        reg_of(a.vreg)
                    );
                }
            }
        }

        let liveness = liveness::analyze(function);
        for id in layout(function) {
            let block = function.block(id);
            let after = liveness::live_after(function, &liveness, id);
            for (position, inst) in block.insts.iter().enumerate() {
                let mut together = after[position].clone();
                for vreg in cfg::inst_reads(inst) {
                    together.insert(vreg);
                }
                if let Some(dst) = cfg::inst_def(inst) {
                    together.insert(dst);
                }
                let mut seen: Vec<(Reg, VReg)> = Vec::new();
                for vreg in &together {
                    let Some(reg) = reg_of(*vreg) else {
                        continue;
                    };
                    for (other_reg, other) in &seen {
                        assert!(
                            *other_reg != reg,
                            "{name}: {} and {} are both live at `{}` and share {reg:?}",
                            function.vreg_name(*other),
                            function.vreg_name(*vreg),
                            tac::print_inst(function, inst)
                        );
                    }
                    seen.push((reg, *vreg));
                }
            }
        }
    }

    fn pools() -> Vec<Pool> {
        vec![
            Pool::full(),
            Pool {
                callee_saved: vec![Reg::Rbx],
                caller_saved: vec![Reg::R10],
            },
            Pool {
                callee_saved: vec![Reg::Rbx, Reg::R12],
                caller_saved: Vec::new(),
            },
            Pool {
                callee_saved: Vec::new(),
                caller_saved: vec![Reg::R10],
            },
        ]
    }

    #[test]
    fn no_two_live_vregs_share_a_register() {
        let mut spills = 0;
        for (path, source) in all_programs() {
            for function in optimized_all(&source) {
                for pool in pools() {
                    let allocation = allocate(&function, &pool);
                    spills += allocation.spill_slots;
                    let result = std::panic::catch_unwind(|| {
                        check_allocation(&function, &allocation, &pool)
                    });
                    if result.is_err() {
                        panic!("{path}, pool {pool:?}");
                    }
                }
            }
        }
        // The small pools must have forced spills, or the check proved
        // little.
        assert!(spills > 50, "only {spills} spills");
    }

    #[test]
    fn fib_allocation() {
        let function = optimized(FIB, "fib");
        let allocation = allocate(&function, &Pool::full());
        let printed = print_allocation(&function, &allocation);
        let expected_tail = "  intervals:
    n          [0, 6]     crosses a call  -> %rbx
    t1         [2, 10]    crosses a call  -> %r12
    t2         [4, 5]                     -> %r10
    t3         [5, 8]     crosses a call  -> %r13
    t4         [6, 7]                     -> %r10
    t5         [7, 8]                     -> %rbx
  callee-saved registers used: %rbx, %r12, %r13
  spill slots: 0
";
        assert!(printed.ends_with(expected_tail), "{printed}");
    }

    #[test]
    fn call_crossing_intervals_never_get_r10() {
        // a is read after the call to g; x is g's result.
        let source = "fn g() -> i64 { 1 }\n\
                      fn f(a: i64) -> i64 { let x = g(); a + x }\n\
                      fn main() {}";
        let function = optimized(source, "f");
        let a = VReg(0);
        assert_eq!(function.vreg_name(a), "a");
        let x = VReg(1);
        assert_eq!(function.vreg_name(x), "x");

        // With only %r10, a must be spilled although %r10 is free when a
        // starts; x, which crosses nothing, gets it.
        let only_r10 = Pool {
            callee_saved: Vec::new(),
            caller_saved: vec![Reg::R10],
        };
        let allocation = allocate(&function, &only_r10);
        assert_eq!(allocation.location(a), Location::Spill(0));
        assert_eq!(allocation.location(x), Location::Reg(Reg::R10));

        // With the full pool, a goes to a callee-saved register, and x
        // still prefers %r10, which costs no save.
        let allocation = allocate(&function, &Pool::full());
        assert_eq!(allocation.location(a), Location::Reg(Reg::Rbx));
        assert_eq!(allocation.location(x), Location::Reg(Reg::R10));
    }

    #[test]
    fn spilling_picks_the_interval_that_ends_furthest_away() {
        // 0 entry: a
        // 1 x = a + 1      a [0, 4]   x [1, 3]
        // 2 y = a + 2      y [2, 3]
        // 3 z = y + x      z [3, 4]
        // 4 ret = z + a    ret [4, 5]
        // 5 return ret
        let source = "fn f(a: i64) -> i64 { let x = a + 1; let y = a + 2; let z = y + x; z + a }\n\
                      fn main() {}";
        let function = optimized(source, "f");
        let two = Pool {
            callee_saved: vec![Reg::Rbx, Reg::R12],
            caller_saved: Vec::new(),
        };
        let allocation = allocate(&function, &two);
        let mut assigned = Vec::new();
        for interval in &allocation.intervals {
            let place = match allocation.location(interval.vreg) {
                Location::Reg(reg) => reg.name().to_string(),
                Location::Spill(slot) => format!("spill {slot}"),
            };
            assigned.push(format!(
                "{} [{}, {}] {place}",
                function.vreg_name(interval.vreg),
                interval.start,
                interval.end
            ));
        }
        // a and x take both registers. At y, a ends furthest (4, against
        // y's 3), so a is spilled and y takes its register. At z, x and y
        // both end at 3, before z's 4: z itself is spilled. At ret, x and
        // y have expired.
        assert_eq!(
            assigned,
            [
                "a [0, 4] spill 0",
                "x [1, 3] %r12",
                "y [2, 3] %rbx",
                "z [3, 4] spill 1",
                "ret [4, 5] %rbx",
            ]
        );
        check_allocation(&function, &allocation, &two);
    }

    #[test]
    fn a_value_used_after_a_loop_covers_the_whole_loop() {
        let source = "fn f(a: i64) -> i64 {\n\
                          let b = a * 3;\n\
                          let mut i = 0;\n\
                          while i < a { i = i + 1; }\n\
                          b + i\n\
                      }\nfn main() {}";
        let function = optimized(source, "f");
        let (linear, intervals) = compute_intervals(&function);
        let numbered = print_numbered(&function, &linear);
        let mut b_interval = None;
        for interval in &intervals {
            if function.vreg_name(interval.vreg) == "b" {
                b_interval = Some(*interval);
            }
        }
        let b = b_interval.expect("b has an interval");
        // b is defined first, at 1, and read in the last instruction:
        // every point of the loop lies inside its interval.
        let last_point = linear.last[linear.order.last().unwrap().0 as usize].unwrap();
        assert_eq!((b.start, b.end), (1, last_point - 1), "{numbered}");
        assert!(!b.crosses_call);
    }
}
