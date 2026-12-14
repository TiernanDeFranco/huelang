#ifndef HUE_HASH_MAP_H
#define HUE_HASH_MAP_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

// The bytes hold a scalar, a unique box, or a three-word string owner.
// Only the latter two carry a release obligation in the first word.
typedef struct {
    unsigned char bytes[24];
    bool owned;
} hue_hash_value;

#ifdef HUE_HASH_SLOTS
// Reserved kinds cannot collide with program-local payload and array indices.
#define HUE_HASH_DIRECTORY UINT64_MAX
#define HUE_HASH_NODE (UINT64_MAX - 1)
#define HUE_HASH_KEY (UINT64_MAX - 2)
typedef struct hue_hash_key {
    struct hue_hash_key *next;
    unsigned char bytes[56];
} hue_hash_key;
typedef struct hue_hash_node {
    struct hue_hash_node *next;
    uint64_t hash;
    size_t len;
    union {
        unsigned char small[8];
        hue_hash_key *blocks;
    } key;
    hue_hash_value value;
} hue_hash_node;
typedef struct {
    hue_hash_node *chains[8];
} hue_hash_directory;
#endif

typedef struct {
#ifdef HUE_HASH_SLOTS
    hue_hash_directory *data;
#else
    struct hue_hash_bucket *data;
#endif
    size_t len;
    size_t cap;
} hue_hash_map;

_Static_assert(sizeof(hue_hash_map) == 24 && _Alignof(hue_hash_map) == 8,
               "Hue HashMap ABI");

bool hue_hash_map_insert(hue_hash_map *, const unsigned char *, size_t,
                         const void *, size_t, bool, bool, uint64_t);
bool hue_hash_map_contains(const hue_hash_map *, const unsigned char *, size_t);
bool hue_hash_map_get(const hue_hash_map *, const unsigned char *, size_t,
                      void *, size_t, uint64_t);
bool hue_hash_map_remove(hue_hash_map *, const unsigned char *, size_t,
                         void *, size_t);
void hue_hash_map_drop(hue_hash_map *);

#endif
