// op 0 reserves an empty buffer, 1 copies validated text, 2 validates
// bytes before copying, and 3 appends validated text. All sizes are bytes.
uint8_t hue_string_extend(hue_owned_string *owner, const uint8_t *src,
                          uint64_t n, uint64_t op, uint64_t allow,
                          uint64_t provider, uint64_t kind) {
#ifdef HUE_STRING_SLOTS
    const uint64_t limit = HUE_STRING_SLOTS;
#else
    const uint64_t limit = PTRDIFF_MAX;
#endif
    if (n > limit - owner->len) return 0;
    if (op == 2 && !hue_valid_utf8(src, n)) return 0;
    const uint64_t required = owner->len + n;
    if (required > owner->cap) {
        if (!allow) return 0;
        uint64_t cap = required;
        if (op == 3) {
            const uint64_t doubled = owner->cap == 0 ? 4 :
                owner->cap > limit / 2 ? limit : owner->cap * 2;
            if (doubled > cap) cap = doubled;
        }
#ifdef HUE_STRING_SLOTS
        uint8_t *next = hue_c_slot_reserve(provider, kind, owner->data, cap, 1);
#else
        uint8_t *next = malloc(cap);
#endif
        if (next == NULL) return 0;
        if (owner->len) memcpy(next, owner->data, owner->len);
        // src may be a view of this very owner. Keep it alive through both copies.
        if (op != 0 && n) memcpy(next + owner->len, src, n);
        if (owner->data) {
#ifdef HUE_STRING_SLOTS
            hue_c_slot_release(owner->data);
#else
            free(owner->data);
#endif
        }
        owner->data = next;
        owner->cap = cap;
    } else if (op != 0 && n) {
        memmove(owner->data + owner->len, src, n);
    }
    if (op != 0) owner->len = required;
    return 1;
}
