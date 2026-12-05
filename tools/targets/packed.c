/* Поле i32 в @packed-записи: чтение поля и чтение через указатель на поле
 * (spec/ir-core.md, раздел 6, «Раскладка»). get знает, что поле невыровнено;
 * deref получает обычный указатель и считает его выровненным; via_ref — то же
 * после встраивания. clang предупреждает: адрес поля @packed-записи может быть
 * невыровненным. */
struct __attribute__((packed)) P { __INT8_TYPE__ a; __INT32_TYPE__ b; };
__INT32_TYPE__ get(struct P *p) { return p->b; }
__INT32_TYPE__ deref(__INT32_TYPE__ *q) { return *q; }
__INT32_TYPE__ via_ref(struct P *p) { return deref(&p->b); }
