#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

struct hue_hash_bucket {
    uint64_t hash;
    unsigned char *key;
    size_t key_len;
    uint64_t value;
};

static uint64_t hue_hash_map_hash(const unsigned char *key, size_t len) {
    uint64_t hash = UINT64_C(14695981039346656037);
    for (size_t i = 0; i < len; ++i) {
        hash = (hash ^ key[i]) * UINT64_C(1099511628211);
    }
    return hash ? hash : 1;
}

static size_t hue_hash_map_find(const hue_hash_map *map, uint64_t hash,
                                const unsigned char *key, size_t key_len) {
    size_t mask = map->cap - 1;
    size_t slot = (size_t)hash & mask;
    while (map->data[slot].hash != 0) {
        const struct hue_hash_bucket *bucket = &map->data[slot];
        if (bucket->hash == hash && bucket->key_len == key_len &&
            (key_len == 0 || memcmp(bucket->key, key, key_len) == 0)) {
            return slot;
        }
        slot = (slot + 1) & mask;
    }
    return slot;
}

static bool hue_hash_map_grow(hue_hash_map *map) {
    if (map->cap > SIZE_MAX / sizeof(struct hue_hash_bucket) / 2) {
        return false;
    }
    size_t cap = map->cap ? map->cap * 2 : 8;
    struct hue_hash_bucket *data = calloc(cap, sizeof(*data));
    if (data == NULL) {
        return false;
    }
    for (size_t i = 0; i < map->cap; ++i) {
        const struct hue_hash_bucket *bucket = &map->data[i];
        if (bucket->hash != 0) {
            size_t slot = (size_t)bucket->hash & (cap - 1);
            while (data[slot].hash != 0) {
                slot = (slot + 1) & (cap - 1);
            }
            data[slot] = *bucket;
        }
    }
    free(map->data);
    map->data = data;
    map->cap = cap;
    return true;
}

bool hue_hash_map_insert(hue_hash_map *map, const unsigned char *key,
                         size_t key_len, const void *value, size_t value_size,
                         bool allow_alloc) {
    if (value_size == 0 || value_size > sizeof(uint64_t)) {
        return false;
    }
    uint64_t hash = hue_hash_map_hash(key, key_len);
    if (map->cap != 0) {
        size_t slot = hue_hash_map_find(map, hash, key, key_len);
        if (map->data[slot].hash != 0) {
            memcpy(&map->data[slot].value, value, value_size);
            return true;
        }
    }

    bool grow = map->cap == 0 || map->len >= map->cap - map->cap / 4;
    if (!allow_alloc && (grow || key_len != 0)) {
        return false;
    }

    unsigned char *copy = NULL;
    if (key_len != 0) {
        copy = malloc(key_len);
        if (copy == NULL) {
            return false;
        }
        memcpy(copy, key, key_len);
    }
    if (grow && !hue_hash_map_grow(map)) {
        free(copy);
        return false;
    }

    size_t slot = hue_hash_map_find(map, hash, key, key_len);
    struct hue_hash_bucket *bucket = &map->data[slot];
    bucket->hash = hash;
    bucket->key = copy;
    bucket->key_len = key_len;
    memcpy(&bucket->value, value, value_size);
    ++map->len;
    return true;
}

bool hue_hash_map_get(const hue_hash_map *map, const unsigned char *key,
                      size_t key_len, void *out, size_t value_size) {
    if (map->cap == 0 || value_size == 0 || value_size > sizeof(uint64_t)) {
        return false;
    }
    size_t slot = hue_hash_map_find(map, hue_hash_map_hash(key, key_len), key, key_len);
    if (map->data[slot].hash == 0) {
        return false;
    }
    memcpy(out, &map->data[slot].value, value_size);
    return true;
}

bool hue_hash_map_remove(hue_hash_map *map, const unsigned char *key,
                         size_t key_len, void *out, size_t value_size) {
    if (map->cap == 0 || value_size == 0 || value_size > sizeof(uint64_t)) {
        return false;
    }
    size_t hole = hue_hash_map_find(map, hue_hash_map_hash(key, key_len), key, key_len);
    struct hue_hash_bucket *data = map->data;
    if (data[hole].hash == 0) {
        return false;
    }
    memcpy(out, &data[hole].value, value_size);
    free(data[hole].key);

    // Shift every entry whose probe would have crossed the removed slot.
    size_t mask = map->cap - 1;
    size_t next = (hole + 1) & mask;
    while (data[next].hash != 0) {
        size_t home = (size_t)data[next].hash & mask;
        if (((hole - home) & mask) < ((next - home) & mask)) {
            data[hole] = data[next];
            hole = next;
        }
        next = (next + 1) & mask;
    }
    data[hole] = (struct hue_hash_bucket){0};
    --map->len;
    return true;
}

void hue_hash_map_drop(hue_hash_map *map) {
    for (size_t i = 0; i < map->cap; ++i) {
        free(map->data[i].key);
    }
    free(map->data);
    *map = (hue_hash_map){0};
}
