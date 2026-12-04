//! The control-flow graph of a TAC function: analysis, and the passes
//! that clean it up.

use crate::ast::{BinaryOp, UnaryOp};
use crate::error::CompileError;
use crate::fold;
use crate::tac::{self, BinOp, Block, BlockId, Function, Inst, Operand, Terminator, VReg};

/// Each block's predecessors and successors, indexed by `BlockId`. Each
/// list has no duplicates (a branch whose two targets are the same block
/// counts once), and is in block order for predecessors and in `then`,
/// `else` order for successors.
pub struct Cfg {
    pub preds: Vec<Vec<BlockId>>,
    pub succs: Vec<Vec<BlockId>>,
}

pub fn analyze(function: &Function) -> Cfg {
    let count = function.blocks.len();
    let mut preds: Vec<Vec<BlockId>> = Vec::new();
    let mut succs: Vec<Vec<BlockId>> = Vec::new();
    for _ in 0..count {
        preds.push(Vec::new());
        succs.push(Vec::new());
    }
    for (index, block) in function.blocks.iter().enumerate() {
        let from = BlockId(index as u32);
        let Some(term) = &block.term else {
            continue;
        };
        for to in term.successors() {
            // Only invalid IR (being printed for debugging) jumps outside.
            if to.0 as usize >= count {
                continue;
            }
            if !succs[index].contains(&to) {
                succs[index].push(to);
            }
            let to_preds = &mut preds[to.0 as usize];
            if !to_preds.contains(&from) {
                to_preds.push(from);
            }
        }
    }
    Cfg { preds, succs }
}

/// The blocks reachable from the entry, in reverse postorder: every block
/// comes before its successors, except along loop back edges. A good
/// order to lay blocks out in, since a block's first successor tends to
/// follow it directly.
pub fn reverse_postorder(function: &Function) -> Vec<BlockId> {
    let cfg = analyze(function);
    let mut visited = vec![false; function.blocks.len()];
    let mut postorder = Vec::new();
    // An explicit stack of (block, index of the next successor to visit),
    // so deep CFGs can't overflow the Rust stack.
    let mut stack: Vec<(BlockId, usize)> = vec![(function.entry, 0)];
    visited[function.entry.0 as usize] = true;
    while let Some((block, next)) = stack.pop() {
        let succs = &cfg.succs[block.0 as usize];
        if next < succs.len() {
            stack.push((block, next + 1));
            // Successors are visited last to first, so that the first
            // (the `then` side) comes first in the final order.
            let succ = succs[succs.len() - 1 - next];
            if !visited[succ.0 as usize] {
                visited[succ.0 as usize] = true;
                stack.push((succ, 0));
            }
        } else {
            postorder.push(block);
        }
    }
    postorder.reverse();
    postorder
}

// ---- Cleanup ---------------------------------------------------------

/// Runs the cleanup passes until none changes anything:
/// `simplify_branches`, `thread_jumps`, `merge_blocks`, and
/// `remove_unreachable` (which also lays the blocks out in reverse
/// postorder). `check` runs after every pass, with the pass's name.
pub fn cleanup(function: &mut Function, check: &mut dyn FnMut(&Function, &str)) {
    // A pass rewrites the function and says whether it changed anything.
    type Pass = fn(&mut Function) -> bool;
    loop {
        let mut changed = false;
        let passes: [(&str, Pass); 4] = [
            ("simplify_branches", simplify_branches),
            ("thread_jumps", thread_jumps),
            ("merge_blocks", merge_blocks),
            ("remove_unreachable", remove_unreachable),
        ];
        for (name, pass) in passes {
            if pass(function) {
                changed = true;
            }
            check(function, name);
        }
        if !changed {
            break;
        }
    }
}

