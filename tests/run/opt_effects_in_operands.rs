// expect: 77
// Operands with side effects must be evaluated even when the operator
// makes their value irrelevant, and in the right order.

fn main() -> i64 {
    let mut x = 1;
    // The block assigns to x; multiplying by 0 must not skip it.
    let a = { x = x + 1; x } * 0;
    // x + 0 with an effect in x's place.
    let b = { x = x * 10; x } + 0;
    // The right side reads x after the left side changed it: 20 + 21.
    let c = { x = x + 1; x - 1 } + x;
    // 1 * (effect)
    let d = 1 * { x = x + 1; x };
    // a = 0, b = 20, c = 41, d = 22, x = 22
    if a != 0 || b != 20 || c != 41 || d != 22 || x != 22 {
        return 1;
    }
    a + b + c - d + x + 16
}
