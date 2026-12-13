#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

static uint64_t hue_hash_map_hash(const unsigned char *key, size_t len) {
    uint64_t hash = UINT64_C(14695981039346656037);
    for (size_t i = 0; i < len; ++i) {
        hash = (hash ^ key[i]) * UINT64_C(1099511628211);
    }
    return hash ? hash : 1;
}

static void hue_hash_dispose(const hue_hash_value *value) {
    if (!value->owned) return;
    void *ptr;
    memcpy(&ptr, value->bytes, sizeof(ptr));
    if (!ptr) return;
#ifdef HUE_HASH_SLOTS
    hue_c_slot_release(ptr);
#else
    free(ptr);
#endif
}

#ifdef HUE_HASH_SLOTS

// A provider has 64 fixed-size slots. Grow by linking typed nodes into
// eight hash chains. The directory pins all subsequent requests to its
// issuer. The node stores short keys inline. Longer keys span typed blocks.
static void hue_hash_free_node(hue_hash_node *node) {
    if (node->len > sizeof(node->key.small)) {
        hue_hash_key *block = node->key.blocks;
        while (block) {
            hue_hash_key *next = block->next;
            hue_c_slot_release(block);
            block = next;
        }
    }
    hue_c_slot_release(node);
}

static bool hue_hash_matches(const hue_hash_node *node,
                             const unsigned char *key, size_t len) {
    if (node->len != len) return false;
    if (len <= sizeof(node->key.small))
        return len == 0 || memcmp(node->key.small, key, len) == 0;
    for (const hue_hash_key *block = node->key.blocks; block; block = block->next) {
        size_t n = len < sizeof(block->bytes) ? len : sizeof(block->bytes);
        if (memcmp(block->bytes, key, n) != 0) return false;
        key += n;
        len -= n;
    }
    return len == 0;
}

static hue_hash_node **hue_hash_chain(const hue_hash_map *map, uint64_t hash,
                                      const unsigned char *key, size_t len) {
    hue_hash_node **link = &map->data->chains[hash & 7];
    while (*link && ((*link)->hash != hash || !hue_hash_matches(*link, key, len)))
        link = &(*link)->next;
    return link;
}

static hue_hash_value *hue_hash_lookup(const hue_hash_map *map, uint64_t hash,
                                       const unsigned char *key, size_t len) {
    if (!map->data) return NULL;
    hue_hash_node *node = *hue_hash_chain(map, hash, key, len);
    return node ? &node->value : NULL;
}

static hue_hash_value *hue_hash_add(hue_hash_map *map, uint64_t hash,
                                    const unsigned char *key, size_t len,
                                    bool allow, uint64_t provider) {
    if (!allow) return NULL;
    hue_hash_directory *dir = map->data;
    if (!dir) {
        dir = hue_c_slot_alloc(provider, HUE_HASH_DIRECTORY, sizeof(*dir),
                               _Alignof(hue_hash_directory));
        if (!dir) return NULL;
        *dir = (hue_hash_directory){0};
    }
    hue_hash_node *node = hue_c_slot_reserve(provider, HUE_HASH_NODE, dir,
                                              sizeof(*node), _Alignof(hue_hash_node));
    if (!node) goto fail;
    *node = (hue_hash_node){.hash = hash, .len = len};
    if (len <= sizeof(node->key.small)) {
        if (len) memcpy(node->key.small, key, len);
    } else {
        node->key.blocks = NULL;
        hue_hash_key **tail = &node->key.blocks;
        while (len) {
            hue_hash_key *block = hue_c_slot_reserve(provider, HUE_HASH_KEY, dir,
                                                       sizeof(*block), _Alignof(hue_hash_key));
            if (!block) {
                hue_hash_free_node(node);
                goto fail;
            }
            size_t n = len < sizeof(block->bytes) ? len : sizeof(block->bytes);
            memcpy(block->bytes, key, n);
            block->next = NULL;
            *tail = block;
            tail = &block->next;
            key += n;
            len -= n;
        }
    }
    node->next = dir->chains[hash & 7];
    dir->chains[hash & 7] = node;
    map->data = dir;
    map->cap = 8;
    ++map->len;
    return &node->value;
fail:
    if (!map->data) hue_c_slot_release(dir);
    return NULL;
}

bool hue_hash_map_remove(hue_hash_map *map, const unsigned char *key,
                         size_t len, void *out, size_t width) {
    if (!map->data) return false;
    hue_hash_node **link = hue_hash_chain(map, hue_hash_map_hash(key, len), key, len);
    hue_hash_node *node = *link;
    if (!node || width > sizeof(node->value.bytes)) return false;
    memcpy(out, node->value.bytes, width);
    *link = node->next;
    hue_hash_free_node(node);
    --map->len;
    return true;
}

void hue_hash_map_drop(hue_hash_map *map) {
    if (!map->data) return;
    for (size_t i = 0; i < map->cap; ++i) {
        hue_hash_node *node = map->data->chains[i];
        while (node) {
            hue_hash_node *next = node->next;
            hue_hash_dispose(&node->value);
            hue_hash_free_node(node);
            node = next;
        }
    }
    hue_c_slot_release(map->data);
    *map = (hue_hash_map){0};
}

