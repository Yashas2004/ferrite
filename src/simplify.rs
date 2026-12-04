//! TAC passes that use liveness (`liveness.rs`), run after the CFG passes
//! and before register allocation.
//!
//! - Dead code elimination: an instruction whose only effect is to write
//!   a vreg that is dead afterwards is removed.
//! - Copy coalescing: `t = a op b; x = t` becomes `x = a op b` when the
//!   copy is the temp's only use, and `ret = t; return ret` becomes
//!   `return t`. Lowering produces both shapes all the time: every `if`
//!   arm copies its value to the `if`'s result, and every `return` copies
//!   to the single result vreg.
//!
//! Each pass runs until it changes nothing, and the validator checks the
//! result after every pass (in debug builds).

use crate::cfg;
use crate::liveness;
use crate::tac::{BlockId, Function, Inst, Operand, Param, Terminator, VReg};

/// Runs the passes until none changes anything.
pub fn optimize(function: &mut Function) {
    loop {
        let mut changed = false;
        if coalesce_copies(function) {
            changed = true;
        }
        cfg::check(function, "coalesce_copies");
        if eliminate_dead_code(function) {
            changed = true;
        }
        cfg::check(function, "eliminate_dead_code");
        if !changed {
            break;
        }
    }
}

/// Removes instructions whose result is never read. Repeats until nothing
/// changes, since removing one instruction can make the values it read
/// dead in turn.
///
/// Only instructions whose sole effect is writing their destination can
/// go: `Copy`, `BinOp`, `Unary`, `Load` and `SlotAddr`. `Call` (which may
/// have effects of its own), `Store`, `CopyBytes` and `Panic` always stay.
/// A `BinOp` never panics: the checks that make a division panic are
/// branches before it, and they stay when a dead division goes. A call
/// whose result is dead stays, but forgets its destination.
pub fn eliminate_dead_code(function: &mut Function) -> bool {
    let mut changed_any = false;
    loop {
        let liveness = liveness::analyze(function);
        let mut changed = false;
        for index in 0..function.blocks.len() {
            let after = liveness::live_after(function, &liveness, BlockId(index as u32));
            let block = &mut function.blocks[index];
            let mut kept = Vec::new();
            for (position, inst) in block.insts.iter().enumerate() {
                let live = &after[position];
                let mut inst = inst.clone();
                if let Some(dst) = cfg::inst_def(&inst) {
                    if !live.contains(&dst) {
                        if is_removable(&inst) {
                            changed = true;
                            continue;
                        }
                        if let Inst::Call { dst, .. } = &mut inst {
                            *dst = None;
                            changed = true;
                        }
                    }
                }
                kept.push(inst);
            }
            block.insts = kept;
        }
        if !changed {
            return changed_any;
        }
        changed_any = true;
    }
}

/// Rewrites `t = <anything>; x = t` into `x = <anything>`, and
/// `ret = t; return ret` into `return t`.
///
/// The first needs t to have exactly one definition (this one) and
/// exactly one use (the copy), so no other read of t can see a different
/// value or none at all. The two instructions must be adjacent: then
/// nothing between them can read the old x or write x. x itself may have
/// any number of definitions (a `let mut` local or an `if` result).
///
/// The second needs the copy right before the `return`, and the `return`
/// to be ret's only use; ret's other definitions then become dead, for
/// dead code elimination.
pub fn coalesce_copies(function: &mut Function) -> bool {
    let (defs, uses) = count_defs_and_uses(function);
    let mut changed = false;
    for block in &mut function.blocks {
        let mut index = 0;
        while index + 1 < block.insts.len() {
            if let Inst::Copy {
                dst: x,
                src: Operand::VReg(t),
            } = block.insts[index + 1]
            {
                let defines_t = cfg::inst_def(&block.insts[index]) == Some(t);
                let t_index = t.0 as usize;
                if defines_t && t != x && defs[t_index] == 1 && uses[t_index] == 1 {
                    set_def(&mut block.insts[index], x);
                    block.insts.remove(index + 1);
                    changed = true;
                    // The new `x = ...` may start another such pair.
                    continue;
                }
            }
            index += 1;
        }

        if let Some(Terminator::Return(Some(Operand::VReg(ret)))) = block.term {
            if let Some(Inst::Copy { dst, src }) = block.insts.last() {
                if *dst == ret && uses[ret.0 as usize] == 1 {
                    block.term = Some(Terminator::Return(Some(*src)));
                    block.insts.pop();
                    changed = true;
                }
            }
        }
    }
    changed
}

