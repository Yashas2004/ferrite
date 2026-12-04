//! Type checker (phase 3, not implemented yet).
//!
//! Plan: resolve names (locals, functions, struct types), check that every
//! expression is `i64`, `bool` or a declared struct, enforce `let` vs
//! `let mut`, check `break` only appears inside loops, and check that `if`
//! branches and function bodies agree with their declared types.
