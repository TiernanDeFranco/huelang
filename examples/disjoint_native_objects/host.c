#include <stdint.h>
typedef struct State { int32_t hits, bonus; } State;
extern int32_t peer_read_write(const State *, State *);
extern int32_t peer_both(State *, State *);
int32_t host_test(void) {
    State owner = {1, 2}, peer = {10, 99};
    if (peer_read_write(&peer, &owner) != 1 || owner.hits != 77 || peer.hits != 10 || peer.bonus != 99) return 1;
    if (peer_both(&owner, &peer) != 12 || owner.hits != 12 || peer.hits != 37 || owner.bonus != 2 || peer.bonus != 99) return 2;
    return 0;
}
