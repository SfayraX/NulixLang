/* Изменчивые обращения: 64 бита на целях, где одна инструкция их не читает,
 * и 32 бита для сравнения (spec/ir-core.md, раздел 6, «Раскладка»). */
unsigned long long rd64(volatile unsigned long long *p) { return *p; }
void wr64(volatile unsigned long long *p, unsigned long long v) { *p = v; }
unsigned int rd32(volatile unsigned int *p) { return *p; }
