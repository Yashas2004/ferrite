//! The peephole optimizer, the last `-O1` pass: small rewrites of a
//! function's instructions, repeated until none applies.
//!
//! | Rule | Before | After |
//! | --- | --- | --- |
//! | `push_pop` | `pushq X` / `popq R` | `movq X, R` (nothing if X is R) |
//! | `move_back` | `movq A, B` / `movq B, A` | `movq A, B` |
//! | `self_move` | `movq R, R` | nothing |
//! | `jump_to_next` | `jmp L` / `L:` | `L:` |
//! | `unreachable` | `jmp L` or `ret`, then code before the next label | the `jmp` or `ret` |
//! | `unused_labels` | `.L.x:` that nothing jumps to | nothing |
//!
//! Each rule is deliberately narrow, so that it is obviously safe:
//!
//! - Pairs must be adjacent. Only comment lines may sit between them: a
//!   label (something may jump in between) or a call ends the window.
//! - No rule removes a write whose value could be read later. Removed moves
//!   write a value the destination already holds; removed code can't run.
//! - Only labels starting with `.L.` are ever removed, so a function's
//!   entry label (`_fe_name`) always stays.

use crate::asm::{Inst, Line, Operand, Reg};

/// Runs every rule until none changes anything.
pub fn optimize(lines: &mut Vec<Line>) {
    loop {
        let mut changed = false;
        let rules: [fn(&mut Vec<Line>) -> bool; 6] = [
            push_pop,
            move_back,
            self_move,
            jump_to_next,
            unreachable,
            unused_labels,
        ];
        for rule in rules {
            if rule(lines) {
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
}

/// Lines that are only text: they generate nothing and can't be jumped to.
fn is_comment(inst: &Inst) -> bool {
    matches!(inst, Inst::Comment(_) | Inst::Heading(_) | Inst::Blank)
}

/// The index of the next line after `index` that is not a comment.
fn next_instruction(lines: &[Line], index: usize) -> Option<usize> {
    let mut next = index + 1;
    while next < lines.len() {
        if !is_comment(&lines[next].inst) {
            return Some(next);
        }
        next += 1;
    }
    None
}

/// `pushq X` / `popq R` → `movq X, R`, or nothing when X is R.
///
/// The pop must go to a register (`movq` can't move memory to memory),
/// and X must not be addressed through %rsp, which the push changes.
fn push_pop(lines: &mut Vec<Line>) -> bool {
    let mut changed = false;
    let mut index = 0;
    while index < lines.len() {
        if let Inst::Push(source) = &lines[index].inst {
            if let Some(next) = next_instruction(lines, index) {
                if let Inst::Pop(Operand::Reg(target)) = lines[next].inst {
                    let source = source.clone();
                    if !source.uses(Reg::Rsp) {
                        lines.remove(next);
                        if source == Operand::Reg(target) {
                            lines.remove(index);
                        } else {
                            lines[index].inst = Inst::Mov(source, Operand::Reg(target));
                        }
                        changed = true;
                        continue;
                    }
                }
            }
        }
        index += 1;
    }
    changed
}

/// `movq A, B` / `movq B, A` → `movq A, B`: after the first move, A and B
/// hold the same value, so moving it back changes nothing. This catches a
/// store followed by a reload of the same slot.
///
/// Not when B is a register that A's address uses: after
/// `movq 0(%rax), %rax`, `0(%rax)` is a different place.
fn move_back(lines: &mut Vec<Line>) -> bool {
    let mut changed = false;
    let mut index = 0;
    while index < lines.len() {
        if let Inst::Mov(a, b) = &lines[index].inst {
            if let Some(next) = next_instruction(lines, index) {
                if let Inst::Mov(c, d) = &lines[next].inst {
                    let reverses = c == b && d == a;
                    let address_changed = match b {
                        Operand::Reg(register) => a.uses(*register),
                        _ => false,
                    };
                    if reverses && !address_changed {
                        lines.remove(next);
                        changed = true;
                        continue;
                    }
                }
            }
        }
        index += 1;
    }
    changed
}

/// `movq R, R` → nothing.
fn self_move(lines: &mut Vec<Line>) -> bool {
    let mut changed = false;
    let mut index = 0;
    while index < lines.len() {
        if let Inst::Mov(Operand::Reg(a), Operand::Reg(b)) = lines[index].inst {
            if a == b {
                lines.remove(index);
                changed = true;
                continue;
            }
        }
        index += 1;
    }
    changed
}

/// `jmp L` followed by `L:` → `L:`. Other labels may come between: they
/// generate no code, so falling through them reaches L just the same.
fn jump_to_next(lines: &mut Vec<Line>) -> bool {
    let mut changed = false;
    let mut index = 0;
    while index < lines.len() {
        if let Inst::Jmp(target) = &lines[index].inst {
            let mut next = next_instruction(lines, index);
            let mut reaches_target = false;
            while let Some(position) = next {
                match &lines[position].inst {
                    Inst::Label(label) if label == target => {
                        reaches_target = true;
                        break;
                    }
                    Inst::Label(_) => next = next_instruction(lines, position),
                    _ => break,
                }
            }
            if reaches_target {
                lines.remove(index);
                changed = true;
                continue;
            }
        }
        index += 1;
    }
    changed
}

/// Code after `jmp` or `ret`, up to the next label, can never run: drop
/// it. Comments and directives stay; only instructions go.
fn unreachable(lines: &mut Vec<Line>) -> bool {
    let mut changed = false;
    let mut index = 0;
    while index < lines.len() {
        if matches!(lines[index].inst, Inst::Jmp(_) | Inst::Ret) {
            let mut next = index + 1;
            while next < lines.len() {
                match lines[next].inst {
                    Inst::Label(_) => break,
                    Inst::Comment(_) | Inst::Heading(_) | Inst::Blank | Inst::Directive(_) => {
                        next += 1;
                    }
                    _ => {
                        lines.remove(next);
                        changed = true;
                    }
                }
            }
        }
        index += 1;
    }
    changed
}

/// Drops local labels (`.L.`...) that no jump in `lines` refers to. Local
/// labels are never jumped to from another function.
fn unused_labels(lines: &mut Vec<Line>) -> bool {
    let mut targets: Vec<String> = Vec::new();
    for line in lines.iter() {
        match &line.inst {
            Inst::Jmp(target) | Inst::Jcc(_, target) => targets.push(target.clone()),
            _ => {}
        }
    }
    let mut changed = false;
    let mut index = 0;
    while index < lines.len() {
        if let Inst::Label(label) = &lines[index].inst {
            if label.starts_with(".L.") && !targets.contains(label) {
                lines.remove(index);
                changed = true;
                continue;
            }
        }
        index += 1;
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asm::{Cond, emit};

    fn rax() -> Operand {
        Operand::Reg(Reg::Rax)
    }

    fn rdi() -> Operand {
        Operand::Reg(Reg::Rdi)
    }

    fn slot(offset: i64) -> Operand {
        Operand::mem(Reg::Rbp, offset)
    }

    fn lines(insts: Vec<Inst>) -> Vec<Line> {
        let mut lines = Vec::new();
        for inst in insts {
            lines.push(Line::new(inst));
        }
        lines
    }

    #[test]
    fn push_pop_becomes_a_move() {
        let mut code = lines(vec![
            Inst::Push(slot(-8)),
            Inst::Comment("a comment may sit between".into()),
            Inst::Pop(rdi()),
        ]);
        assert!(push_pop(&mut code));
        let expected = lines(vec![
            Inst::Mov(slot(-8), rdi()),
            Inst::Comment("a comment may sit between".into()),
        ]);
        assert_eq!(emit(&code), emit(&expected));
    }

    #[test]
    fn push_pop_of_the_same_register_disappears() {
        let mut code = lines(vec![Inst::Push(rax()), Inst::Pop(rax()), Inst::Ret]);
        assert!(push_pop(&mut code));
        assert_eq!(emit(&code), emit(&lines(vec![Inst::Ret])));
    }

    #[test]
    fn push_pop_is_not_rewritten_across_a_label_or_through_rsp() {
        let unchanged = vec![
            vec![
                Inst::Push(rax()),
                Inst::Label(".L.x".into()),
                Inst::Pop(rdi()),
            ],
            vec![
                Inst::Push(rax()),
                Inst::Call("_fe_f".into()),
                Inst::Pop(rdi()),
            ],
            vec![Inst::Push(Operand::mem(Reg::Rsp, 8)), Inst::Pop(rdi())],
            // A pop to memory would need a memory-to-memory move.
            vec![Inst::Push(slot(-8)), Inst::Pop(slot(-16))],
        ];
        for before in unchanged {
            let mut code = lines(before.clone());
            assert!(!push_pop(&mut code));
            assert_eq!(emit(&code), emit(&lines(before)));
        }
    }

    #[test]
    fn move_back_drops_a_reload() {
        let mut code = lines(vec![
            Inst::Mov(rax(), slot(-8)),
            Inst::Comment("2:5: x".into()),
            Inst::Mov(slot(-8), rax()),
            Inst::Add(Operand::Imm(1), rax()),
        ]);
        assert!(move_back(&mut code));
        let expected = lines(vec![
            Inst::Mov(rax(), slot(-8)),
            Inst::Comment("2:5: x".into()),
            Inst::Add(Operand::Imm(1), rax()),
        ]);
        assert_eq!(emit(&code), emit(&expected));
    }

    #[test]
    fn move_back_keeps_moves_whose_address_changed() {
        let before = vec![
            Inst::Mov(Operand::mem(Reg::Rax, 0), rax()),
            Inst::Mov(rax(), Operand::mem(Reg::Rax, 0)),
        ];
        let mut code = lines(before.clone());
        assert!(!move_back(&mut code));
        assert_eq!(emit(&code), emit(&lines(before)));
        // Nor across a label.
        let before = vec![
            Inst::Mov(rax(), slot(-8)),
            Inst::Label(".L.loop.1".into()),
            Inst::Mov(slot(-8), rax()),
        ];
        let mut code = lines(before.clone());
        assert!(!move_back(&mut code));
    }

    #[test]
    fn self_moves_disappear() {
        let mut code = lines(vec![Inst::Mov(rax(), rax()), Inst::Mov(rax(), rdi())]);
        assert!(self_move(&mut code));
        assert_eq!(emit(&code), emit(&lines(vec![Inst::Mov(rax(), rdi())])));
    }

    #[test]
    fn jump_to_the_next_line_disappears() {
        let mut code = lines(vec![
            Inst::Jmp(".L.if_end.0".into()),
            Inst::Label(".L.else.0".into()),
            Inst::Label(".L.if_end.0".into()),
        ]);
        assert!(jump_to_next(&mut code));
        let expected = lines(vec![
            Inst::Label(".L.else.0".into()),
            Inst::Label(".L.if_end.0".into()),
        ]);
        assert_eq!(emit(&code), emit(&expected));
        // A jump over code stays.
        let before = vec![
            Inst::Jmp(".L.end.0".into()),
            Inst::Label(".L.else.0".into()),
            Inst::Mov(Operand::Imm(2), rax()),
            Inst::Label(".L.end.0".into()),
        ];
        let mut code = lines(before.clone());
        assert!(!jump_to_next(&mut code));
    }

    #[test]
    fn code_after_a_jump_is_dropped_up_to_the_next_label() {
        let mut code = lines(vec![
            Inst::Jmp(".L.loop_end.1".into()),
            Inst::Jmp(".L.if_end.2".into()),
            Inst::Comment("kept".into()),
            Inst::Mov(Operand::Imm(1), rax()),
            Inst::Label(".L.else.2".into()),
            Inst::Mov(Operand::Imm(2), rax()),
        ]);
        assert!(unreachable(&mut code));
        let expected = lines(vec![
            Inst::Jmp(".L.loop_end.1".into()),
            Inst::Comment("kept".into()),
            Inst::Label(".L.else.2".into()),
            Inst::Mov(Operand::Imm(2), rax()),
        ]);
        assert_eq!(emit(&code), emit(&expected));
    }

    #[test]
    fn unused_local_labels_are_dropped_but_entry_labels_stay() {
        let mut code = lines(vec![
            Inst::Label("_fe_main".into()),
            Inst::Label(".L.else.0".into()),
            Inst::Jcc(Cond::Ge, ".L.end.1".into()),
            Inst::Label(".L.end.1".into()),
            Inst::Label(".L.return.main".into()),
            Inst::Ret,
        ]);
        assert!(unused_labels(&mut code));
        let expected = lines(vec![
            Inst::Label("_fe_main".into()),
            Inst::Jcc(Cond::Ge, ".L.end.1".into()),
            Inst::Label(".L.end.1".into()),
            Inst::Ret,
        ]);
        assert_eq!(emit(&code), emit(&expected));
    }

    #[test]
    fn rules_repeat_until_nothing_changes() {
        // Dropping the unreachable `jmp` leaves `.L.else.0` unused; then
        // the remaining `jmp` jumps to the next line.
        let mut code = lines(vec![
            Inst::Mov(Operand::Imm(1), rax()),
            Inst::Jmp(".L.end.0".into()),
            Inst::Jmp(".L.end.0".into()),
            Inst::Label(".L.else.0".into()),
            Inst::Label(".L.end.0".into()),
            Inst::Push(rax()),
            Inst::Pop(rax()),
            Inst::Ret,
        ]);
        optimize(&mut code);
        let expected = lines(vec![Inst::Mov(Operand::Imm(1), rax()), Inst::Ret]);
        assert_eq!(emit(&code), emit(&expected));
    }
}
