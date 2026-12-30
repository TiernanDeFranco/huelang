#include <stdint.h>
typedef struct State { int32_t hits; } State;
int32_t peer_read(const State *state, uint64_t token) {return token==1 ? state->hits : -1;}
int32_t peer_change(State *state, uint64_t token) {if(token==1 && state->hits==1) state->hits=7;return state->hits;}
