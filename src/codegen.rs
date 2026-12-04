//! Code generator (phase 4, not implemented yet).
//!
//! Plan: walk the type-checked AST and emit x86-64 assembly in AT&T syntax
//! following the System V ABI on Linux. Locals live in stack slots relative
//! to %rbp; expressions are evaluated into %rax. The output `.s` file is then
//! assembled and linked by invoking `gcc`.
