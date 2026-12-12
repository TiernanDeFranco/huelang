//! Matched storage experiments for a fixed population of one or two types.

use std::{
    alloc::{GlobalAlloc, Layout, System},
    hint::black_box,
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
    time::Instant,
};

struct CountedSystem;
static ALLOCS: AtomicUsize = AtomicUsize::new(0);
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for CountedSystem {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let pointer = unsafe { System.alloc(layout) };
        if !pointer.is_null() {
            ALLOCS.fetch_add(1, Relaxed);
            let bytes = LIVE.fetch_add(layout.size(), Relaxed) + layout.size();
            PEAK.fetch_max(bytes, Relaxed);
        }
        pointer
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Relaxed);
        unsafe { System.dealloc(pointer, layout) };
    }
}

#[global_allocator]
static ALLOCATOR: CountedSystem = CountedSystem;

trait Shape {
    fn score(&self) -> u64;
}

#[repr(C)]
struct Circle {
    radius: u32,
}

#[repr(C)]
struct Rectangle {
    width: u64,
    height: u64,
    material: [u64; 2],
}

impl Shape for Circle {
    #[inline(never)]
    fn score(&self) -> u64 {
        u64::from(self.radius) * 3 + 1
    }
}

impl Shape for Rectangle {
    #[inline(never)]
    fn score(&self) -> u64 {
        self.width + self.height + self.material[1]
    }
}

#[cfg(grouped)]
const RECTANGLE: u32 = 1 << 31;

struct Workload {
    circles: Vec<bool>,
    circle_count: usize,
}

impl Workload {
    fn new(len: usize, name: &str) -> Self {
        let mut circles: Vec<_> = (0..len)
            .map(|i| name == "homogeneous" || i % 7 < 5)
            .collect();
        if name == "randomized" {
            let mut state = 0x4d59_5df4_d0f3_3173u64;
            for tail in (1..circles.len()).rev() {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                circles.swap(tail, (state % (tail as u64 + 1)) as usize);
            }
        } else {
            assert!(matches!(name, "homogeneous" | "predictable"));
        }
        let circle_count = circles.iter().filter(|&&circle| circle).count();
        Self {
            circles,
            circle_count,
        }
    }

    fn entries(&self) -> impl Iterator<Item = (usize, bool)> + '_ {
        self.circles.iter().copied().enumerate()
    }

    fn len(&self) -> usize {
        self.circles.len()
    }
}

fn circle(i: usize) -> Circle {
    Circle {
        radius: (i % 251) as u32,
    }
}

fn rectangle(i: usize) -> Rectangle {
    let value = (i % 251) as u64;
    Rectangle {
        width: value,
        height: 13,
        material: [31, 2],
    }
}

fn fold(hash: u64, score: u64) -> u64 {
    hash.rotate_left(7).wrapping_add(score)
}

struct Sample {
    insert: f64,
    walk: f64,
    ordered_sum: Option<(f64, u64)>,
    batch: Option<f64>,
    remove: f64,
    checksum: u64,
    batch_sum: Option<u64>,
    allocations: usize,
    live: usize,
    peak: usize,
}

struct Start {
    clock: Instant,
    bytes: usize,
    allocations: usize,
}

impl Start {
    fn new() -> Self {
        let bytes = LIVE.load(Relaxed);
        PEAK.store(bytes, Relaxed);
        Self {
            clock: Instant::now(),
            bytes,
            allocations: ALLOCS.load(Relaxed),
        }
    }

    fn end_insert(&self) -> Sample {
        Sample {
            insert: self.clock.elapsed().as_secs_f64() * 1000.0,
            allocations: ALLOCS.load(Relaxed) - self.allocations,
            live: LIVE.load(Relaxed) - self.bytes,
            peak: PEAK.load(Relaxed) - self.bytes,
            walk: 0.0,
            ordered_sum: None,
            batch: None,
            remove: 0.0,
            checksum: 0,
            batch_sum: None,
        }
    }
}

fn ordered_walk<T>(items: &[T], rounds: usize, sample: &mut Sample, score: impl Fn(&T) -> u64) {
    let clock = Instant::now();
    let mut checksum = 0;
    for _ in 0..rounds {
        for item in black_box(items) {
            checksum = fold(checksum, score(item));
        }
    }
    sample.walk = clock.elapsed().as_secs_f64() * 1000.0;
    sample.checksum = checksum;
}

fn pop_all<T>(items: &mut Vec<T>, sample: &mut Sample) {
    let clock = Instant::now();
    while let Some(item) = items.pop() {
        drop(black_box(item));
    }
    sample.remove = clock.elapsed().as_secs_f64() * 1000.0;
}

#[cfg(boxed)]
fn run(workload: &Workload, rounds: usize) -> Sample {
    let start = Start::new();
    let mut items: Vec<Box<dyn Shape>> = Vec::with_capacity(workload.len());
    for (i, is_circle) in workload.entries() {
        let item: Box<dyn Shape> = if is_circle {
            Box::new(circle(i))
        } else {
            Box::new(rectangle(i))
        };
        items.push(item);
    }
    let mut sample = start.end_insert();
    ordered_walk(&items, rounds, &mut sample, |item| item.score());
    pop_all(&mut items, &mut sample);
    sample
}

#[cfg(enum_storage)]
enum ShapeValue {
    Circle(Circle),
    Rectangle(Rectangle),
}

#[cfg(enum_storage)]
impl Shape for ShapeValue {
    fn score(&self) -> u64 {
        match self {
            Self::Circle(item) => item.score(),
            Self::Rectangle(item) => item.score(),
        }
    }
}

