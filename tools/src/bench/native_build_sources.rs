// Representative telemetry workload source fragments.
pub const PROTOCOL: &str = r###"export trait Read<T> {
    export fn read(&self, index: usize) -> T
        req: [index < 2]
        ens: [result >= 0];
}

export fn observe<T: Read<i32>>(input: &T, index: usize) -> i32
    req: [index < 2]
    ens: [result >= 0]
{
    input.read(index)
}
"###;
pub const MODEL: &str = r###"export struct Sensor { export channels: [i32; 2], }
"###;
pub const ADAPTER: &str = r###"export impl protocol::lib::Read<i32> for model::lib::Sensor {
    fn read(&self, index: usize) -> i32 {
        let sample = (*self).channels[index];
        if sample >= 0 {
            return sample;
        }
        FALLBACK
    }
}
"###;
pub const HEADER: &str = r###"use model::lib::Sensor;
use std::array::get_i32;
use std::memory::read_i32;
use impl adapter_a::lib::Read<i32> for Sensor;

"###;
pub const LANE: &str = r###"fn lane_NUM(sensor: &Sensor, payload: i32) -> i32
    ens: [result >= 0]
{
    let mut scratch = payload;
    let address: ^mut i32 = ^mut scratch;
    *address = 7;
    let local_value = read_i32(&*address);
    [#assert: { *address >= 7 }]

    let calibration = [5, 10];
    let channel: usize = 0;
    let offset = get_i32(&calibration, channel);
    let measurement = protocol::lib::observe(sensor, channel);
    if local_value > offset && measurement > local_value {
        return measurement;
    }
    if measurement == 0 {
        return 1;
    }
    measurement
}

"###;
