//! Host layout experiment. Run with rustc --edition=2024 -C opt-level=3.
use std::{
    hint::black_box,
    mem::size_of,
    time::{Duration, Instant},
};

const SALT: u64 = 0x749b_93cf_b206_8ed3;

#[derive(Clone, Copy)]
#[repr(C, u8)]
enum Fixed<const C: usize, const R: usize> {
    Unit,
    Common([u64; C]),
    Rare([u64; R]),
}

#[repr(C, u8)]
enum Indirect<const C: usize, const R: usize> {
    Unit,
    Common([u64; C]),
    Rare(Box<[u64; R]>),
}

struct Sequential<const C: usize, const R: usize>(Vec<u64>);

struct Indexed<const C: usize, const R: usize> {
    tags: Vec<u8>,
    offsets: Vec<u32>,
    common: Vec<[u64; C]>,
    rare: Vec<[u64; R]>,
}

trait Slots {
    fn each(&self, visit: impl FnMut(u8, &[u64]));
    fn each_mut(&mut self, visit: impl FnMut(&mut [u64]));
    fn at(&self, index: usize) -> (u8, &[u64]);
    fn at_mut(&mut self, index: usize) -> &mut [u64];
}

impl<const C: usize, const R: usize> Slots for Vec<Fixed<C, R>> {
    fn each(&self, mut visit: impl FnMut(u8, &[u64])) {
        for slot in self {
            match slot {
                Fixed::Unit => visit(0, &[]),
                Fixed::Common(words) => visit(1, words),
                Fixed::Rare(words) => visit(2, words),
            }
        }
    }

    fn each_mut(&mut self, mut visit: impl FnMut(&mut [u64])) {
        for slot in self {
            match slot {
                Fixed::Unit => visit(&mut []),
                Fixed::Common(words) => visit(words),
                Fixed::Rare(words) => visit(words),
            }
        }
    }

    fn at(&self, index: usize) -> (u8, &[u64]) {
        match &self[index] {
            Fixed::Unit => (0, &[]),
            Fixed::Common(words) => (1, words),
            Fixed::Rare(words) => (2, words),
        }
    }

    fn at_mut(&mut self, index: usize) -> &mut [u64] {
        match &mut self[index] {
            Fixed::Unit => &mut [],
            Fixed::Common(words) => words,
            Fixed::Rare(words) => words,
        }
    }
}

impl<const C: usize, const R: usize> Slots for Vec<Indirect<C, R>> {
    fn each(&self, mut visit: impl FnMut(u8, &[u64])) {
        for slot in self {
            match slot {
                Indirect::Unit => visit(0, &[]),
                Indirect::Common(words) => visit(1, words),
                Indirect::Rare(words) => visit(2, words.as_slice()),
            }
        }
    }

    fn each_mut(&mut self, mut visit: impl FnMut(&mut [u64])) {
        for slot in self {
            match slot {
                Indirect::Unit => visit(&mut []),
                Indirect::Common(words) => visit(words),
                Indirect::Rare(words) => visit(words.as_mut_slice()),
            }
        }
    }

    fn at(&self, index: usize) -> (u8, &[u64]) {
        match &self[index] {
            Indirect::Unit => (0, &[]),
            Indirect::Common(words) => (1, words),
            Indirect::Rare(words) => (2, words.as_slice()),
        }
    }

    fn at_mut(&mut self, index: usize) -> &mut [u64] {
        match &mut self[index] {
            Indirect::Unit => &mut [],
            Indirect::Common(words) => words,
            Indirect::Rare(words) => words.as_mut_slice(),
        }
    }
}

impl<const C: usize, const R: usize> Sequential<C, R> {
    fn words(tag: u64) -> usize {
        match tag {
            0 => 0,
            1 => C,
            2 => R,
            _ => unreachable!("all slots were constructed from the typed input"),
        }
    }
}

impl<const C: usize, const R: usize> Slots for Sequential<C, R> {
    fn each(&self, mut visit: impl FnMut(u8, &[u64])) {
        let mut remaining = self.0.as_slice();
        while let Some((&tag, data)) = remaining.split_first() {
            let (payload, rest) = data.split_at(Self::words(tag));
            visit(tag as u8, payload);
            remaining = rest;
        }
    }

