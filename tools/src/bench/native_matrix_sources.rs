// Matched native benchmark kernels.
pub const HUE: &str = r###"
fn lane(v: u32, key: u32) -> u32 {
    v.bit_and(65535).shl(7).bit_xor(v.shr(9)).bit_xor(key)
}
fn kernel(seed: u32) -> u32 {
    let mut v = seed;
@@BODY@@
    v
}
trusted C {
    uint32_t hue_bench_repeat(uint32_t (*run)(uint32_t), uint32_t n, uint32_t v) {
        for (uint32_t i = 0; i < n; ++i) v = run(v);
        return v % 251u;
    }
}
trusted ffi fn hue_bench_repeat(run: fn(u32) -> u32, n: u32, v: u32) -> u32
    ens: [result < 251]
    effects: [Call(run)];
fn main() -> i32 { i32(hue_bench_repeat(kernel, @@ROUNDS@@, @@START@@)) }
"###;
pub const C: &str = r###"
#include <stdint.h>
static uint32_t lane(uint32_t v, uint32_t key) {
    return ((v & 65535u) << 7) ^ (v >> 9) ^ key;
}
__attribute__((noinline)) static uint32_t kernel(uint32_t v) {
@@BODY@@
    return v;
}
int main(void) {
    uint32_t v = @@START@@u;
    for (uint32_t i = 0; i < @@ROUNDS@@u; ++i) v = kernel(v);
    return (int)(v % 251u);
}
"###;
pub const RUST: &str = r###"
fn lane(v: u32, key: u32) -> u32 { ((v & 65535) << 7) ^ (v >> 9) ^ key }
#[inline(never)] fn kernel(mut v: u32) -> u32 {
@@BODY@@
    v
}
fn main() {
    let mut v = @@START@@;
    for _ in 0..@@ROUNDS@@ { v = kernel(v); }
    std::process::exit((v % 251) as i32);
}
"###;
pub const ZIG: &str = r###"
fn lane(v: u32, key: u32) u32 { return ((v & 65535) << 7) ^ (v >> 9) ^ key; }
noinline fn kernel(seed: u32) u32 {
    var v = seed;
@@BODY@@
    return v;
}
pub fn main() u8 {
    var v: u32 = @@START@@;
    for (0..@@ROUNDS@@) |_| { v = kernel(v); }
    return @intCast(v % 251);
}
"###;
pub const ODIN: &str = r###"
package main
import "core:os"
lane :: proc(v, key: u32) -> u32 { return ((v & 65535) << 7) ~ (v >> 9) ~ key }
kernel :: #force_no_inline proc(seed: u32) -> u32 {
    v := seed
@@BODY@@
    return v
}
main :: proc() {
    v := u32(@@START@@)
    for _ in 0..<@@ROUNDS@@ { v = kernel(v) }
    os.exit(int(v % 251))
}
"###;
pub const GO: &str = r###"
package main
import "os"
func lane(v, key uint32) uint32 { return ((v & 65535) << 7) ^ (v >> 9) ^ key }
//go:noinline
func kernel(v uint32) uint32 {
@@BODY@@
    return v
}
func main() {
    v := uint32(@@START@@)
    for i := 0; i < @@ROUNDS@@; i++ { v = kernel(v) }
    os.Exit(int(v % 251))
}
"###;
