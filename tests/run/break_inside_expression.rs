// expect: 42
// A `break` while temporaries are pushed must drop them first. Two cases:
// - One temporary (the left operand of `+`). A leak would leave %rsp
//   misaligned, and --check-stack-alignment panics at the next call.
// - Two temporaries (the left operand and a first call argument). A leak
//   keeps %rsp aligned, but leaking 16 bytes per `break` a million times
//   overflows the 8 MiB stack and crashes.

fn first(a: i64, b: i64) -> i64 {
    a
}

fn second(a: i64, b: i64) -> i64 {
    b
}

fn main() -> i64 {
    let mut odd_total = 0;
    let mut i = 0;
    loop {
        let value = i + first(
            {
                if i == 3 {
                    break;
                }
                i
            },
            0,
        );
        odd_total = odd_total + value;
        i = i + 1;
    }
    // A call right away: with a leaked temporary, %rsp is misaligned here.
    let after_odd = first(1, 2);

    let mut rounds = 0;
    let mut even_total = 0;
    while rounds < 1000000 {
        loop {
            let value = rounds + second(1, {
                if rounds >= 0 {
                    break;
                }
                0
            });
            even_total = even_total + value;
        }
        rounds = rounds + 1;
    }

    // The first loop adds 0 + 2 + 4; the second never gets past `break`.
    if odd_total == 6 && even_total == 0 && after_odd == 1 {
        42
    } else {
        1
    }
}
