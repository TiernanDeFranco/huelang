#include "hue_bridge.h"
#include <cstdio>

int main() {
    std::puts("vendor startup");
    int32_t (*entry)() noexcept = &game_main;
    return entry();
}
