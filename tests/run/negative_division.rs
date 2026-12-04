// expect: 42
// Division and remainder truncate toward zero; the remainder takes the
// sign of the dividend.

fn main() -> i64 {
    let quotients = -7 / 2 == -3 && 7 / -2 == -3 && -7 / -2 == 3 && 7 / 2 == 3;
    let remainders = -7 % 2 == -1 && 7 % -2 == 1 && -7 % -2 == -1 && 7 % 2 == 1;
    let min_ok = -9223372036854775808 / 2 == -4611686018427387904;
    if quotients && remainders && min_ok {
        42
    } else {
        1
    }
}