/// Drops the blocks the entry can't reach, and renumbers the rest in
/// reverse postorder, so that bb0 is the entry and blocks tend to come
/// right before their main successor.
pub fn remove_unreachable(function: &mut Function) -> bool {
    let order = reverse_postorder(function);
    let mut identity = order.len() == function.blocks.len();
    for (new, old) in order.iter().enumerate() {
        if old.0 as usize != new {
            identity = false;
        }
    }
    if identity {
        return false;
    }

    // new_id[old] = the block's new number, if it is kept.
    let mut new_id: Vec<Option<BlockId>> = vec![None; function.blocks.len()];
    for (new, old) in order.iter().enumerate() {
        new_id[old.0 as usize] = Some(BlockId(new as u32));
    }
    let mut old_blocks: Vec<Option<Block>> = Vec::new();
    for block in function.blocks.drain(..) {
        old_blocks.push(Some(block));
    }
    for old in &order {
        let mut block = old_blocks[old.0 as usize]
            .take()
            .expect("each block appears once in the order");
        if let Some(term) = &mut block.term {
            renumber(term, &new_id);
        }
        function.blocks.push(block);
    }
    function.entry = BlockId(0);
    true
}

/// Rewrites the jump targets of `term` with `new_id`. Every target of a
/// reachable block is reachable, so it has a new number.
fn renumber(term: &mut Terminator, new_id: &[Option<BlockId>]) {
    let map = |id: BlockId| new_id[id.0 as usize].expect("successors of kept blocks are kept");
    match term {
        Terminator::Jump(target) => *target = map(*target),
        Terminator::Branch {
            then_bb, else_bb, ..
        } => {
            *then_bb = map(*then_bb);
            *else_bb = map(*else_bb);
        }
        Terminator::Return(_) | Terminator::Unreachable => {}
    }
}

/// `branch a op b then bbN else bbN` is `jump bbN`.
pub fn simplify_branches(function: &mut Function) -> bool {
    let mut changed = false;
    for block in &mut function.blocks {
        if let Some(Terminator::Branch {
            then_bb, else_bb, ..
        }) = block.term
        {
            if then_bb == else_bb {
                block.term = Some(Terminator::Jump(then_bb));
                changed = true;
            }
        }
    }
    changed
}

/// A block with no instructions that only jumps to T is a detour: every
/// jump to it can go straight to T. (It then has no predecessors, and
/// `remove_unreachable` drops it.) A block that jumps to itself is an
/// infinite loop and stays.
pub fn thread_jumps(function: &mut Function) -> bool {
    let mut changed = false;
    for index in 0..function.blocks.len() {
        let empty = BlockId(index as u32);
        let block = function.block(empty);
        if !block.insts.is_empty() {
            continue;
        }
        let Some(Terminator::Jump(target)) = block.term else {
            continue;
        };
        if target == empty {
            continue;
        }
        for other in &mut function.blocks {
            if let Some(term) = &mut other.term {
                let before = term.clone();
                term.retarget(empty, target);
                if *term != before {
                    changed = true;
                }
            }
        }
        if function.entry == empty {
            function.entry = target;
            changed = true;
        }
    }
    changed
}

/// Merges a block B into A when A's only successor is B and B's only
/// predecessor is A: A's instructions, then B's, then B's terminator.
/// B is left unreachable, for `remove_unreachable`.
pub fn merge_blocks(function: &mut Function) -> bool {
    let mut changed = false;
    loop {
        let cfg = analyze(function);
        let mut candidate = None;
        for (index, block) in function.blocks.iter().enumerate() {
            let a = BlockId(index as u32);
            let Some(Terminator::Jump(b)) = block.term else {
                continue;
            };
            let b_preds = &cfg.preds[b.0 as usize];
            if b != a && b != function.entry && b_preds.len() == 1 && b_preds[0] == a {
                candidate = Some((a, b));
                break;
            }
        }
        let Some((a, b)) = candidate else {
            return changed;
        };
        let b_block = function.block_mut(b);
        let insts = std::mem::take(&mut b_block.insts);
        let term = b_block.term.replace(Terminator::Unreachable);
        let a_block = function.block_mut(a);
        a_block.insts.extend(insts);
        a_block.term = term;
        changed = true;
    }
}

// ---- The pipeline ----------------------------------------------------

