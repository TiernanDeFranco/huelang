# Resident GPU scalar computation

Metal on unified-memory Macs is the first resident compute backend. No window,
swapchain, graphics frame, graphics resource pools, CPU fallback, or runtime
shader source compiler is used. Ordinary independently verified Hue functions
with signature (T,u32)->T are compiled to the same native scalar shader ABI
as gpu::prepare_fn. T is u32, i32 or the supported strict Metal f32 profile. Native packed u16/i16 resident storage is also supported on the separate Apple7+ profile; see the gpu_packed16_resident example.

    use std::gpu::resident;
    fn scale(v:f32,index:u32)->f32 {v*0.5}
    @fn main()->i32 {
        let mut s:i32=0;
        let d=resident::open@(&mut s);if d.is_null(){return 1;}
        let k=#resident::prepare_fn[d,scale,7,&mut s];
        if k.is_null(){resident::close_device(d);return 2;}
        let a=#resident::allocate[f32,d,4,&mut s];
        if a.is_null(){resident::close_kernel(k);resident::close_device(d);return 3;}
        let b=#resident::allocate[f32,d,4,&mut s];
        if b.is_null(){resident::close_buffer(a);resident::close_kernel(k);resident::close_device(d);return 4;}
        resident::close_device(d);
        let values:[f32;4]=[1.0,2.0,3.0,4.0];
        let mut out:[f32;4]=[0.0,0.0,0.0,0.0];
        s=resident::upload(a,&values);
        if s==resident::ok(){s=resident::dispatch(k,a,b,4);}
        if s==resident::ok(){s=resident::dispatch(k,b,a,4);}
        if s==resident::ok(){s=resident::download(a,&mut out);}
        resident::close_buffer(b);resident::close_buffer(a);resident::close_kernel(k);
        s
    }

Device, Buffer and Kernel have distinct checked close protocols. Resource
owners must be closed exactly once. The handle aliases are opaque; the
compiler checks the matching release operation and liveness, while the native
provider checks exact device identity, type kind and lengths on each dispatch.
Every prepared kernel or buffer retains the original device and queue.
Closing the Device handle prevents further acquisition via that handle; it
does not invalidate children. Closing the last child releases the actual
device allocation. No reopen or hidden clone of the device occurs.

Buffers are persistent real MTLBuffers with shared storage on unified memory.
Allocation reserves capacity and initially exposes no initialized elements.
Upload initializes a prefix and only copies the explicit input slice; the
rest of any previously initialized prefix is retained. Dispatch writes and
initializes a destination prefix. Download reads only initialized prefixes and
copies only to the explicit output slice. The count may be zero. Dispatch
rejects input/output identity alias, cross-device buffers, wrong element
kinds, uninitialized input, excess capacity, or excess workgroups before
submission; pre-submit failures do not modify output. A submitted command
failure invalidates the destination prefix rather than exposing stale or
partial results. Every successful dispatch synchronously waits for native
completion; commands share a synchronized queue. Driver command objects can
allocate internally. The CPU neither reuploads nor reads back data between
resident dispatches, but explicit uploads/downloads still use memcpy; this
is not zero-copy aliasing of arbitrary application slices.

The native fixture exercises signed boundary values and ping-pong dispatch
with one upload and a final download, unsigned wrapping inputs, finite float
values, partial workgroups, close-owner-then-use-child, same/cross-device and
kind guards, capacity and initialized-prefix sentinels. Unsupported platforms,
vectors, loops, arbitrary multi-buffer kernels and parallel reductions remain
separate profiles. Use the existing gpu::map when explicit residency is
unnecessary.
