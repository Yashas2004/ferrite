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

use std::fmt::Write;

use crate::cfg;
use crate::liveness::{self, Liveness};
use crate::tac::{self, BlockId, Function, Inst, Param, VReg};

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
    let _ = writeln!(out, "{:>4}  entry: {}", 0, params.join(", "));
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