/// The `-O2` passes over a freshly lowered function: cleanup, constant
/// folding, cleanup again. Returns the folder's warnings.
///
/// In debug builds the validator runs on the lowered function and after
/// every pass, so a pass that breaks the IR is caught where it does.
pub fn optimize(function: &mut Function) -> Vec<CompileError> {
    let mut check = |function: &Function, pass: &str| check(function, pass);
    check(function, "lowering");
    cleanup(function, &mut check);
    let mut warnings = Vec::new();
    loop {
        let folded = fold_constants(function, &mut warnings);
        check(function, "fold_constants");
        if !folded {
            break;
        }
        cleanup(function, &mut check);
    }
    warnings
}

/// In debug builds, validates `function` and panics, printing it, if it
/// is malformed. Every pass calls this after it runs, with its name, so a
/// broken pass is caught right where it breaks the IR.
pub fn check(function: &Function, pass: &str) {
    if cfg!(debug_assertions) {
        if let Err(problem) = validate(function) {
            let preds = analyze(function).preds;
            panic!(
                "invalid TAC after {pass}: {problem}\n{}",
                tac::print_function(function, &preds)
            );
        }
    }
}

// ---- Graphviz ------------------------------------------------------------

/// The function's CFG as a Graphviz digraph: one box per block, holding
/// its TAC, and one edge per jump, labelled `then`/`else` for a branch.
/// Render with `dot -Tsvg`.
pub fn to_dot(function: &Function) -> String {
    let preds = analyze(function).preds;
    let mut out = String::new();
    out.push_str(&format!("digraph \"{}\" {{\n", dot_escape(&function.name)));
    out.push_str("  node [shape=box, fontname=\"monospace\"];\n");
    for index in 0..function.blocks.len() {
        let id = BlockId(index as u32);
        let block = function.block(id);
        // `\l` ends a left-justified line.
        let mut label = dot_escape(tac::block_header(function, id, &preds).trim_end());
        label.push_str("\\l");
        for inst in &block.insts {
            label.push_str(&dot_escape(&format!(
                "  {}",
                tac::print_inst(function, inst)
            )));
            label.push_str("\\l");
        }
        if let Some(term) = &block.term {
            label.push_str(&dot_escape(&format!(
                "  {}",
                tac::print_term(function, term)
            )));
            label.push_str("\\l");
        }
        out.push_str(&format!("  bb{index} [label=\"{label}\"];\n"));
    }
    for index in 0..function.blocks.len() {
        match &function.blocks[index].term {
            Some(Terminator::Jump(target)) => {
                out.push_str(&format!("  bb{index} -> bb{};\n", target.0));
            }
            Some(Terminator::Branch {
                then_bb, else_bb, ..
            }) => {
                out.push_str(&format!(
                    "  bb{index} -> bb{} [label=\"then\"];\n",
                    then_bb.0
                ));
                out.push_str(&format!(
                    "  bb{index} -> bb{} [label=\"else\"];\n",
                    else_bb.0
                ));
            }
            _ => {}
        }
    }
    out.push_str("}\n");
    out
}

/// Escapes text for a double-quoted Graphviz string.
fn dot_escape(text: &str) -> String {
    let mut out = String::new();
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\l"),
            _ => out.push(ch),
        }
    }
    out
}

// ---- Validation --------------------------------------------------------

