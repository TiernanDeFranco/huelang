use std::task::{sleep, Poll};

async fn process(value: u64) -> u64
    req: [value < 10007]
    ens: [result == value * 3 + 1]
    inv: [value < 10007]
{
    await sleep(4);
    value * 3 + 1
}

fn step(input: u64) -> u64 {
    let value = input % 10007;
    let task = process(value);
    let mut running = task.schedule();
    if !(running.poll(value) is Poll::Pending) { return 0; }
    match running.poll(value + 4) {
        Poll::Ready(result) => result,
        _ => 0,
    }
}

