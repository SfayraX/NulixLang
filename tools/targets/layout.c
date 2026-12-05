/* Раскладка записей с целыми фиксированной ширины, как @layout(c) в Nulix
 * (spec/ir-core.md, раздел 6, «Раскладка»). Числа — в массиве sizes, по порядку:
 *   {i8, i64}: размер, смещение i64, выравнивание;
 *   {i8, i32, i8}: размер, смещение третьего поля;
 *   {i16, i8}: размер;
 *   @packed {i8, i32}: размер, смещение i32, выравнивание;
 *   @align(16) {i32}: размер, выравнивание;
 *   размер указателя. */
struct A { __INT8_TYPE__ a; __INT64_TYPE__ b; };
struct B { __INT8_TYPE__ a; __INT32_TYPE__ b; __INT8_TYPE__ c; };
struct D { __INT16_TYPE__ s; __INT8_TYPE__ c; };
struct __attribute__((packed)) P { __INT8_TYPE__ a; __INT32_TYPE__ b; };
struct __attribute__((aligned(16))) Q { __INT32_TYPE__ x; };
int sizes[] = { sizeof(struct A), __builtin_offsetof(struct A, b), _Alignof(struct A),
                sizeof(struct B), __builtin_offsetof(struct B, c),
                sizeof(struct D), sizeof(struct P), __builtin_offsetof(struct P, b), _Alignof(struct P),
                sizeof(struct Q), _Alignof(struct Q), sizeof(void *) };
