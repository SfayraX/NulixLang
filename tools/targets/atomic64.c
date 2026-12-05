/* 64-битное атомарное сложение на 32-битном x86 (spec/ir-core.md, раздел 6,
 * «Атомарные операции»): выравнивание long long и _Atomic long long, и при
 * каком выравнивании clang ставит инструкцию, а при каком — вызов библиотеки. */
long long add64a(_Atomic long long *p, long long v) { return __c11_atomic_fetch_add(p, v, __ATOMIC_SEQ_CST); }
long long add64(long long *p, long long v) { return __atomic_fetch_add(p, v, __ATOMIC_SEQ_CST); }
int al_plain = _Alignof(long long);
int al_in_struct = __alignof__(struct { char c; long long x; });
int al_atomic = _Alignof(_Atomic long long);
