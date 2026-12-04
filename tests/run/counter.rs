// expect: 210
// A mutable counter in a while loop: 1 + 2 + ... + 20.

fn main() -> i64 {
    let mut sum = 0;
    let mut i = 1;
    while i <= 20 {
        sum = sum + i;
        i = i + 1;
    }
    sum
}
