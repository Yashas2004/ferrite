// expect: 15
// `return` from inside a `loop`, and from inside two nested `while`s.

fn first_square_above(limit: i64) -> i64 {
    let mut i = 0;
    loop {
        if i * i > limit {
            return i;
        }
        i = i + 1;
    }
}

// The first pair (a, b) with a * b == product and a + b == 13, as a * 100 + b.
fn find_pair(product: i64) -> i64 {
    let mut a = 1;
    while a < 100 {
        let mut b = 1;
        while b < 100 {
            if a * b == product && a + b == 13 {
                return a * 100 + b;
            }
            b = b + 1;
        }
        a = a + 1;
    }
    -1
}

fn main() -> i64 {
    let square = first_square_above(200);
    if find_pair(42) == 607 && find_pair(1000) == -1 {
        square
    } else {
        1
    }
}
