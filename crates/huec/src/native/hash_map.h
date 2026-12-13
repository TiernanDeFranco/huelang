#ifndef HUE_HASH_MAP_H
#define HUE_HASH_MAP_H

#include <stdbool.h>
#include <stddef.h>

typedef struct {
    struct hue_hash_bucket *data;
    size_t len;
    size_t cap;
} hue_hash_map;

_Static_assert(sizeof(hue_hash_map) == 24 && _Alignof(hue_hash_map) == 8,
               "Hue HashMap ABI");

bool hue_hash_map_insert(hue_hash_map *, const unsigned char *, size_t,
                         const void *, size_t, bool);
bool hue_hash_map_get(const hue_hash_map *, const unsigned char *, size_t,
                      void *, size_t);
bool hue_hash_map_remove(hue_hash_map *, const unsigned char *, size_t,
                         void *, size_t);
void hue_hash_map_drop(hue_hash_map *);

#endif
