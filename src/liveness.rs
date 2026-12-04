//! Liveness analysis on TAC: which vregs hold a value that may still be
//! read.
//!
//! A vreg is *live* at a point if some path from that point reads it
//! before writing it. This is the classic backward dataflow problem:
//!
//! - `uses[B]`: the vregs B reads before any write to them in B.
//! - `defs[B]`: the vregs B writes.
//! - `live_out[B]` = the union of `live_in[S]` over B's successors S.
//! - `live_in[B]` = `uses[B]` ∪ (`live_out[B]` − `defs[B]`).
//!
//! The equations are solved by iterating until nothing changes. Blocks
//! are processed in postorder, so that a block's successors (other than
//! along back edges) are done before it, and a worklist revisits only the
//! predecessors of blocks whose `live_in` grew.
//!
//! Within a block, `live_after` walks backwards from `live_out` to give
//! the set live after each instruction, which the passes in `simplify.rs`
//! and the interval builder in `regalloc.rs` use.

use std::collections::{BTreeSet, VecDeque};
use std::fmt::Write;

use crate::cfg;
use crate::tac::{self, BlockId, Function, VReg};

/// A set of vregs, ordered for stable printing.
pub type VRegSet = BTreeSet<VReg>;

pub struct Liveness {
    /// Indexed by `BlockId`. Only the solver and the tests read `uses`
    /// and `defs`; they are kept for inspecting the analysis.
    #[allow(dead_code)]
    pub uses: Vec<VRegSet>,
    #[allow(dead_code)]
    pub defs: Vec<VRegSet>,
    pub live_in: Vec<VRegSet>,
    pub live_out: Vec<VRegSet>,
}

pub fn analyze(function: &Function) -> Liveness {
    let count = function.blocks.len();
    let mut uses = Vec::new();
    let mut defs = Vec::new();
    for block in &function.blocks {
        let mut block_uses = VRegSet::new();
        let mut block_defs = VRegSet::new();
        for inst in &block.insts {
            for vreg in cfg::inst_reads(inst) {
                if !block_defs.contains(&vreg) {
                    block_uses.insert(vreg);
                }
            }
            if let Some(dst) = cfg::inst_def(inst) {
                block_defs.insert(dst);
            }
        }
        if let Some(term) = &block.term {
            for vreg in cfg::term_reads(term) {
                if !block_defs.contains(&vreg) {
                    block_uses.insert(vreg);
                }
            }
        }
        uses.push(block_uses);
        defs.push(block_defs);
    }

    let graph = cfg::analyze(function);
    let mut live_in = vec![VRegSet::new(); count];
    let mut live_out = vec![VRegSet::new(); count];

    // Postorder: the reverse of reverse postorder. Blocks the entry can't
    // reach come last; they don't matter, but are kept well defined.
    let mut order = cfg::reverse_postorder(function);
    order.reverse();
    let mut queued = vec![false; count];
    for id in &order {
        queued[id.0 as usize] = true;
    }
    for index in 0..count {
        if !queued[index] {
            order.push(BlockId(index as u32));
            queued[index] = true;
        }
    }
    let mut worklist: VecDeque<BlockId> = order.into_iter().collect();

    while let Some(id) = worklist.pop_front() {
        let index = id.0 as usize;
        queued[index] = false;

        let mut out = VRegSet::new();
        for succ in &graph.succs[index] {
            for vreg in &live_in[succ.0 as usize] {
                out.insert(*vreg);
            }
        }
        let mut new_in = uses[index].clone();
        for vreg in &out {
            if !defs[index].contains(vreg) {
                new_in.insert(*vreg);
            }
        }
        live_out[index] = out;

        if new_in != live_in[index] {
            live_in[index] = new_in;
            for pred in &graph.preds[index] {
                if !queued[pred.0 as usize] {
                    queued[pred.0 as usize] = true;
                    worklist.push_back(*pred);
                }
            }
        }
    }

    Liveness {
        uses,
        defs,
        live_in,
        live_out,
    }
}

