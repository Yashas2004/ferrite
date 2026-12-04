//! TAC passes that use liveness (`liveness.rs`), run after the CFG passes
//! and before register allocation.
//!
//! - Dead code elimination: an instruction whose only effect is to write
//!   a vreg that is dead afterwards is removed.
//!
//! Each pass runs until it changes nothing, and the validator checks the
//! result after every pass (in debug builds).

use crate::cfg;
use crate::liveness;
use crate::tac::{BlockId, Function, Inst};

/// Runs the passes until none changes anything.
pub fn optimize(function: &mut Function) {
    loop {
        let mut changed = false;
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
    fn live_values_stay() {
        let source = "fn fib(n: i64) -> i64 { if n < 2 { n } else { fib(n - 1) + fib(n - 2) } }\n\
                      fn main() {}";
        let mut function = lowered(source, "fib");
        let before = print(&function);
        assert!(!eliminate_dead_code(&mut function));
        assert_eq!(print(&function), before);
    }
}
