//! Parser (phase 2, not implemented yet).
//!
//! Plan: a hand-written recursive-descent parser that consumes the token
//! stream from `lexer::tokenize` and builds an AST (items, statements,
//! expressions). Binary operators will use precedence climbing. Every AST
//! node will carry a `Span` so later phases can report precise errors.
