#include <stdint.h>
typedef struct State { int32_t hits; } State;
static State state = {40};
static int active;
State *open_state(int32_t enabled) {
    if (!enabled || active) return 0;
    active=1;
    return &state;
}
void close_state(State *loan) { if (loan == &state && active) active=0; }
int32_t read_state(void) { return active ? -2 : state.hits; }
