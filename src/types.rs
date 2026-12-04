//! Semantic types, as computed by the type checker.

use std::fmt;

/// Index of a struct in `hir::Program::structs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StructId(pub usize);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ty {
    I64,
    Bool,
    /// `()`, the type of expressions evaluated only for their effect.
    Unit,
    /// `!`, the type of expressions that never produce a value: `return`,
    /// `break`, and `loop` without a `break`. It is compatible with every
    /// other type, since control never reaches the point where the value
    /// would be used.
    Never,
    Struct(StructId),
}

impl Ty {
    /// Can a value of type `self` be used where `expected` is required?
    /// Either the types are equal, or `self` is `!`.
    pub fn fits(self, expected: Ty) -> bool {
        self == expected || self == Ty::Never
    }

    /// Displays the type with Rust spelling. Struct types need the table of
    /// struct names (indexed by `StructId`) to print their name.
    pub fn display(self, struct_names: &[String]) -> TyDisplay<'_> {
        TyDisplay {
            ty: self,
            struct_names,
        }
    }
}

/// A `Ty` together with the struct names needed to print it. Created by
/// `Ty::display`.
pub struct TyDisplay<'a> {
    ty: Ty,
    struct_names: &'a [String],
}

impl fmt::Display for TyDisplay<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.ty {
            Ty::I64 => write!(f, "i64"),
            Ty::Bool => write!(f, "bool"),
            Ty::Unit => write!(f, "()"),
            Ty::Never => write!(f, "!"),
            Ty::Struct(id) => write!(f, "{}", self.struct_names[id.0]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_uses_rust_spelling() {
        let names = vec!["Point".to_string(), "Rect".to_string()];
        assert_eq!(Ty::I64.display(&names).to_string(), "i64");
        assert_eq!(Ty::Bool.display(&names).to_string(), "bool");
        assert_eq!(Ty::Unit.display(&names).to_string(), "()");
        assert_eq!(Ty::Never.display(&names).to_string(), "!");
        assert_eq!(Ty::Struct(StructId(1)).display(&names).to_string(), "Rect");
    }

    #[test]
    fn never_fits_everything_but_nothing_else_mixes() {
        assert!(Ty::Never.fits(Ty::I64));
        assert!(Ty::Never.fits(Ty::Struct(StructId(0))));
        assert!(Ty::I64.fits(Ty::I64));
        assert!(!Ty::I64.fits(Ty::Bool));
        assert!(!Ty::I64.fits(Ty::Never));
        assert!(!Ty::Struct(StructId(0)).fits(Ty::Struct(StructId(1))));
    }
}
