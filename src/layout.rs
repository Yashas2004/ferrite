//! Memory layout of structs.
//!
//! The rules are deliberately simple:
//!
//! - `i64` and `bool` fields take 8 bytes. `()` fields take 0 bytes.
//! - A struct-typed field is stored inline: its bytes are part of the outer
//!   struct, with no pointer.
//! - Everything is 8-byte aligned, which every size here already is, so
//!   there is never any padding.
//! - Fields are laid out in declaration order. A field's offset is the sum
//!   of the sizes of the fields before it.
//!
//! So a struct with no fields, or with only `()` fields, has size 0.

use crate::hir::Program;
use crate::types::{StructId, Ty};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructLayout {
    /// Total size in bytes, a multiple of 8.
    pub size: usize,
    /// Byte offset of each field, in declaration order.
    pub offsets: Vec<usize>,
}

/// The layouts of all structs in a program, indexed by `StructId`.
pub struct Layouts {
    structs: Vec<StructLayout>,
}

impl Layouts {
    /// Computes every struct's layout. Type checking has already rejected
    /// structs that contain themselves, so the recursion terminates.
    pub fn compute(program: &Program) -> Layouts {
        let mut computed: Vec<Option<StructLayout>> = Vec::new();
        for _ in &program.structs {
            computed.push(None);
        }
        for index in 0..program.structs.len() {
            compute_struct(program, StructId(index), &mut computed);
        }

        let mut structs = Vec::new();
        for layout in computed {
            structs.push(layout.expect("every struct was computed"));
        }
        Layouts { structs }
    }

    pub fn of(&self, id: StructId) -> &StructLayout {
        &self.structs[id.0]
    }

    /// Size in bytes of a value of type `ty` in memory. `()` and `!` take no
    /// space.
    pub fn size_of(&self, ty: Ty) -> usize {
        match ty {
            Ty::I64 | Ty::Bool => 8,
            Ty::Unit | Ty::Never => 0,
            Ty::Struct(id) => self.structs[id.0].size,
        }
    }

    /// Renders the layouts for `ferrite --layout`:
    ///
    /// ```text
    /// struct Rect (size 32)
    ///   0   top_left: Point
    ///   16  bottom_right: Point
    /// ```
    pub fn describe(&self, program: &Program) -> String {
        let names = program.struct_names();
        let mut out = String::new();
        for (index, def) in program.structs.iter().enumerate() {
            let layout = &self.structs[index];
            out.push_str(&format!("struct {} (size {})\n", def.name, layout.size));
            for (field_index, field) in def.fields.iter().enumerate() {
                let offset = layout.offsets[field_index];
                out.push_str(&format!(
                    "  {offset:<4}{}: {}\n",
                    field.name,
                    field.ty.display(&names)
                ));
            }
        }
        out
    }
}

/// Computes the layout of struct `id` (and, first, of any struct it
/// contains), storing results in `computed` so each is computed once.
fn compute_struct(program: &Program, id: StructId, computed: &mut Vec<Option<StructLayout>>) {
    if computed[id.0].is_some() {
        return;
    }
    let mut offsets = Vec::new();
    let mut size = 0;
    for field in &program.structs[id.0].fields {
        offsets.push(size);
        let field_size = match field.ty {
            Ty::I64 | Ty::Bool => 8,
            Ty::Unit | Ty::Never => 0,
            Ty::Struct(inner) => {
                compute_struct(program, inner, computed);
                computed[inner.0].as_ref().expect("just computed").size
            }
        };
        size += field_size;
    }
    computed[id.0] = Some(StructLayout { size, offsets });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::tokenize;
    use crate::parser::parse_program;
    use crate::typeck::check_program;

    fn layouts(source: &str) -> (Program, Layouts) {
        let tokens = tokenize(source).unwrap();
        let ast = parse_program(&tokens).unwrap();
        let program = check_program(&ast).unwrap();
        let layouts = Layouts::compute(&program);
        (program, layouts)
    }

    #[test]
    fn scalar_fields_are_8_bytes_in_declaration_order() {
        let (_, layouts) = layouts("struct P { x: i64, flag: bool, y: i64 }\nfn main() {}");
        let layout = layouts.of(StructId(0));
        assert_eq!(layout.offsets, vec![0, 8, 16]);
        assert_eq!(layout.size, 24);
    }

    #[test]
    fn nested_structs_are_inline() {
        let (_, layouts) = layouts(
            "struct Rect { top_left: Point, bottom_right: Point }\n\
             struct Point { x: i64, y: i64 }\n\
             fn main() {}",
        );
        // Rect is declared first but contains Point.
        assert_eq!(layouts.of(StructId(1)).size, 16);
        let rect = layouts.of(StructId(0));
        assert_eq!(rect.offsets, vec![0, 16]);
        assert_eq!(rect.size, 32);
    }

    #[test]
    fn three_levels_of_nesting() {
        let (_, layouts) = layouts(
            "struct A { n: i64, b: B }\n\
             struct B { c: C, flag: bool }\n\
             struct C { x: i64, y: i64, z: i64 }\n\
             fn main() {}",
        );
        assert_eq!(layouts.of(StructId(2)).size, 24);
        assert_eq!(layouts.of(StructId(1)).offsets, vec![0, 24]);
        assert_eq!(layouts.of(StructId(1)).size, 32);
        assert_eq!(layouts.of(StructId(0)).offsets, vec![0, 8]);
        assert_eq!(layouts.of(StructId(0)).size, 40);
    }

    #[test]
    fn empty_and_unit_only_structs_have_size_zero() {
        let (_, layouts) = layouts(
            "struct Empty {}\n\
             struct Units { a: (), b: () }\n\
             struct Mixed { u: (), x: i64, e: Empty, y: i64 }\n\
             fn main() {}",
        );
        assert_eq!(layouts.of(StructId(0)).size, 0);
        assert_eq!(layouts.of(StructId(1)).size, 0);
        assert_eq!(layouts.of(StructId(1)).offsets, vec![0, 0]);
        let mixed = layouts.of(StructId(2));
        assert_eq!(mixed.offsets, vec![0, 0, 8, 8]);
        assert_eq!(mixed.size, 16);
    }

    #[test]
    fn size_of_every_type() {
        let (_, layouts) = layouts("struct P { x: i64, y: i64 }\nfn main() {}");
        assert_eq!(layouts.size_of(Ty::I64), 8);
        assert_eq!(layouts.size_of(Ty::Bool), 8);
        assert_eq!(layouts.size_of(Ty::Unit), 0);
        assert_eq!(layouts.size_of(Ty::Never), 0);
        assert_eq!(layouts.size_of(Ty::Struct(StructId(0))), 16);
    }

    #[test]
    fn describe_lists_offsets_and_types() {
        let (program, layouts) = layouts(
            "struct Point { x: i64, y: i64 }\n\
             struct Rect { top_left: Point, bottom_right: Point }\n\
             fn main() {}",
        );
        let expected = "\
struct Point (size 16)
  0   x: i64
  8   y: i64
struct Rect (size 32)
  0   top_left: Point
  16  bottom_right: Point
";
        assert_eq!(layouts.describe(&program), expected);
    }
}