/// Checks that `function` is well formed:
///
/// - There is an entry block, and every block has exactly one terminator
///   (blocks hold at most one by construction; this checks there is one).
/// - Every jump target exists.
/// - A `Panic` is the last instruction of its block, and the terminator
///   after it is `Unreachable`.
/// - Every vreg and slot mentioned exists, and every vreg that is read is
///   defined somewhere in the function (by an instruction, or as a
///   parameter or the hidden return pointer).
pub fn validate(function: &Function) -> Result<(), String> {
    let count = function.blocks.len();
    if function.entry.0 as usize >= count {
        return Err(format!("the entry bb{} doesn't exist", function.entry.0));
    }

    let mut defined = vec![false; function.vregs.len()];
    let mut reads: Vec<(BlockId, VReg)> = Vec::new();
    let define = |vreg: VReg, defined: &mut Vec<bool>| -> Result<(), String> {
        match defined.get_mut(vreg.0 as usize) {
            Some(flag) => {
                *flag = true;
                Ok(())
            }
            None => Err(format!("v{} doesn't exist", vreg.0)),
        }
    };
    for param in &function.params {
        if let tac::Param::Scalar(vreg) = param {
            define(*vreg, &mut defined)?;
        }
        if let tac::Param::Struct(slot) = param {
            check_slot(function, *slot)?;
        }
    }
    if let Some(sret) = function.sret {
        define(sret, &mut defined)?;
    }

    for (index, block) in function.blocks.iter().enumerate() {
        let id = BlockId(index as u32);
        let Some(term) = &block.term else {
            return Err(format!("bb{index} has no terminator"));
        };
        for target in term.successors() {
            if target.0 as usize >= count {
                return Err(format!(
                    "bb{index} jumps to bb{}, which doesn't exist",
                    target.0
                ));
            }
        }
        for (position, inst) in block.insts.iter().enumerate() {
            if let Inst::Panic { .. } = inst {
                if position + 1 != block.insts.len() {
                    return Err(format!(
                        "bb{index}: a panic is followed by more instructions"
                    ));
                }
                if *term != Terminator::Unreachable {
                    return Err(format!(
                        "bb{index}: a panic is followed by a terminator other than `unreachable`"
                    ));
                }
            }
            if let Some(dst) = inst_def(inst) {
                define(dst, &mut defined)?;
            }
            if let Inst::SlotAddr { slot, .. } = inst {
                check_slot(function, *slot)?;
            }
            for vreg in inst_reads(inst) {
                reads.push((id, vreg));
            }
        }
        for vreg in term_reads(term) {
            reads.push((id, vreg));
        }
    }

    for (block, vreg) in reads {
        match defined.get(vreg.0 as usize) {
            None => {
                return Err(format!(
                    "bb{} reads v{}, which doesn't exist",
                    block.0, vreg.0
                ));
            }
            Some(false) => {
                return Err(format!(
                    "bb{} reads {}, which is never defined",
                    block.0,
                    function.vreg_name(vreg)
                ));
            }
            Some(true) => {}
        }
    }
    Ok(())
}

fn check_slot(function: &Function, slot: tac::Slot) -> Result<(), String> {
    if slot.0 as usize >= function.slots.len() {
        return Err(format!("slot {} doesn't exist", slot.0));
    }
    Ok(())
}

/// The vreg an instruction writes, if any.
pub fn inst_def(inst: &Inst) -> Option<VReg> {
    match inst {
        Inst::Copy { dst, .. }
        | Inst::BinOp { dst, .. }
        | Inst::Unary { dst, .. }
        | Inst::Load { dst, .. }
        | Inst::SlotAddr { dst, .. } => Some(*dst),
        Inst::Call { dst, .. } => *dst,
        Inst::Store { .. } | Inst::CopyBytes { .. } | Inst::Panic { .. } => None,
    }
}

/// The vregs an instruction reads.
pub fn inst_reads(inst: &Inst) -> Vec<VReg> {
    let mut reads = Vec::new();
    let operand = |operand: Operand, reads: &mut Vec<VReg>| {
        if let Operand::VReg(vreg) = operand {
            reads.push(vreg);
        }
    };
    match inst {
        Inst::Copy { src, .. } => operand(*src, &mut reads),
        Inst::BinOp { a, b, .. } => {
            operand(*a, &mut reads);
            operand(*b, &mut reads);
        }
        Inst::Unary { a, .. } => operand(*a, &mut reads),
        Inst::Load { addr, .. } => reads.push(*addr),
        Inst::Store { addr, src, .. } => {
            reads.push(*addr);
            operand(*src, &mut reads);
        }
        Inst::SlotAddr { .. } | Inst::Panic { .. } => {}
        Inst::CopyBytes { dst, src, .. } => {
            reads.push(*dst);
            reads.push(*src);
        }
        Inst::Call { args, sret, .. } => {
            for arg in args {
                operand(*arg, &mut reads);
            }
            if let Some(sret) = sret {
                reads.push(*sret);
            }
        }
    }
    reads
}