/// How many times each vreg is written (counting parameters and the
/// hidden return pointer, which are written on entry) and read.
fn count_defs_and_uses(function: &Function) -> (Vec<usize>, Vec<usize>) {
    let mut defs = vec![0; function.vregs.len()];
    let mut uses = vec![0; function.vregs.len()];
    for param in &function.params {
        if let Param::Scalar(vreg) = param {
            defs[vreg.0 as usize] += 1;
        }
    }
    if let Some(sret) = function.sret {
        defs[sret.0 as usize] += 1;
    }
    for block in &function.blocks {
        for inst in &block.insts {
            if let Some(dst) = cfg::inst_def(inst) {
                defs[dst.0 as usize] += 1;
            }
            for vreg in cfg::inst_reads(inst) {
                uses[vreg.0 as usize] += 1;
            }
        }
        if let Some(term) = &block.term {
            for vreg in cfg::term_reads(term) {
                uses[vreg.0 as usize] += 1;
            }
        }
    }
    (defs, uses)
}

/// Changes the destination of an instruction that has one.
fn set_def(inst: &mut Inst, new_dst: VReg) {
    match inst {
        Inst::Copy { dst, .. }
        | Inst::BinOp { dst, .. }
        | Inst::Unary { dst, .. }
        | Inst::Load { dst, .. }
        | Inst::SlotAddr { dst, .. } => *dst = new_dst,
        Inst::Call { dst, .. } => *dst = Some(new_dst),
        Inst::Store { .. } | Inst::CopyBytes { .. } | Inst::Panic { .. } => {
            unreachable!("the instruction has no destination")
        }
    }
}