    fn each_mut(&mut self, mut visit: impl FnMut(&mut [u64])) {
        let mut remaining = self.0.as_mut_slice();
        while let Some((tag, data)) = remaining.split_first_mut() {
            let (payload, rest) = data.split_at_mut(Self::words(*tag));
            visit(payload);
            remaining = rest;
        }
    }

    fn at(&self, _: usize) -> (u8, &[u64]) {
        unreachable!("sequential storage does not supply random access")
    }

    fn at_mut(&mut self, _: usize) -> &mut [u64] {
        unreachable!("sequential storage does not supply random access")
    }
}

impl<const C: usize, const R: usize> Slots for Indexed<C, R> {
    fn each(&self, mut visit: impl FnMut(u8, &[u64])) {
        for index in 0..self.tags.len() {
            let (tag, words) = self.at(index);
            visit(tag, words);
        }
    }

    fn each_mut(&mut self, mut visit: impl FnMut(&mut [u64])) {
        for index in 0..self.tags.len() {
            visit(self.at_mut(index));
        }
    }

    fn at(&self, index: usize) -> (u8, &[u64]) {
        let offset = self.offsets[index] as usize;
        match self.tags[index] {
            0 => (0, &[]),
            1 => (1, &self.common[offset]),
            2 => (2, &self.rare[offset]),
            _ => unreachable!("invalid type ID"),
        }
    }

    fn at_mut(&mut self, index: usize) -> &mut [u64] {
        let offset = self.offsets[index] as usize;
        match self.tags[index] {
            0 => &mut [],
            1 => &mut self.common[offset],
            2 => &mut self.rare[offset],
            _ => unreachable!("invalid type ID"),
        }
    }
}

#[inline]
fn visit(sum: u64, tag: u8, payload: &[u64]) -> u64 {
    // Read a dispatch key and the last field of each ordinary payload. A rare
    // record also uses its middle field, as when inspecting an asset or event.
    let first = payload.first().copied().unwrap_or(0);
    let last = payload.last().copied().unwrap_or(0);
    let extra = if tag == 2 {
        payload[payload.len() / 2]
    } else {
        0
    };
    sum.wrapping_add(first ^ last.rotate_left(13) ^ extra ^ u64::from(tag))
}

#[inline(never)]
fn scan(data: &impl Slots) -> u64 {
    let mut sum = 0;
    data.each(|tag, words| sum = visit(sum, tag, words));
    sum
}

#[inline(never)]
fn random(data: &impl Slots, order: &[usize]) -> u64 {
    let mut sum = 0;
    for &index in order {
        let (tag, words) = data.at(index);
        sum = visit(sum, tag, words);
    }
    sum
}

#[inline(never)]
fn mutate(data: &mut impl Slots, salt: u64) {
    data.each_mut(|words| {
        if let Some(first) = words.first_mut() {
            *first ^= salt;
        }
    });
}

#[inline(never)]
fn random_mutate(data: &mut impl Slots, order: &[usize], salt: u64) {
    for &index in order {
        if let Some(first) = data.at_mut(index).first_mut() {
            *first ^= salt;
        }
    }
}

// Check every stored word, independently of the smaller timed projection.
fn digest(data: &impl Slots) -> u64 {
    let mut sum = 0xa3d6_2f61_ea70_348bu64;
    data.each(|tag, words| {
        sum = sum.rotate_left(7) ^ u64::from(tag);
        for word in words {
            sum = sum.rotate_left(7) ^ word;
        }
    });
    sum
}

fn next(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}

fn measure<T>(samples: usize, count: usize, mut task: impl FnMut() -> T) -> f64 {
    black_box(task());
    let mut times = Vec::with_capacity(samples);
    for _ in 0..samples {
        let started = Instant::now();
        black_box(task());
        times.push(started.elapsed());
    }
    times.sort_unstable();
    times[samples / 2].as_secs_f64() * 1e9 / count as f64
}

fn timed<T>(build: impl FnOnce() -> T) -> (T, Duration) {
    let started = Instant::now();
    let value = build();
    (value, started.elapsed())
}

struct Sample<'a> {
    workload: &'a str,
    name: &'a str,
    count: usize,
    seed: u64,
    stride: usize,
    bytes: usize,
    allocations: usize,
    build: Duration,
}

