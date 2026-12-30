#include <stdint.h>
#include <stddef.h>
typedef struct { int32_t hits; } State;
typedef struct { int32_t amount, observed; } Environment;
typedef int32_t (*Visitor)(State*, Environment*);
_Static_assert(sizeof(State)==4 && _Alignof(State)==4, "state layout");
_Static_assert(sizeof(Environment)==8 && _Alignof(Environment)==4, "environment layout");
_Static_assert(offsetof(Environment, observed)==4, "environment field");
int32_t lend(Visitor callback, Environment *environment) {
    State object = { 40 };
    if (!callback || !environment) return -1;
    int32_t result = callback(&object, environment);
    return object.hits == 42 && environment->observed == 42 ? result : -1;
}