/// Can `inst` be removed when its destination is dead?
fn is_removable(inst: &Inst) -> bool {
    match inst {
        Inst::Copy { .. }
        | Inst::BinOp { .. }
        | Inst::Unary { .. }
        | Inst::Load { .. }
        | Inst::SlotAddr { .. } => true,
        Inst::Call { .. } | Inst::Store { .. } | Inst::CopyBytes { .. } | Inst::Panic { .. } => {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::tokenize;
    use crate::lower::lower_program;
    use crate::parser::parse_program;
    use crate::tac;
    use crate::typeck::check_program;

    /// The function `name` of `source`, lowered and through the CFG
    /// passes.
    fn lowered(source: &str, name: &str) -> Function {
        let tokens = tokenize(source).unwrap();
        let hir = check_program(&parse_program(&tokens).unwrap()).unwrap();
        for mut function in lower_program(&hir) {
            if function.name == name {
                cfg::optimize(&mut function);
                return function;
            }
        }
        panic!("no function {name}");
    }

    fn print(function: &Function) -> String {
        let preds = cfg::analyze(function).preds;
        tac::print_function(function, &preds)
    }

    /// Runs `pass` on `name` in `source`, and checks the result.
    fn check(
        source: &str,
        name: &str,
        pass: fn(&mut Function) -> bool,
        expected: &str,
        changes: bool,
    ) {
        let mut function = lowered(source, name);
        let before = print(&function);
        assert_eq!(pass(&mut function), changes, "before:\n{before}");
        assert_eq!(print(&function), expected, "before:\n{before}");
        cfg::validate(&function).unwrap();
    }

    #[test]
    fn dead_chains_are_removed() {
        // c is dead, which makes b dead.
        check(
            "fn f(a: i64) -> i64 { let b = a * 2; let c = b + 1; a }\nfn main() {}",
            "f",
            eliminate_dead_code,
            "\
fn f(a)

bb0:  # entry
  ret = a
  return ret
",
            true,
        );
    }

    #[test]
    fn calls_stay_but_forget_a_dead_result() {
        check(
            "fn g() -> i64 { 0 }\nfn f(a: i64) -> i64 { let x = g(); a }\nfn main() {}",
            "f",
            eliminate_dead_code,
            "\
fn f(a)

bb0:  # entry
  call g()
  ret = a
  return ret
",
            true,
        );
    }

    #[test]
    fn print_survives_dead_code_elimination() {
        // print has no result to be dead, but its argument is live: only
        // the side effect uses it.
        check(
            "fn f(a: i64) -> i64 { print(a * 2); a }\nfn main() {}",
            "f",
            eliminate_dead_code,
            "\
fn f(a)

bb0:  # entry
  t1 = a * 2
  call _fe.print_i64(t1)
  ret = a
  return ret
",
            false,
        );
    }

    #[test]
    fn print_is_never_folded_away() {
        // Folding reaches the arguments and the branch, but every print
        // stays, in order, after every pass.
        let mut function = lowered(
            "fn main() { print(2 + 3); if 1 < 2 { print(false); } print(true); }",
            "main",
        );
        optimize(&mut function);
        assert_eq!(
            print(&function),
            "\
fn main()

bb0:  # entry
  t1 = 5
  call _fe.print_i64(t1)
  call _fe.print_bool(0)
  call _fe.print_bool(1)
  return
"
        );
    }

    #[test]
    fn a_dead_division_goes_but_its_checks_stay() {
        check(
            "fn f(a: i64, b: i64) -> i64 { let q = a / b; a }\nfn main() {}",
            "f",
            eliminate_dead_code,
            "\
fn f(a, b)

bb0:  # entry
  branch b == 0 then bb1 else bb2

bb1:  # preds: bb0
  panic \"attempt to divide by zero\"
  unreachable

bb2:  # preds: bb0
  branch b == -1 then bb3 else bb5

bb3:  # preds: bb2
  branch a == -9223372036854775808 then bb4 else bb5

bb4:  # preds: bb3
  panic \"attempt to divide with overflow\"
  unreachable

bb5:  # preds: bb2, bb3
  ret = a
  return ret
",
            true,
        );
    }

    #[test]
    fn stores_and_struct_copies_stay() {
        // p is never read, but stores and copies write memory, not vregs.
        check(
            "struct P { x: i64 }\n\
             fn f(a: i64) -> i64 { let p = P { x: a }; let q = p; a }\n\
             fn main() {}",
            "f",
            eliminate_dead_code,
            "\
fn f(a)
  slot p: 8 bytes
  slot q: 8 bytes
  slot P.lit: 8 bytes

bb0:  # entry
  t1 = &P.lit
  store [t1 + 0], a
  t2 = &p
  copy 8 bytes [t2] <- [t1]
  t3 = &p
  t4 = &q
  copy 8 bytes [t4] <- [t3]
  ret = a
  return ret
",
            false,
        );
    }

    #[test]
    fn fib_temps_are_coalesced() {
        check(
            "fn fib(n: i64) -> i64 { if n < 2 { n } else { fib(n - 1) + fib(n - 2) } }\n\
             fn main() {}",
            "fib",
            coalesce_copies,
            "\
fn fib(n)

bb0:  # entry
  branch n < 2 then bb1 else bb2

bb1:  # preds: bb0
  t1 = n
  jump bb3

bb2:  # preds: bb0
  t2 = n - 1
  t3 = call fib(t2)
  t4 = n - 2
  t5 = call fib(t4)
  t1 = t3 + t5
  jump bb3

bb3:  # preds: bb1, bb2
  return t1
",
            true,
        );
    }

    #[test]
    fn a_temp_with_two_uses_is_not_coalesced() {
        // `t = a + b; x = t` with t read again later: rewriting it to
        // `x = a + b` would leave the second read of t undefined. (The
        // `t1 = x * t; ret = t1` pair below it is coalesced.)
        check(
            "fn f(a: i64, b: i64) -> i64 { let mut x = 0; let t = a + b; x = t; x * t }\n\
             fn main() {}",
            "f",
            coalesce_copies,
            "\
fn f(a, b)

bb0:  # entry
  x = 0
  t = a + b
  x = t
  ret = x * t
  return ret
",
            true,
        );
    }

    /// A function with vregs a, t, x (v0..v2); `a` is the parameter.
    fn hand_built(blocks: Vec<crate::tac::Block>) -> Function {
        Function {
            name: "f".to_string(),
            params: vec![Param::Scalar(VReg(0))],
            sret: None,
            blocks,
            entry: BlockId(0),
            vregs: vec!["a".to_string(), "t".to_string(), "x".to_string()],
            slots: Vec::new(),
        }
    }

    fn add_one(dst: u32, src: u32) -> Inst {
        Inst::BinOp {
            dst: VReg(dst),
            op: crate::tac::BinOp::Add,
            a: Operand::VReg(VReg(src)),
            b: Operand::Imm(1),
            span: crate::span::Span::new(0, 0),
        }
    }

    #[test]
    fn a_temp_with_two_definitions_is_not_coalesced() {
        // bb0: t = a + 1; branch a < 10 then bb1 else bb2
        // bb1: t = a + 1; x = t; return x      <- t also defined in bb0
        // bb2: return t
        //
        // t has two definitions, so bb1's pair is not merged into
        // `x = a + 1`. Only `return x` is forwarded, to `return t`.
        let block = |insts, term| crate::tac::Block {
            insts,
            term: Some(term),
        };
        let mut f = hand_built(vec![
            block(
                vec![add_one(1, 0)],
                Terminator::Branch {
                    op: crate::tac::CmpOp::Lt,
                    a: Operand::VReg(VReg(0)),
                    b: Operand::Imm(10),
                    then_bb: BlockId(1),
                    else_bb: BlockId(2),
                },
            ),
            block(
                vec![
                    add_one(1, 0),
                    Inst::Copy {
                        dst: VReg(2),
                        src: Operand::VReg(VReg(1)),
                    },
                ],
                Terminator::Return(Some(Operand::VReg(VReg(2)))),
            ),
            block(vec![], Terminator::Return(Some(Operand::VReg(VReg(1))))),
        ]);
        assert!(coalesce_copies(&mut f));
        let printed = print(&f);
        assert!(
            printed.contains("bb1:  # preds: bb0\n  t = a + 1\n  return t\n"),
            "{printed}"
        );
    }

    #[test]
    fn chains_of_copies_collapse_and_returns_are_forwarded() {
        // t = a + 1; x = t; ret = x; return ret
        let mut f = hand_built(vec![crate::tac::Block {
            insts: vec![
                add_one(1, 0),
                Inst::Copy {
                    dst: VReg(2),
                    src: Operand::VReg(VReg(1)),
                },
            ],
            term: Some(Terminator::Return(Some(Operand::VReg(VReg(2))))),
        }]);
        assert!(coalesce_copies(&mut f));
        assert_eq!(
            print(&f),
            "fn f(a)\n\nbb0:  # entry\n  x = a + 1\n  return x\n"
        );
        // ret = a; return ret, where ret is a's copy
        let mut f = hand_built(vec![crate::tac::Block {
            insts: vec![Inst::Copy {
                dst: VReg(2),
                src: Operand::VReg(VReg(0)),
            }],
            term: Some(Terminator::Return(Some(Operand::VReg(VReg(2))))),
        }]);
        assert!(coalesce_copies(&mut f));
        assert_eq!(print(&f), "fn f(a)\n\nbb0:  # entry\n  return a\n");
    }

    #[test]
    fn live_values_stay() {
        let source = "fn fib(n: i64) -> i64 { if n < 2 { n } else { fib(n - 1) + fib(n - 2) } }\n\
                      fn main() {}";
        let mut function = lowered(source, "fib");
        let before = print(&function);
        assert!(!eliminate_dead_code(&mut function));
        assert_eq!(print(&function), before);
    }
}