#[cfg(enum_storage)]
fn run(workload: &Workload, rounds: usize) -> Sample {
    let start = Start::new();
    let mut items = Vec::with_capacity(workload.len());
    for (i, is_circle) in workload.entries() {
        items.push(if is_circle {
            ShapeValue::Circle(circle(i))
        } else {
            ShapeValue::Rectangle(rectangle(i))
        });
    }
    let mut sample = start.end_insert();
    ordered_walk(&items, rounds, &mut sample, |item| item.score());
    pop_all(&mut items, &mut sample);
    sample
}

#[cfg(generic)]
fn run(workload: &Workload, rounds: usize) -> Sample {
    assert_eq!(workload.circle_count, workload.len());
    run_concrete(workload.len(), rounds, circle)
}

#[cfg(generic)]
fn run_concrete<T: Shape>(len: usize, rounds: usize, make: impl Fn(usize) -> T) -> Sample {
    let start = Start::new();
    let mut items = Vec::with_capacity(len);
    for i in 0..len {
        items.push(make(i));
    }
    let mut sample = start.end_insert();
    ordered_walk(&items, rounds, &mut sample, |item| item.score());
    pop_all(&mut items, &mut sample);
    sample
}

#[cfg(any(grouped, borrowed))]
fn groups(workload: &Workload) -> (Vec<Circle>, Vec<Rectangle>) {
    let mut circles = Vec::with_capacity(workload.circle_count);
    let mut rectangles = Vec::with_capacity(workload.len() - workload.circle_count);
    for (i, is_circle) in workload.entries() {
        if is_circle {
            circles.push(circle(i));
        } else {
            rectangles.push(rectangle(i));
        }
    }
    (circles, rectangles)
}

#[cfg(borrowed)]
fn run(workload: &Workload, rounds: usize) -> Sample {
    let start = Start::new();
    let (circles, rectangles) = groups(workload);
    let mut circles = circles.iter();
    let mut rectangles = rectangles.iter();
    let mut items: Vec<&dyn Shape> = Vec::with_capacity(workload.len());
    for (_, is_circle) in workload.entries() {
        let item: &dyn Shape = if is_circle {
            circles.next().unwrap()
        } else {
            rectangles.next().unwrap()
        };
        items.push(item);
    }
    let mut sample = start.end_insert();
    ordered_walk(&items, rounds, &mut sample, |item| item.score());
    pop_all(&mut items, &mut sample);
    sample
}

#[cfg(grouped)]
fn grouped_score(circles: &[Circle], rectangles: &[Rectangle], entry: u32) -> u64 {
    if entry & RECTANGLE == 0 {
        circles[entry as usize].score()
    } else {
        rectangles[(entry & !RECTANGLE) as usize].score()
    }
}

#[cfg(grouped)]
fn run(workload: &Workload, rounds: usize) -> Sample {
    let start = Start::new();
    let (mut circles, mut rectangles) = groups(workload);
    let mut order = Vec::with_capacity(workload.len());
    let (mut next_circle, mut next_rectangle) = (0u32, 0u32);
    for (_, is_circle) in workload.entries() {
        if is_circle {
            order.push(next_circle);
            next_circle += 1;
        } else {
            order.push(next_rectangle | RECTANGLE);
            next_rectangle += 1;
        }
    }
    let mut sample = start.end_insert();
    ordered_walk(&order, rounds, &mut sample, |&entry| {
        grouped_score(&circles, &rectangles, entry)
    });
    let clock = Instant::now();
    let mut ordered_sum = 0;
    for _ in 0..rounds {
        for &entry in black_box(&order) {
            ordered_sum += grouped_score(&circles, &rectangles, entry);
        }
    }
    sample.ordered_sum = Some((clock.elapsed().as_secs_f64() * 1000.0, ordered_sum));
    let clock = Instant::now();
    let mut batch_sum = 0;
    for _ in 0..rounds {
        for item in black_box(&circles) {
            batch_sum += item.score();
        }
        for item in black_box(&rectangles) {
            batch_sum += item.score();
        }
    }
    sample.batch = Some(clock.elapsed().as_secs_f64() * 1000.0);
    sample.batch_sum = Some(batch_sum);
    let clock = Instant::now();
    while let Some(entry) = order.pop() {
        if entry & RECTANGLE == 0 {
            black_box(circles.pop());
        } else {
            black_box(rectangles.pop());
        }
    }
    sample.remove = clock.elapsed().as_secs_f64() * 1000.0;
    sample
}

fn main() {
    let mut args = std::env::args().skip(1);
    let len: usize = args.next().unwrap().parse().unwrap();
    let rounds: usize = args.next().unwrap().parse().unwrap();
    assert!((1..=1_000_000).contains(&len) && (1..=100).contains(&rounds));
    let name = args.next().unwrap_or_else(|| "predictable".to_owned());
    let workload = Workload::new(len, &name);
    let sample = run(&workload, rounds);
    let json_number =
        |value: Option<f64>| value.map_or_else(|| "null".to_owned(), |n| n.to_string());
    let json_count =
        |value: Option<u64>| value.map_or_else(|| "null".to_owned(), |n| n.to_string());
    println!(
        "{{\"insert_ms\":{},\"walk_ms\":{},\"ordered_sum_ms\":{},\"batch_ms\":{},\"remove_ms\":{},\"allocations\":{},\"live_bytes\":{},\"peak_bytes\":{},\"checksum\":{},\"ordered_sum\":{},\"batch_sum\":{}}}",
        sample.insert,
        sample.walk,
        json_number(sample.ordered_sum.map(|(ms, _)| ms)),
        json_number(sample.batch),
        sample.remove,
        sample.allocations,
        sample.live,
        sample.peak,
        sample.checksum,
        json_count(sample.ordered_sum.map(|(_, count)| count)),
        json_count(sample.batch_sum),
    );
}