fn row(
    sample: Sample<'_>,
    mut data: impl Slots,
    order: Option<&[usize]>,
    scan_samples: usize,
    expected: Results,
) {
    let input = digest(&data);
    assert_eq!(input, expected.input);
    assert_eq!(scan(&data), expected.scan);
    if let Some(order) = order {
        assert_eq!(random(&data, order), expected.random);
        random_mutate(&mut data, order, SALT);
        assert_eq!(digest(&data), expected.random_edited);
        random_mutate(&mut data, order, SALT);
        assert_eq!(digest(&data), input);
    }
    mutate(&mut data, SALT);
    assert_eq!(digest(&data), expected.edited);
    mutate(&mut data, SALT);
    assert_eq!(digest(&data), input);

    let scan_ns = measure(scan_samples, sample.count, || scan(black_box(&data)));
    let random_ns = order.map(|order| {
        measure(scan_samples, order.len(), || {
            random(black_box(&data), black_box(order))
        })
    });
    let edit_ns = measure(scan_samples, sample.count, || {
        mutate(black_box(&mut data), SALT)
    });
    let random_edit_ns = order.map(|order| {
        measure(scan_samples, order.len(), || {
            random_mutate(black_box(&mut data), black_box(order), SALT)
        })
    });
    let column = |value: Option<f64>| value.map_or_else(|| "-".into(), |ns| format!("{ns:.2}"));
    println!(
        "{},{},{},{},{},{},{},{:.3},{scan_ns:.2},{},{edit_ns:.2},{},{input:016x}",
        sample.workload,
        sample.name,
        sample.count,
        sample.seed,
        if sample.stride == 0 {
            "-".into()
        } else {
            sample.stride.to_string()
        },
        sample.bytes,
        sample.allocations,
        sample.build.as_secs_f64() * 1000.0,
        column(random_ns),
        column(random_edit_ns),
    );
}

#[derive(Clone, Copy)]
struct Workload {
    name: &'static str,
    unit_percent: u64,
    rare_percent: u64,
    seed: u64,
}

#[derive(Clone, Copy)]
struct Results {
    input: u64,
    scan: u64,
    random: u64,
    edited: u64,
    random_edited: u64,
}

