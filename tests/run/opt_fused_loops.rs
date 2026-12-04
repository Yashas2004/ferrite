// expect: 170
// Loops whose conditions are fused compares: against literals, against
// locals, combined with && and ||, negated, and with break.

fn main() -> i64 {
    // while i < 10 && j > 3: stops when j reaches 3, after 7 steps.
    let mut i = 0;
    let mut j = 10;
    while i < 10 && j > 3 {
        i = i + 1;
        j = j - 1;
    }
    // i = 7, j = 3

    // while !(k >= limit) || k == 0, counting up to limit.
    let limit = 5;
    let mut k = 0;
    let mut steps = 0;
    while !(k >= limit) || k == 0 {
        k = k + 1;
        steps = steps + 1;
    }
    // k = 5, steps = 5

    // Nested loops with compare conditions and a break on an `||`.
    let mut count = 0;
    let mut a = 0;
    while a < 6 {
        let mut b = a;
        while b <= 6 {
            if a + b == 9 || b - a > 4 {
                break;
            }
            count = count + 1;
            b = b + 1;
        }
        a = a + 1;
    }
    // 70 + 3 + 50 + 5 + 21 * 2 = 170
    i * 10 + j + k * 10 + steps + count * 2
}
