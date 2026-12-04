// expect: 3
// expect-stdout: 1
// expect-stdout: 4
// expect-stdout: 9
// expect-stdout: 16
// expect-stdout: 25
// expect-stdout: 100
// expect-stdout: false
// expect-stdout: 200
// expect-stdout: true
// expect-stdout: 300
// expect-stdout: false
// Prints from a `while` and from a `loop` with `break`, with loop
// variables live across every print: they must survive the call.

fn main() -> i64 {
    let mut i = 1;
    while i <= 5 {
        print(i * i);
        i = i + 1;
    }
    let mut j = 1;
    loop {
        print(j * 100);
        print(j % 2 == 0);
        if j == 3 {
            break;
        }
        j = j + 1;
    }
    j
}