/// The vregs a terminator reads.
pub fn term_reads(term: &Terminator) -> Vec<VReg> {
    let mut reads = Vec::new();
    match term {
        Terminator::Branch { a, b, .. } => {
            for operand in [a, b] {
                if let Operand::VReg(vreg) = operand {
                    reads.push(*vreg);
                }
            }
        }
        Terminator::Return(Some(Operand::VReg(vreg))) => reads.push(*vreg),
        Terminator::Return(_) | Terminator::Jump(_) | Terminator::Unreachable => {}
    }
    reads
}

// ---- Constant folding ------------------------------------------------

/// Folds instructions and branches whose operands are all immediates:
///
/// - `t = 3 + 4` becomes `t = 7`, with Rust's runtime semantics (as in
///   `fold.rs`): wrapping arithmetic, truncating division. A division or
///   remainder that would panic is left alone, with the same warning as
///   the HIR folder (it is never reached anyway: its checks branch to a
///   panic first).
/// - `t = -5`, `t = !1` likewise.
/// - `branch 1 < 2 then A else B` becomes `jump A`.
///
/// Returns whether anything changed, and adds warnings to `warnings`.
pub fn fold_constants(function: &mut Function, warnings: &mut Vec<CompileError>) -> bool {
    let mut changed = false;
    for block in &mut function.blocks {
        for inst in &mut block.insts {
            if let Some(folded) = fold_inst(inst, warnings) {
                *inst = folded;
                changed = true;
            }
        }
        if let Some(Terminator::Branch {
            op,
            a: Operand::Imm(a),
            b: Operand::Imm(b),
            then_bb,
            else_bb,
        }) = block.term
        {
            let target = if op.evaluate(a, b) { then_bb } else { else_bb };
            block.term = Some(Terminator::Jump(target));
            changed = true;
        }
    }
    changed
}

