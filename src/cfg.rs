//! The control-flow graph of a TAC function: analysis, and the passes
//! that clean it up.

use crate::tac::{BlockId, Function};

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
/// order to lay blocks out in, since a block's main successor tends to
/// follow it.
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
            let succ = succs[next];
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
