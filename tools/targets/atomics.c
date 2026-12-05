/* Атомарные операции по порядкам памяти C++20 (spec/ir-core.md, раздел 6,
 * «Атомарные операции»): загрузка, запись, сложение, сравнение с обменом. */
int ld_rlx(int *p) { return __atomic_load_n(p, __ATOMIC_RELAXED); }
int ld_acq(int *p) { return __atomic_load_n(p, __ATOMIC_ACQUIRE); }
int ld_sc(int *p) { return __atomic_load_n(p, __ATOMIC_SEQ_CST); }
void st_rel(int *p, int v) { __atomic_store_n(p, v, __ATOMIC_RELEASE); }
void st_sc(int *p, int v) { __atomic_store_n(p, v, __ATOMIC_SEQ_CST); }
int add_sc(int *p, int v) { return __atomic_fetch_add(p, v, __ATOMIC_SEQ_CST); }
_Bool cas_sc(int *p, int *e, int v) { return __atomic_compare_exchange_n(p, e, v, 0, __ATOMIC_SEQ_CST, __ATOMIC_SEQ_CST); }
long long add64(long long *p, long long v) { return __atomic_fetch_add(p, v, __ATOMIC_SEQ_CST); }