/// The `Copy` of a constant that `inst` computes, if it can be folded.
fn fold_inst(inst: &Inst, warnings: &mut Vec<CompileError>) -> Option<Inst> {
    let (dst, value) = match *inst {
        Inst::BinOp {
            dst,
            op,
            a: Operand::Imm(a),
            b: Operand::Imm(b),
            span,
        } => {
            let value = match op {
                BinOp::Add => a.wrapping_add(b),
                BinOp::Sub => a.wrapping_sub(b),
                BinOp::Mul => a.wrapping_mul(b),
                BinOp::Div | BinOp::Rem => {
                    let ast_op = if op == BinOp::Div {
                        BinaryOp::Div
                    } else {
                        BinaryOp::Rem
                    };
                    if let Some(message) = fold::division_panic(ast_op, a, b) {
                        let mut warned = false;
                        for warning in warnings.iter() {
                            if warning.span == span {
                                warned = true;
                            }
                        }
                        if !warned {
                            warnings.push(fold::panic_warning(span, message));
                        }
                        return None;
                    }
                    if op == BinOp::Div { a / b } else { a % b }
                }
                BinOp::Cmp(cmp) => cmp.evaluate(a, b) as i64,
            };
            (dst, value)
        }
        Inst::Unary {
            dst,
            op,
            a: Operand::Imm(a),
        } => {
            let value = match op {
                UnaryOp::Neg => a.wrapping_neg(),
                UnaryOp::Not => a ^ 1,
            };
            (dst, value)
        }
        _ => return None,
    };
    Some(Inst::Copy {
        dst,
        src: Operand::Imm(value),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tac::{CmpOp, VReg, print_function};

    // Small builders for hand-written functions. Vregs are named v0, v1...

    fn function(blocks: Vec<Block>) -> Function {
        let mut vregs = Vec::new();
        for index in 0..4 {
            vregs.push(format!("v{index}"));
        }
        Function {
            name: "f".to_string(),
            params: vec![crate::tac::Param::Scalar(VReg(0))],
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

    fn jump(target: u32) -> Terminator {
        Terminator::Jump(BlockId(target))
    }

    fn branch(a: Operand, b: Operand, then_bb: u32, else_bb: u32) -> Terminator {
        Terminator::Branch {
            op: CmpOp::Lt,
            a,
            b,
            then_bb: BlockId(then_bb),
            else_bb: BlockId(else_bb),
        }
    }

    fn v(index: u32) -> Operand {
        Operand::VReg(VReg(index))
    }

    fn imm(value: i64) -> Operand {
        Operand::Imm(value)
    }

    fn ret(value: i64) -> Terminator {
        Terminator::Return(Some(imm(value)))
    }

    fn set(dst: u32, value: i64) -> Inst {
        Inst::Copy {
            dst: VReg(dst),
            src: imm(value),
        }
    }

    fn print(function: &Function) -> String {
        print_function(function, &analyze(function).preds)
    }

    /// Applies `pass` to `before` and compares the printed result with
    /// `after` (and the changed flag with `changes`).
    fn check(pass: fn(&mut Function) -> bool, before: Function, after: Function, changes: bool) {
        let mut actual = before;
        assert_eq!(pass(&mut actual), changes, "changed flag");
        assert_eq!(print(&actual), print(&after));
    }

    #[test]
    fn analysis_finds_preds_succs_and_reverse_postorder() {
        // bb0 -> bb2 -> bb1 -> bb2 (a loop), bb0 -> bb3; bb4 unreachable.
        let f = function(vec![
            block(vec![], branch(v(0), imm(1), 2, 3)),
            block(vec![], jump(2)),
            block(vec![], branch(v(0), imm(2), 1, 3)),
            block(vec![], ret(0)),
            block(vec![], jump(3)),
        ]);
        let cfg = analyze(&f);
        assert_eq!(cfg.succs[0], vec![BlockId(2), BlockId(3)]);
        assert_eq!(cfg.preds[2], vec![BlockId(0), BlockId(1)]);
        assert_eq!(cfg.preds[3], vec![BlockId(0), BlockId(2), BlockId(4)]);
        let order = reverse_postorder(&f);
        assert_eq!(order, vec![BlockId(0), BlockId(2), BlockId(1), BlockId(3)]);
    }

    #[test]
    fn unreachable_blocks_are_removed_and_the_rest_renumbered() {
        let before = function(vec![
            block(vec![], jump(2)),
            block(vec![set(1, 1)], jump(2)), // nothing jumps here
            block(vec![], ret(0)),
        ]);
        let after = function(vec![block(vec![], jump(1)), block(vec![], ret(0))]);
        check(remove_unreachable, before, after.clone(), true);
        // Already clean: nothing to do.
        check(remove_unreachable, after.clone(), after, false);
    }

    #[test]
    fn branches_to_one_block_become_jumps() {
        let before = function(vec![
            block(vec![], branch(v(0), imm(1), 1, 1)),
            block(vec![], ret(0)),
        ]);
        let after = function(vec![block(vec![], jump(1)), block(vec![], ret(0))]);
        check(simplify_branches, before, after, true);
    }

    #[test]
    fn jumps_are_threaded_through_empty_blocks() {
        // bb1 only jumps to bb3: bb0's branch can go to bb3 directly.
        let before = function(vec![
            block(vec![], branch(v(0), imm(1), 1, 2)),
            block(vec![], jump(3)),
            block(vec![set(1, 2)], jump(3)),
            block(vec![], ret(0)),
        ]);
        let after = function(vec![
            block(vec![], branch(v(0), imm(1), 3, 2)),
            block(vec![], jump(3)),
            block(vec![set(1, 2)], jump(3)),
            block(vec![], ret(0)),
        ]);
        check(thread_jumps, before, after, true);
    }

    #[test]
    fn an_empty_self_loop_is_not_threaded() {
        let before = function(vec![block(vec![], jump(1)), block(vec![], jump(1))]);
        // bb0 is threaded to bb1 (and the entry moves there); bb1 stays.
        let mut f = before;
        assert!(thread_jumps(&mut f));
        assert_eq!(f.entry, BlockId(1));
        assert_eq!(f.block(BlockId(1)).term, Some(jump(1)));
        assert!(!thread_jumps(&mut f));
    }

    #[test]
    fn a_block_merges_into_its_only_predecessor() {
        let before = function(vec![
            block(vec![set(1, 1)], jump(1)),
            block(vec![set(2, 2)], ret(0)),
        ]);
        let after = function(vec![
            block(vec![set(1, 1), set(2, 2)], ret(0)),
            block(vec![], Terminator::Unreachable),
        ]);
        check(merge_blocks, before, after, true);
    }

    #[test]
    fn a_block_with_two_predecessors_is_not_merged() {
        // bb2 is reached from bb0 and bb1.
        let before = function(vec![
            block(vec![], branch(v(0), imm(1), 1, 2)),
            block(vec![set(1, 1)], jump(2)),
            block(vec![set(2, 2)], ret(0)),
        ]);
        check(merge_blocks, before.clone(), before, false);
    }

    #[test]
    fn cleanup_runs_until_nothing_changes() {
        // Lowering's shape for `if c { 1 } else { 2 }` returned, with an
        // unreachable block and a detour.
        let before = function(vec![
            block(vec![], branch(v(0), imm(1), 1, 2)),
            block(vec![set(1, 1)], jump(3)),
            block(vec![set(1, 2)], jump(3)),
            block(vec![], jump(4)),
            block(vec![], Terminator::Return(Some(v(1)))),
            block(vec![set(1, 3)], jump(3)),
        ]);
        let mut f = before;
        let mut passes_run = 0;
        cleanup(&mut f, &mut |_, _| passes_run += 1);
        let after = function(vec![
            block(vec![], branch(v(0), imm(1), 1, 2)),
            block(vec![set(1, 1)], jump(3)),
            block(vec![set(1, 2)], jump(3)),
            block(vec![], Terminator::Return(Some(v(1)))),
        ]);
        assert_eq!(print(&f), print(&after));
        assert!(passes_run >= 8, "at least two rounds");
    }

    fn binop(dst: u32, op: BinOp, a: Operand, b: Operand) -> Inst {
        Inst::BinOp {
            dst: VReg(dst),
            op,
            a,
            b,
            span: crate::span::Span::new(3, 8),
        }
    }

    #[test]
    fn constants_fold_like_rust_at_runtime() {
        let before = function(vec![block(
            vec![
                binop(1, BinOp::Add, imm(i64::MAX), imm(1)),
                binop(2, BinOp::Div, imm(-7), imm(2)),
                binop(3, BinOp::Cmp(CmpOp::Le), imm(2), imm(2)),
                binop(1, BinOp::Add, v(0), imm(1)), // not constant
                Inst::Unary {
                    dst: VReg(2),
                    op: UnaryOp::Not,
                    a: imm(1),
                },
            ],
            Terminator::Return(Some(v(1))),
        )]);
        let after = function(vec![block(
            vec![
                set(1, i64::MIN),
                set(2, -3),
                set(3, 1),
                binop(1, BinOp::Add, v(0), imm(1)),
                set(2, 0),
            ],
            Terminator::Return(Some(v(1))),
        )]);
        let mut f = before;
        let mut warnings = Vec::new();
        assert!(fold_constants(&mut f, &mut warnings));
        assert_eq!(print(&f), print(&after));
        assert!(warnings.is_empty());
    }

    #[test]
    fn constant_branches_become_jumps() {
        let before = function(vec![
            block(vec![], branch(imm(1), imm(2), 1, 2)),
            block(vec![], ret(1)),
            block(vec![], ret(2)),
        ]);
        // 1 < 2: the then side.
        let after = function(vec![
            block(vec![], jump(1)),
            block(vec![], ret(1)),
            block(vec![], ret(2)),
        ]);
        let mut f = before;
        assert!(fold_constants(&mut f, &mut Vec::new()));
        assert_eq!(print(&f), print(&after));
    }

    #[test]
    fn panicking_division_is_not_folded_but_warned_about_once() {
        let insts = vec![
            binop(1, BinOp::Div, imm(7), imm(0)),
            binop(2, BinOp::Rem, imm(i64::MIN), imm(-1)),
        ];
        let before = function(vec![block(insts, ret(0))]);
        let mut f = before.clone();
        let mut warnings = Vec::new();
        assert!(!fold_constants(&mut f, &mut warnings));
        assert_eq!(print(&f), print(&before));
        assert_eq!(warnings.len(), 1, "both share one span: one warning");
        assert_eq!(warnings[0].message, "this operation will panic at runtime");
        assert_eq!(
            warnings[0].notes,
            vec!["attempt to divide by zero".to_string()]
        );
        // Folding again warns no more.
        fold_constants(&mut f, &mut warnings);
        assert_eq!(warnings.len(), 1);
    }

    fn panic_inst() -> Inst {
        Inst::Panic {
            panic: crate::codegen::Panic::DivideByZero,
            span: crate::span::Span::new(0, 0),
        }
    }

    #[test]
    fn dot_output_has_boxes_and_labelled_edges() {
        let f = function(vec![
            block(vec![set(1, 1)], branch(v(0), v(1), 1, 2)),
            block(vec![], jump(3)),
            block(vec![panic_inst()], Terminator::Unreachable),
            block(vec![], Terminator::Return(Some(v(1)))),
        ]);
        let expected = r#"digraph "f" {
  node [shape=box, fontname="monospace"];
  bb0 [label="bb0:  # entry\l  v1 = 1\l  branch v0 < v1 then bb1 else bb2\l"];
  bb1 [label="bb1:  # preds: bb0\l  jump bb3\l"];
  bb2 [label="bb2:  # preds: bb0\l  panic \"attempt to divide by zero\"\l  unreachable\l"];
  bb3 [label="bb3:  # preds: bb1\l  return v1\l"];
  bb0 -> bb1 [label="then"];
  bb0 -> bb2 [label="else"];
  bb1 -> bb3;
}
"#;
        assert_eq!(to_dot(&f), expected);
    }

    #[test]
    fn dot_escapes_quotes_backslashes_and_newlines() {
        assert_eq!(dot_escape(r#"a "b" \c"#), r#"a \"b\" \\c"#);
        assert_eq!(dot_escape("x\ny"), r"x\ly");
    }

    #[test]
    fn the_validator_accepts_a_well_formed_function() {
        let f = function(vec![
            block(vec![set(1, 1)], branch(v(0), v(1), 1, 2)),
            block(vec![], Terminator::Return(Some(v(1)))),
            block(vec![panic_inst()], Terminator::Unreachable),
        ]);
        assert_eq!(validate(&f), Ok(()));
    }

    #[test]
    fn the_validator_rejects_each_kind_of_malformed_ir() {
        let cases: Vec<(Function, &str)> = vec![
            (
                function(vec![Block {
                    insts: vec![],
                    term: None,
                }]),
                "bb0 has no terminator",
            ),
            (
                function(vec![block(vec![], jump(5))]),
                "bb0 jumps to bb5, which doesn't exist",
            ),
            (
                function(vec![block(
                    vec![panic_inst(), set(1, 1)],
                    Terminator::Unreachable,
                )]),
                "bb0: a panic is followed by more instructions",
            ),
            (
                function(vec![block(vec![panic_inst()], ret(0))]),
                "bb0: a panic is followed by a terminator other than `unreachable`",
            ),
            (
                // v2 is read but nothing assigns it.
                function(vec![block(vec![set(1, 1)], Terminator::Return(Some(v(2))))]),
                "bb0 reads v2, which is never defined",
            ),
            (
                function(vec![block(vec![set(9, 1)], ret(0))]),
                "v9 doesn't exist",
            ),
            (
                function(vec![block(
                    vec![Inst::SlotAddr {
                        dst: VReg(1),
                        slot: crate::tac::Slot(3),
                    }],
                    ret(0),
                )]),
                "slot 3 doesn't exist",
            ),
        ];
        for (f, problem) in cases {
            assert_eq!(validate(&f), Err(problem.to_string()));
        }
        let mut no_entry = function(vec![block(vec![], ret(0))]);
        no_entry.entry = BlockId(1);
        assert_eq!(
            validate(&no_entry),
            Err("the entry bb1 doesn't exist".to_string())
        );
    }

    #[test]
    #[should_panic(expected = "invalid TAC after lowering: bb0 jumps to bb7")]
    fn optimize_stops_at_the_first_invalid_ir() {
        let mut f = function(vec![block(vec![], jump(7))]);
        optimize(&mut f);
    }
}
