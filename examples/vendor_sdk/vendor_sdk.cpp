#include "vendor_sdk.h"
#include "hue_bridge.h"

namespace mock {
// Hold a native callback only for the synchronous invocation. A nested
// invocation restores its caller's callback, including on an exception.
using NativeTick = int32_t (*)(int32_t) noexcept;
thread_local NativeTick active_tick = nullptr;

struct CallbackScope {
    NativeTick previous;
    explicit CallbackScope(NativeTick tick) : previous(active_tick) { active_tick = tick; }
    ~CallbackScope() { active_tick = previous; }
};

class Engine {
public:
    int32_t frame(int32_t input, NativeTick tick) const {
        CallbackScope scope(tick);
        if (input < 0 || input > 100) throw input;
        return hue_cpp_tick(input) + 21;
    }
};
}

extern "C" int32_t vendor_cpp_observe(int32_t input) noexcept {
    return mock::active_tick ? mock::active_tick(input) : 0;
}

extern "C" int32_t vendor_cpp_bridge(int32_t input) noexcept {
    try {
        return mock::Engine{}.frame(input, [](int32_t value) noexcept -> int32_t {
            return value >= 0 && value <= 100 ? value + 3 : 0;
        });
    } catch (...) {
        return -901;
    }
}