#else

struct hue_hash_bucket {
    uint64_t hash;
    unsigned char *key;
    size_t key_len;
    hue_hash_value value;
};

static size_t hue_hash_map_find(const hue_hash_map *map, uint64_t hash,
                                const unsigned char *key, size_t key_len) {
    size_t mask = map->cap - 1;
    size_t slot = (size_t)hash & mask;
    while (map->data[slot].hash != 0) {
        const struct hue_hash_bucket *bucket = &map->data[slot];
        if (bucket->hash == hash && bucket->key_len == key_len &&
            (key_len == 0 || memcmp(bucket->key, key, key_len) == 0))
            return slot;
        slot = (slot + 1) & mask;
    }
    return slot;
}

static hue_hash_value *hue_hash_lookup(const hue_hash_map *map, uint64_t hash,
                                       const unsigned char *key, size_t len) {
    if (!map->cap) return NULL;
    size_t slot = hue_hash_map_find(map, hash, key, len);
    return map->data[slot].hash ? &map->data[slot].value : NULL;
}

static bool hue_hash_map_grow(hue_hash_map *map) {
    if (map->cap > SIZE_MAX / sizeof(struct hue_hash_bucket) / 2) return false;
    size_t cap = map->cap ? map->cap * 2 : 8;
    struct hue_hash_bucket *data = calloc(cap, sizeof(*data));
    if (!data) return false;
    for (size_t i = 0; i < map->cap; ++i) {
        const struct hue_hash_bucket *bucket = &map->data[i];
        if (bucket->hash != 0) {
            size_t slot = (size_t)bucket->hash & (cap - 1);
            while (data[slot].hash != 0) slot = (slot + 1) & (cap - 1);
            data[slot] = *bucket;
        }
    }
    free(map->data);
    map->data = data;
    map->cap = cap;
    return true;
}

static hue_hash_value *hue_hash_add(hue_hash_map *map, uint64_t hash,
                                    const unsigned char *key, size_t key_len,
                                    bool allow, uint64_t provider) {
    (void)provider;
    bool grow = map->cap == 0 || map->len >= map->cap - map->cap / 4;
    if (!allow && (grow || key_len != 0)) return NULL;
    unsigned char *copy = NULL;
    if (key_len != 0) {
        copy = malloc(key_len);
        if (!copy) return NULL;
        memcpy(copy, key, key_len);
    }
    if (grow && !hue_hash_map_grow(map)) {
        free(copy);
        return NULL;
    }
    size_t slot = hue_hash_map_find(map, hash, key, key_len);
    struct hue_hash_bucket *bucket = &map->data[slot];
    bucket->hash = hash;
    bucket->key = copy;
    bucket->key_len = key_len;
    ++map->len;
    return &bucket->value;
}

bool hue_hash_map_remove(hue_hash_map *map, const unsigned char *key,
                         size_t key_len, void *out, size_t width) {
    if (!map->cap || width > sizeof(map->data->value.bytes)) return false;
    size_t hole = hue_hash_map_find(map, hue_hash_map_hash(key, key_len), key, key_len);
    struct hue_hash_bucket *data = map->data;
    if (!data[hole].hash) return false;
    memcpy(out, data[hole].value.bytes, width);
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
        if (map->data[i].hash) hue_hash_dispose(&map->data[i].value);
        free(map->data[i].key);
    }
    free(map->data);
    *map = (hue_hash_map){0};
}

#endif

bool hue_hash_map_insert(hue_hash_map *map, const unsigned char *key,
                         size_t len, const void *value, size_t width,
                         bool owned, bool allow, uint64_t provider) {
    hue_hash_value incoming = {.owned = owned};
    if (width == 0 || width > sizeof(incoming.bytes)) abort();
    memcpy(incoming.bytes, value, width);
    uint64_t hash = hue_hash_map_hash(key, len);
    hue_hash_value *entry = hue_hash_lookup(map, hash, key, len);
    // A key may borrow bytes from either owner. Finish comparing or copying
    // it before releasing any storage.
    if (entry) {
        hue_hash_dispose(entry);
    } else {
        entry = hue_hash_add(map, hash, key, len, allow, provider);
        if (!entry) {
            hue_hash_dispose(&incoming);
            return false;
        }
    }
    *entry = incoming;
    return true;
}

bool hue_hash_map_contains(const hue_hash_map *map, const unsigned char *key, size_t len) {
    return hue_hash_lookup(map, hue_hash_map_hash(key, len), key, len) != NULL;
}

bool hue_hash_map_get(const hue_hash_map *map, const unsigned char *key, size_t len,
                      void *out, size_t width, uint64_t dereference) {
    const hue_hash_value *entry = hue_hash_lookup(map, hue_hash_map_hash(key, len), key, len);
    if (!entry) return false;
    // An @T lookup copies the self-contained pointee. A string view gets
    // just the first two words of its owner (address and initialized length).
    if (dereference) {
        const void *ptr;
        memcpy(&ptr, entry->bytes, sizeof(ptr));
        memcpy(out, ptr, width);
    } else {
        if (width > sizeof(entry->bytes)) abort();
        memcpy(out, entry->bytes, width);
    }
    return true;
}
