use std::hint::black_box;

trait Shape {
    fn score(&self) -> u8;
}

struct Circle(u8);

#[repr(align(16))]
struct Rectangle(u8);

impl Shape for Circle {
    #[inline(never)]
    fn score(&self) -> u8 {
        self.0
    }
}

impl Shape for Rectangle {
    #[inline(never)]
    fn score(&self) -> u8 {
        self.0
    }
}

#[cfg(growable_enum)]
#[repr(C)]
enum Owned {
    Circle(Circle),
    Rectangle(Rectangle),
}

#[cfg(growable_enum)]
impl Shape for Owned {
    #[inline(never)]
    fn score(&self) -> u8 {
        match self {
            Self::Circle(value) => value.score(),
            Self::Rectangle(value) => value.score(),
        }
    }
}

#[cfg(growable_boxed)]
type Owned = Box<dyn Shape>;

#[cfg(growable_enum)]
const _: () = assert!(size_of::<Owned>() == 32 && align_of::<Owned>() == 16);

fn reserve_one<T>(items: &mut Vec<T>) -> bool {
    let capacity = items.capacity();
    if items.len() != capacity {
        return true;
    }
    let target = capacity.saturating_mul(2).max(4);
    target > capacity && items.try_reserve_exact(target - capacity).is_ok()
}

fn push<T>(items: &mut Vec<T>, candidate: T) -> bool {
    push_with(items, || candidate)
}

fn push_with<T>(items: &mut Vec<T>, candidate: impl FnOnce() -> T) -> bool {
    if !reserve_one(items) {
        return false;
    }
    items.push(candidate());
    true
}

fn circle(items: &mut Vec<Owned>, radius: u8) -> bool {
    #[cfg(growable_enum)]
    return push(items, Owned::Circle(Circle(radius)));
    #[cfg(growable_boxed)]
    return push_with(items, || Box::new(Circle(radius)));
}

fn rectangle(items: &mut Vec<Owned>, width: u8) -> bool {
    #[cfg(growable_enum)]
    return push(items, Owned::Rectangle(Rectangle(width)));
    #[cfg(growable_boxed)]
    return push_with(items, || Box::new(Rectangle(width)));
}

fn borrowed(item: &Owned) -> &dyn Shape {
    #[cfg(growable_enum)]
    return match item {
        Owned::Circle(value) => value,
        Owned::Rectangle(value) => value,
    };
    #[cfg(growable_boxed)]
    return item.as_ref();
}

#[inline(never)]
fn ordered(shapes: &[&dyn Shape]) -> i32 {
    let mut checksum = 0;
    for shape in shapes {
        checksum = checksum * 10 + i32::from(shape.score());
    }
    checksum
}

#[inline(never)]
fn workload() -> i32 {
    let mut shapes = Vec::<Owned>::new();
    if !circle(&mut shapes, 1) {
        return 10;
    }
    if !rectangle(&mut shapes, 2) {
        return 11;
    }
    if !circle(&mut shapes, 3) {
        return 12;
    }
    if !rectangle(&mut shapes, 4) {
        return 13;
    }
    if !circle(&mut shapes, 5) {
        return if borrowed(&shapes[0]).score() == 1 {
            14
        } else {
            3
        };
    }

    let mut views = Vec::<&dyn Shape>::new();
    for (index, shape) in shapes.iter().enumerate() {
        if !push(&mut views, borrowed(shape)) {
            return 15 + index as i32;
        }
    }
    if ordered(black_box(&views)) != 12345 {
        return 1;
    }
    let mut checksum = 0;
    for shape in black_box(&shapes) {
        #[cfg(growable_enum)]
        let score = shape.score();
        #[cfg(growable_boxed)]
        let score = shape.as_ref().score();
        checksum = checksum * 10 + i32::from(score);
    }
    if checksum != 12345 {
        return 2;
    }
    if Circle(black_box(9)).score() != 9 {
        return 4;
    }
    0
}