fn run<const C: usize, const R: usize>(workload: Workload, count: usize, samples: usize) {
    let mut state = workload.seed;
    let mut unit_count = 0;
    let mut common_count = 0;
    let mut rare_count = 0;
    let input = {
        let mut data = Vec::with_capacity(count);
        for _ in 0..count {
            let key = next(&mut state) % 100;
            data.push(if key < workload.unit_percent {
                unit_count += 1;
                Fixed::Unit
            } else if key < workload.unit_percent + workload.rare_percent {
                rare_count += 1;
                Fixed::Rare(std::array::from_fn(|_| next(&mut state)))
            } else {
                common_count += 1;
                Fixed::Common(std::array::from_fn(|_| next(&mut state)))
            });
        }
        data
    };
    let mut order: Vec<_> = (0..count).collect();
    for i in (1..count).rev() {
        order.swap(i, next(&mut state) as usize % (i + 1));
    }
    let (mut fixed, fixed_build) = timed(|| input.clone());
    let (indirect, indirect_build) = timed(|| {
        input
            .iter()
            .map(|slot| match slot {
                Fixed::Unit => Indirect::Unit,
                Fixed::Common(words) => Indirect::Common(*words),
                Fixed::Rare(words) => Indirect::Rare(Box::new(*words)),
            })
            .collect::<Vec<_>>()
    });
    let (sequential, sequential_build) = timed(|| {
        let mut words = Vec::with_capacity(count + common_count * C + rare_count * R);
        input.each(|tag, data| {
            words.push(u64::from(tag));
            words.extend_from_slice(data);
        });
        Sequential::<C, R>(words)
    });
    let (indexed, indexed_build) = timed(|| {
        let mut indexed = Indexed {
            tags: Vec::with_capacity(count),
            offsets: Vec::with_capacity(count),
            common: Vec::with_capacity(common_count),
            rare: Vec::with_capacity(rare_count),
        };
        for slot in &input {
            match slot {
                Fixed::Unit => {
                    indexed.tags.push(0);
                    indexed.offsets.push(0);
                }
                Fixed::Common(words) => {
                    indexed.tags.push(1);
                    indexed.offsets.push(indexed.common.len() as u32);
                    indexed.common.push(*words);
                }
                Fixed::Rare(words) => {
                    indexed.tags.push(2);
                    indexed.offsets.push(indexed.rare.len() as u32);
                    indexed.rare.push(*words);
                }
            }
        }
        indexed
    });
    drop(input);

    // Compute the reference outcomes with direct typed Rust pattern matching.
    let input = digest(&fixed);
    let reference_scan = scan(&fixed);
    let reference_random = random(&fixed, &order);
    let edit = |slot: &mut Fixed<C, R>| match slot {
        Fixed::Unit => {}
        Fixed::Common(words) => words[0] ^= SALT,
        Fixed::Rare(words) => words[0] ^= SALT,
    };
    fixed.iter_mut().for_each(edit);
    let edited = digest(&fixed);
    fixed.iter_mut().for_each(edit);
    for &index in &order {
        edit(&mut fixed[index]);
    }
    let random_edited = digest(&fixed);
    for &index in &order {
        edit(&mut fixed[index]);
    }
    let expected = Results {
        input,
        scan: reference_scan,
        random: reference_random,
        edited,
        random_edited,
    };
    eprintln!(
        "{}: unit={unit_count}, common={common_count}x{}, rare={rare_count}x{} bytes, checksum={:016x}",
        workload.name,
        C * 8,
        R * 8,
        expected.input
    );

    let order = Some(order.as_slice());
    let sample = |name, stride, bytes, allocations, build| Sample {
        workload: workload.name,
        name,
        count,
        seed: workload.seed,
        stride,
        bytes,
        allocations,
        build,
    };
    let fixed_stride = size_of::<Fixed<C, R>>();
    row(
        sample(
            "fixed",
            fixed_stride,
            fixed_stride * fixed.capacity(),
            1,
            fixed_build,
        ),
        fixed,
        order,
        samples,
        expected,
    );
    let indirect_stride = size_of::<Indirect<C, R>>();
    row(
        sample(
            "indirect",
            indirect_stride,
            indirect.capacity() * indirect_stride + rare_count * R * 8,
            1 + rare_count,
            indirect_build,
        ),
        indirect,
        order,
        samples,
        expected,
    );
    row(
        sample(
            "sequential",
            0,
            sequential.0.capacity() * 8,
            1,
            sequential_build,
        ),
        sequential,
        None,
        samples,
        expected,
    );
    row(
        sample(
            "indexed",
            0,
            indexed.tags.capacity()
                + indexed.offsets.capacity() * 4
                + indexed.common.capacity() * C * 8
                + indexed.rare.capacity() * R * 8,
            2 + usize::from(common_count > 0) + usize::from(rare_count > 0),
            indexed_build,
        ),
        indexed,
        order,
        samples,
        expected,
    );
}

fn main() {
    let mut args = std::env::args().skip(1);
    let parse = |value: Option<String>, default| {
        value.map_or(default, |text| {
            text.parse::<usize>().expect("positive integer")
        })
    };
    let count = parse(args.next(), 131_072);
    let samples = parse(args.next(), 17);
    assert!(
        count > 0 && count <= 1_000_000 && samples > 0 && args.next().is_none(),
        "usage: adt_layout [slots=131072] [samples=17]"
    );
    println!(
        "workload,layout,slots,seed,stride_bytes,heap_bytes,allocations,construction_ms,scan_ns_per_slot,random_ns_per_slot,edit_ns_per_slot,random_edit_ns_per_slot,digest"
    );
    // Payload words model ordinary commands (IDs, coordinates and handles) and
    // rare batches, snapshots, literals or embedded asset metadata.
    run::<4, 24>(
        Workload {
            name: "render",
            unit_percent: 8,
            rare_percent: 3,
            seed: 1627,
        },
        count,
        samples,
    );
    run::<3, 16>(
        Workload {
            name: "replay",
            unit_percent: 12,
            rare_percent: 2,
            seed: 6247,
        },
        count,
        samples,
    );
    run::<2, 32>(
        Workload {
            name: "ast",
            unit_percent: 15,
            rare_percent: 5,
            seed: 9929,
        },
        count,
        samples,
    );
    run::<5, 48>(
        Workload {
            name: "registry",
            unit_percent: 3,
            rare_percent: 9,
            seed: 4111,
        },
        count,
        samples,
    );
}
