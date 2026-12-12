#include <stdint.h>

#define CHECK(c) do { if (!(c)) return __LINE__; } while (0)

// This translation unit declares the expected C shapes independently.
// Hue layout names are intentionally not needed in this caller.
typedef struct { uint8_t tag; int32_t item; } Number;
typedef struct { uint8_t tag; uint32_t item; } Player;
typedef struct { int32_t first, second; } Pair;
typedef struct { uint8_t tag; Pair value; uint32_t error; } Outcome;
typedef struct { uint8_t tag; Outcome item; } Nested;
typedef struct { Number items[2]; } Items;

typedef struct { int32_t items[7]; } Seven;
extern Seven seven(int32_t, int32_t);
extern Number encode_number(uint8_t, int32_t);
extern int32_t decode_number(Number);
extern Player encode_unsigned(uint8_t, uint32_t);
extern uint32_t encode_player_id(uint32_t);
extern Player encode_player(uint32_t);
extern Nested encode_nested(uint8_t, int32_t, int32_t);
extern int32_t decode_nested(Nested);
extern uint32_t decode_player(Player);
extern Items make_pair(int32_t, int32_t);
extern int32_t read_pair(Items);

int32_t run_checks(void) {
    Number absent = encode_number(0, 19);
    CHECK(absent.tag == 0 && absent.item == 0 && decode_number(absent) == 42);

    const int32_t values[] = { INT32_MIN, -1, 0, 1, INT32_MAX };
    for (int i = 0; i < 5; ++i) {
        Number n = encode_number(1, values[i]);
        CHECK(n.tag == 1 && n.item == values[i] && decode_number(n) == values[i]);
    }
    for (int i = 2; i < 256; ++i) {
        CHECK(decode_number((Number){ (uint8_t)i, 42 }) == -1);
    }

    Player maximum = encode_unsigned(1, UINT32_MAX);
    CHECK(maximum.tag == 1 && maximum.item == UINT32_MAX);
    CHECK(encode_player_id(0) == 1 && encode_player_id(7) == 7);
    CHECK(decode_player(encode_player(19)) == 19);
    CHECK(decode_player(encode_player(0)) == 42);
    CHECK(decode_player((Player){ 0, 0 }) == 42);
    CHECK(decode_player((Player){ 1, 0 }) == 0);
    CHECK(decode_player((Player){ 1, 77 }) == 77);
    CHECK(decode_player((Player){ 2, 77 }) == 0);

    Nested n = encode_nested(1, INT32_MIN, INT32_MAX);
    CHECK(n.tag == 1 && n.item.tag == 0 && n.item.value.first == INT32_MIN);
    CHECK(n.item.value.second == INT32_MAX && n.item.error == 0);
    CHECK(decode_nested(n) == INT32_MIN);

    n = encode_nested(2, 11, 22);
    CHECK(n.item.tag == 1 && n.item.error == 23 && decode_nested(n) == -2);
    CHECK(n.item.value.first == 0 && n.item.value.second == 0);
    n.item.tag = 2;
    CHECK(decode_nested(n) == -1);
    n.tag = 0;  // The entire inner value is inactive, including the invalid tag.
    CHECK(decode_nested(n) == -3);
    n.tag = 3;
    CHECK(decode_nested(n) == -1);

    Items pair = make_pair(-42, 123);
    CHECK(pair.items[0].item == -42 && read_pair(pair) == 123);
    pair.items[0].tag = 7;  // An invalid element rejects the whole array.
    CHECK(read_pair(pair) == -1);
    pair.items[0].tag = 1;
    pair.items[1].tag = 7;
    CHECK(read_pair(pair) == -1);

    Seven array = seven(3, 7);
    CHECK(array.items[0] == 3 && array.items[6] == 7);
    return 0;
}

int32_t check_views(const char *label, const int32_t *values, uint64_t count) {
    CHECK(label[0] == 'H' && label[1] == 'u' && label[2] == 'e' && label[3] == 0);
    CHECK(count == 3 && values[0] == 3 && values[2] == 11);
    return 0;
}