/// The vregs live right after each instruction of block `id`: entry `i`
/// is the set after instruction `i`, and the last entry (one past the
/// instructions) is the set after the terminator, which is `live_out`.
pub fn live_after(function: &Function, liveness: &Liveness, id: BlockId) -> Vec<VRegSet> {
    let block = function.block(id);
    let mut after = vec![VRegSet::new(); block.insts.len() + 1];
    let mut live = liveness.live_out[id.0 as usize].clone();
    after[block.insts.len()] = live.clone();
    if let Some(term) = &block.term {
        for vreg in cfg::term_reads(term) {
            live.insert(vreg);
        }
    }
    let mut index = block.insts.len();
    while index > 0 {
        index -= 1;
        after[index] = live.clone();
        let inst = &block.insts[index];
        if let Some(dst) = cfg::inst_def(inst) {
            live.remove(&dst);
        }
        for vreg in cfg::inst_reads(inst) {
            live.insert(vreg);
        }
    }
    after
}

/// `{a, t1}`
pub fn print_set(function: &Function, set: &VRegSet) -> String {
    let mut names = Vec::new();
    for vreg in set {
        names.push(function.vreg_name(*vreg).to_string());
    }
    format!("{{{}}}", names.join(", "))
}

/// The function's TAC with liveness: `live_in` and `live_out` on each
/// block header, and the set live after each instruction as a trailing
/// comment. The set after the terminator is the block's `live_out`.
pub fn print_function(function: &Function) -> String {
    let liveness = analyze(function);
    let preds = cfg::analyze(function).preds;
    // Print the plain function, then rebuild it block by block: the
    // header line (signature and slots) comes from `tac::print_function`.
    let plain = tac::print_function(function, &preds);
    let mut out = String::new();
    for line in plain.lines() {
        if line.is_empty() {
            break;
        }
        out.push_str(line);
        out.push('\n');
    }
    for index in 0..function.blocks.len() {
        let id = BlockId(index as u32);
        let block = function.block(id);
        out.push('\n');
        let header = tac::block_header(function, id, &preds);
        let header = header.trim_end();
        let separator = if header.contains('#') { ";" } else { "  #" };
        let _ = writeln!(
            out,
            "{header}{separator} in: {}; out: {}",
            print_set(function, &liveness.live_in[index]),
            print_set(function, &liveness.live_out[index])
        );
        let after = live_after(function, &liveness, id);
        for (position, inst) in block.insts.iter().enumerate() {
            let text = format!("  {}", tac::print_inst(function, inst));
            let _ = writeln!(
                out,
                "{text:<27} # live: {}",
                print_set(function, &after[position])
            );
        }
        if let Some(term) = &block.term {
            let _ = writeln!(out, "  {}", tac::print_term(function, term));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::span::Span;
    use crate::tac::{BinOp, Block, CmpOp, Inst, Operand, Param, Terminator};

    /// A function with vregs a, b, c, d, e (v0..v4); `a` is the parameter.
    fn function(blocks: Vec<Block>) -> Function {
        let mut vregs = Vec::new();
        for name in ["a", "b", "c", "d", "e"] {
            vregs.push(name.to_string());
        }
        Function {
            name: "f".to_string(),
            params: vec![Param::Scalar(VReg(0))],
            sret: None,
            blocks,
            entry: BlockId(0),
            vregs,
            slots: Vec::new(),
        }
    }

    fn block(insts: Vec<Inst>, term: Terminator) -> Block {
        Block {
            insts,
            term: Some(term),
        }
    }

    fn v(index: u32) -> Operand {
        Operand::VReg(VReg(index))
    }

    /// `v[dst] = x + y`
    fn add(dst: u32, x: Operand, y: Operand) -> Inst {
        Inst::BinOp {
            dst: VReg(dst),
            op: BinOp::Add,
            a: x,
            b: y,
            span: Span::new(0, 0),
        }
    }

    fn branch(x: Operand, then_bb: u32, else_bb: u32) -> Terminator {
        Terminator::Branch {
            op: CmpOp::Lt,
            a: x,
            b: Operand::Imm(10),
            then_bb: BlockId(then_bb),
            else_bb: BlockId(else_bb),
        }
    }

    fn set(function: &Function, sets: &[VRegSet]) -> Vec<String> {
        let mut out = Vec::new();
        for set in sets {
            out.push(print_set(function, set));
        }
        out
    }

    #[test]
    fn straight_line() {
        // b = a + 1; c = b + b; return c
        let f = function(vec![block(
            vec![add(1, v(0), Operand::Imm(1)), add(2, v(1), v(1))],
            Terminator::Return(Some(v(2))),
        )]);
        let live = analyze(&f);
        assert_eq!(set(&f, &live.live_in), ["{a}"]);
        assert_eq!(set(&f, &live.live_out), ["{}"]);
        assert_eq!(set(&f, &live.uses), ["{a}"]);
        assert_eq!(set(&f, &live.defs), ["{b, c}"]);
        let after = live_after(&f, &live, BlockId(0));
        assert_eq!(set(&f, &after), ["{b}", "{c}", "{}"]);
    }

    #[test]
    fn diamond() {
        // bb0: b = a + 1; branch a < 10 then bb1 else bb2
        // bb1: c = b + 1; jump bb3
        // bb2: c = a + 2; jump bb3
        // bb3: return c
        let f = function(vec![
            block(vec![add(1, v(0), Operand::Imm(1))], branch(v(0), 1, 2)),
            block(
                vec![add(2, v(1), Operand::Imm(1))],
                Terminator::Jump(BlockId(3)),
            ),
            block(
                vec![add(2, v(0), Operand::Imm(2))],
                Terminator::Jump(BlockId(3)),
            ),
            block(vec![], Terminator::Return(Some(v(2)))),
        ]);
        let live = analyze(&f);
        assert_eq!(set(&f, &live.live_in), ["{a}", "{b}", "{a}", "{c}"]);
        assert_eq!(set(&f, &live.live_out), ["{a, b}", "{c}", "{c}", "{}"]);
    }

    #[test]
    fn a_value_defined_before_a_loop_and_used_after_it_is_live_throughout() {
        // bb0: b = a + 1; jump bb1
        // bb1: branch a < 10 then bb2 else bb3      (loop header)
        // bb2: a = a + 1; jump bb1                  (loop body)
        // bb3: return b
        let f = function(vec![
            block(
                vec![add(1, v(0), Operand::Imm(1))],
                Terminator::Jump(BlockId(1)),
            ),
            block(vec![], branch(v(0), 2, 3)),
            block(
                vec![add(0, v(0), Operand::Imm(1))],
                Terminator::Jump(BlockId(1)),
            ),
            block(vec![], Terminator::Return(Some(v(1)))),
        ]);
        let live = analyze(&f);
        for index in 1..3 {
            assert!(
                live.live_in[index].contains(&VReg(1)),
                "b live into bb{index}"
            );
            assert!(
                live.live_out[index].contains(&VReg(1)),
                "b live out of bb{index}"
            );
        }
        assert_eq!(set(&f, &live.live_in), ["{a}", "{a, b}", "{a, b}", "{b}"]);
        assert_eq!(
            set(&f, &live.live_out),
            ["{a, b}", "{a, b}", "{a, b}", "{}"]
        );
    }

    #[test]
    fn a_value_dead_on_one_branch_only() {
        // bb0: b = a + 1; branch a < 10 then bb1 else bb2
        // bb1: return b
        // bb2: return a
        let f = function(vec![
            block(vec![add(1, v(0), Operand::Imm(1))], branch(v(0), 1, 2)),
            block(vec![], Terminator::Return(Some(v(1)))),
            block(vec![], Terminator::Return(Some(v(0)))),
        ]);
        let live = analyze(&f);
        assert_eq!(set(&f, &live.live_in), ["{a}", "{b}", "{a}"]);
        assert_eq!(set(&f, &live.live_out), ["{a, b}", "{}", "{}"]);
        let after = live_after(&f, &live, BlockId(0));
        assert_eq!(set(&f, &after), ["{a, b}", "{a, b}"]);
    }

    #[test]
    fn printing() {
        let f = function(vec![
            block(vec![add(1, v(0), Operand::Imm(1))], branch(v(0), 1, 2)),
            block(vec![], Terminator::Return(Some(v(1)))),
            block(vec![], Terminator::Return(Some(v(0)))),
        ]);
        let expected = "\
fn f(a)

bb0:  # entry; in: {a}; out: {a, b}
  b = a + 1                 # live: {a, b}
  branch a < 10 then bb1 else bb2

bb1:  # preds: bb0; in: {b}; out: {}
  return b

bb2:  # preds: bb0; in: {a}; out: {}
  return a
";
        assert_eq!(print_function(&f), expected);
    }
}
