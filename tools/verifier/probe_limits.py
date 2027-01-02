#!/usr/bin/env python3
"""Пробы пределов проверщика IR. Из комплекта внешней оценки проверщика (20–21 ноября 2026).

Генерирует большие и глубокие IR-модули, прогоняет каждый через `examples/verify_file.rs`
(чтение в потоке с огромным стеком, проверка — на собственном потоке проверщика со стеком 64 МБ) и печатает
время или аварийное завершение.

Что проверяется:
  * вложенные `if` и вложенные циклы — глубина рекурсии проверщика;
  * `switch` по перечислению с очень многими вариантами — рост времени;
  * `switch` по i64, прямой код без ветвлений, много функций — контроль: ожидается линейный рост.

Критерий 6.4 опыта шага 3 (`spec/ir-borrows.md`, 7 декабря 2026) — время проверки растёт
линейно с длиной функции. Добавлены пробы со ссылками и пробы мест, где проверщик рос
квадратично: много одновременно живых заёмов, перезаёмы, широкие записанные состояния,
вложенные ветки после многих имён или кончившихся заёмов, известные варианты после `switch`,
широкая запись `[held: …]`, аргументы одного вызова, запись из многих полей: поля уничтожают
по одному, забирают и возвращают, одно поле забирают и возвращают много раз, в слияниях
называют одну оставшуюся часть. Формы повторного независимого ревью (16 декабря 2026): много
выходов в одно слияние при широком состоянии — `switch` с n ветками, цикл с n `break` — и
широкий кортеж.

Запуск из корня репозитория, нужен bash:
    python3 tools/verifier/probe_limits.py            # собирает пример и гонит все пробы
    python3 tools/verifier/probe_limits.py --no-build # пример уже собран
Время зависит от машины; сравнивайте отношения (рост при увеличении размера), а не секунды.
"""
import argparse
import os
import subprocess
import sys
import tempfile


def gen_nested_if(d):
    s = ["ir 1", "", "func f(t: bool) {"]
    s += ["if t {"] * d
    s += ["} else { } [held:]"] * d
    s.append("}")
    return "\n".join(s) + "\n"


def gen_nested_loop(d):
    s = ["ir 1", "", "func f(t: bool) {"]
    for i in range(d):
        s.append(f"loop L{i} [held:] {{")
    s.append("break L0")
    for i in reversed(range(d)):
        s.append("} [held:]" if i == 0 else "}")
    s.append("}")
    return "\n".join(s) + "\n"


def gen_enum_switch(k):
    s = ["ir 1", "", "enum E { " + ", ".join(f"V{i}" for i in range(k)) + " }", "", "func f(e: E) {", "switch e {"]
    for i in range(k):
        s.append(f"case V{i} {{ }}")
    s.append("} [held:]")
    s.append("}")
    return "\n".join(s) + "\n"


def gen_int_switch(k):
    s = ["ir 1", "", "func f(x: i64) {", "switch x {"]
    for i in range(k):
        s.append(f"case {i} {{ }}")
    s.append("else { }")
    s.append("} [held:]")
    s.append("}")
    return "\n".join(s) + "\n"


def gen_straight(k):
    s = ["ir 1", "", "func f() uses (crash) {", "x0: i64 = const 0"]
    for i in range(1, k):
        s.append(f"x{i}: i64 = add.i64(copy x{i-1}, const 1)")
    s.append("}")
    return "\n".join(s) + "\n"


def gen_many_funcs(k):
    s = ["ir 1", ""]
    for i in range(k):
        s.append(f"func g{i}() {{ }}")
    s.append("func f() {")
    for i in range(k):
        s.append(f"call g{i}()")
    s.append("}")
    return "\n".join(s) + "\n"


# ── критерий 6.4 опыта шага 3 ──

PAIR = ["ir 1", "", "struct Pair { a: i64, b: i64 }", "", "struct Cell { v: i64 }", ""]


def gen_seq_loans(n):
    s = PAIR + ["func f(p: Pair take) -> i64 uses (crash) {", "  s0: i64 = const 0"]
    for i in range(1, n + 1):
        s += [f"  r{i}: ref i64 = borrow p.a", f"  t{i}: i64 = copy *r{i}", f"  end r{i}",
              f"  s{i}: i64 = add.i64(copy s{i-1}, copy t{i})"]
    s += ["  drop p", f"  return copy s{n}", "}"]
    return "\n".join(s) + "\n"


def gen_long_loan(n):
    s = PAIR + ["func f(p: Pair take) -> i64 uses (crash) {", "  r: ref i64 = borrow p.a",
                "  s0: i64 = const 0"]
    s += [f"  s{i}: i64 = add.i64(copy s{i-1}, copy *r)" for i in range(1, n + 1)]
    s += ["  end r", "  drop p", f"  return copy s{n}", "}"]
    return "\n".join(s) + "\n"


def gen_readers(n):
    s = PAIR + ["func f(p: Pair take) -> i64 {"]
    s += [f"  r{i}: ref i64 = borrow p.a" for i in range(1, n + 1)]
    s.append(f"  t: i64 = copy *r{n}")
    s += [f"  end r{i}" for i in range(1, n + 1)]
    s += ["  drop p", "  return copy t", "}"]
    return "\n".join(s) + "\n"


def gen_distinct_live(n):
    s = PAIR + ["func f() -> i64 {"]
    s += [f"  x{i}: i64 = const {i}" for i in range(1, n + 1)]
    s += [f"  r{i}: ref i64 = borrow x{i}" for i in range(1, n + 1)]
    s += [f"  end r{i}" for i in range(1, n + 1)]
    s += ["  return const 0", "}"]
    return "\n".join(s) + "\n"


def gen_holders(n):
    s = PAIR + ["func f(p: Pair take) -> i64 {", "  r0: ref i64 = borrow p.a"]
    s += [f"  r{i}: ref i64 = copy r{i-1}" for i in range(1, n + 1)]
    s += [f"  t: i64 = copy *r{n}", "  end r0", "  drop p", "  return copy t", "}"]
    return "\n".join(s) + "\n"


def gen_reborrow_chain(n):
    s = PAIR + ["func f(c: Cell take) -> i64 {", "  m0: mut ref Cell = borrow mut c"]
    s += [f"  m{i}: mut ref Cell = borrow mut *m{i-1}" for i in range(1, n + 1)]
    s.append(f"  *m{n}.v = const 1")
    s += [f"  end m{i}" for i in range(n, -1, -1)]
    s += ["  t: i64 = copy c.v", "  drop c", "  return copy t", "}"]
    return "\n".join(s) + "\n"


def gen_if_chain(n):
    s = PAIR + ["func f(p: Pair take, c: bool) -> i64 {", "  r: ref i64 = borrow p.a"]
    for _ in range(n):
        s += ["  if c {", "    t: i64 = copy *r", "  } else { } [held: p] [loans: r = p.a]"]
    s += ["  end r", "  drop p", "  return const 0", "}"]
    return "\n".join(s) + "\n"


def gen_loan_loops(n):
    s = PAIR + ["func f(p: Pair take) -> i64 {", "  r: ref i64 = borrow p.a"]
    s += [f"  loop L{i} [held: p] [loans: r = p.a] {{" for i in range(n)]
    s.append("  break L0")
    s += ["  }"] * (n - 1)
    s += ["  } [held: p] [loans: r = p.a]", "  end r", "  drop p", "  return const 0", "}"]
    return "\n".join(s) + "\n"


def gen_wide_state(n):
    s = PAIR + ["func f(p: Pair take, c: bool) -> i64 {"]
    s += [f"  r{i}: ref i64 = borrow p.a" for i in range(1, n + 1)]
    loans = ", ".join(f"r{i} = p.a" for i in range(1, n + 1))
    s.append(f"  if c {{ }} else {{ }} [held: p] [loans: {loans}]")
    s += [f"  end r{i}" for i in range(1, n + 1)]
    s += ["  drop p", "  return const 0", "}"]
    return "\n".join(s) + "\n"


def gen_ifs_after_ends(n):
    s = PAIR + ["func f(p: Pair take, c: bool) -> i64 {"]
    for i in range(1, n + 1):
        s += [f"  r{i}: ref i64 = borrow p.a", f"  end r{i}"]
    s += ["  if c {"] * n
    s += ["  } else { } [held: p]"] * n
    s += ["  drop p", "  return const 0", "}"]
    return "\n".join(s) + "\n"


def gen_ifs_after_names(n):
    s = ["ir 1", "", "func f(c: bool) -> i64 {"]
    s += [f"  x{i}: i64 = const {i}" for i in range(1, n + 1)]
    s += ["  if c {"] * n
    s += ["  } else { } [held:]"] * n
    s += ["  return const 0", "}"]
    return "\n".join(s) + "\n"


def gen_known_variants(n):
    s = ["ir 1", "", "enum E { A, B }", "", "func f(e: E) {"]
    for i in range(n):
        s += ["  switch e {", "  case A { }", "  case B { return }", "  } [held:]",
              f"  x{i}: i64 = const 0"]
    s.append("}")
    return "\n".join(s) + "\n"


def gen_wide_held(n):
    s = ["ir 1", "", "struct Box { v: i64 }", "", "func f(c: bool) {"]
    s += [f"  x{i}: Box = make Box(v: const 0)" for i in range(n)]
    s.append("  if c { } else { } [held: " + ", ".join(f"x{i}" for i in range(n)) + "]")
    s += [f"  drop x{i}" for i in range(n)]
    s.append("}")
    return "\n".join(s) + "\n"


def gen_call_args(n):
    s = ["ir 1", "", "func g(" + ", ".join(f"a{i}: i64" for i in range(n)) + ") { }", "",
         "func f() {"]
    s += [f"  x{i}: i64 = const 0" for i in range(n)]
    s.append("  call g(" + ", ".join(f"borrow x{i}" for i in range(n)) + ")")
    s.append("}")
    return "\n".join(s) + "\n"


def big_record(n, field="Box"):
    return ["ir 1", "", "struct Box { v: i64 }", "",
            "struct Big { " + ", ".join(f"g{i}: {field}" for i in range(n)) + " }", ""]


def gen_wide_drops(n):
    s = big_record(n) + ["func f(x: Big take) {"]
    s += [f"  drop x.g{i}" for i in range(n)]
    s.append("}")
    return "\n".join(s) + "\n"


def gen_wide_refill(n):
    s = big_record(n, "i64") + ["func f(x: Big take) {"]
    s += [f"  t{i}: i64 = move x.g{i}" for i in range(n)]
    s += [f"  x.g{i} = const 1" for i in range(n)]
    s += ["  drop x", "}"]
    return "\n".join(s) + "\n"


def gen_wide_cycles(n):
    s = big_record(n) + ["func f(x: Big take) {"]
    for i in range(n):
        s += [f"  b{i}: Box = move x.g0", f"  x.g0 = move b{i}"]
    s += ["  drop x", "}"]
    return "\n".join(s) + "\n"


def gen_wide_merges(n):
    s = big_record(n) + ["func f(x: Big take, c: bool) {"]
    s += [f"  drop x.g{i}" for i in range(1, n)]
    s += ["  if c { } else { } [held: x.g0]"] * n
    s += ["  drop x", "}"]
    return "\n".join(s) + "\n"


def tok_vars(n, indent="  "):
    return [f"{indent}x{i}: Tok = make Tok(id: const {i})" for i in range(n)]


def gen_switch_merge(n):
    # n непростых переменных до switch, n веток доходят до слияния, запись из n имён
    s = ["ir 1", "", "struct Tok { id: i64 }", "", "func f(v: i64) {"] + tok_vars(n)
    s.append("  switch v {")
    s += [f"    case {i} {{ }}" for i in range(n)]
    s.append("    else { }")
    s.append("  } [held: " + ", ".join(f"x{i}" for i in range(n)) + "]")
    s += [f"  drop x{i}" for i in range(n)]
    s.append("}")
    return "\n".join(s) + "\n"


def gen_loop_breaks(n, body=False):
    # n выходов из цикла через break, запись после цикла из n имён
    names = ", ".join(f"x{i}" for i in range(n))
    s = ["ir 1", "", "struct Tok { id: i64 }", "", "func f(v: i64) {"]
    if body:
        s += ["  loop L [held:] {"] + tok_vars(n, "    ")
    else:
        s += tok_vars(n) + [f"  loop L [held: {names}] {{"]
    s.append("    switch v {")
    s += [f"      case {i} {{ break L }}" for i in range(n)]
    s += ["      else { break L }", "    }", f"  }} [held: {names}]"]
    s += [f"  drop x{i}" for i in range(n)]
    s.append("}")
    return "\n".join(s) + "\n"


def gen_wide_tuple(n):
    # кортеж ширины n и n записей в его части: забрать элемент и вернуть
    s = ["ir 1", "", "func f() {"]
    s.append("  t: (" + ", ".join(["i64"] * n) + ") = tuple(" + ", ".join(["const 0"] * n) + ")")
    for i in range(n):
        s.append(f"  x{i}: i64 = move t.{i}")
        s.append(f"  t.{i} = copy x{i}")
    s.append("}")
    return "\n".join(s) + "\n"


# ── обобщения, интерфейсы и требования шага 4 (`spec/core-interfaces.md`) ──

HAS = "interface Has {\n  func get(self: Self) -> i64 without (crash)\n}\n"


def has_impl(head, ty):
    return f"impl{head} Has for {ty} {{\n  func get(self: {ty}) -> i64 {{\n    return const 1\n  }}\n}}\n"


def gen_many_impls(n):
    # n типов, у каждого реализация одного интерфейса и вызов общей функции
    s = ["ir 1\n", HAS]
    for i in range(n):
        s += [f"struct S{i} {{ x: i64 }}\n", has_impl("", f"S{i}")]
    s.append("func use[T: Has](x: T take) {\n  t: i64 = call (T as Has).get(borrow x)\n  drop x\n}\n")
    s.append("func all() {")
    for i in range(n):
        s += [f"  v{i}: S{i} = make S{i}(x: const {i})", f"  call use[S{i}](move v{i})"]
    s.append("}")
    return "\n".join(s) + "\n"


def gen_many_interfaces(n):
    # n интерфейсов с реализацией у одного типа, и один параметр с n ограничениями
    s = ["ir 1\n", "struct S { x: i64 }\n"]
    for i in range(n):
        s.append(f"interface I{i} {{\n  func m(self: Self) -> i64 without (crash)\n}}\n")
        s.append(f"impl I{i} for S {{\n  func m(self: S) -> i64 {{\n    return const {i}\n  }}\n}}\n")
    s.append(f"func f[T: {' and '.join(f'I{i}' for i in range(n))}](x: T) {{")
    s += [f"  t{i}: i64 = call (T as I{i}).m(borrow x)" for i in range(n)]
    s.append("}\n\nfunc go(s: S) {\n  call f[S](borrow s)\n}")
    return "\n".join(s) + "\n"


def gen_similar_heads(n):
    # n похожих сверху заголовков у каждого из трёх интерфейсов: реализации для любого типа
    # различаются аргументом интерфейса, остальные — типом или набором внутри
    s = ["ir 1\n", "interface A[X] { }\n\ninterface B { }\n\ninterface C { }\n"]
    s.append("struct W[T] { x: T }\n\nstruct R[uses E] { x: i64 }\n")
    for i in range(n):
        s.append(f"struct K{i} {{ x: i64 }}\n\nimpl[T] A[K{i}] for T {{ }}\n\nimpl B for W[K{i}] {{ }}\n")
        s.append(f"impl C for R[uses (s{i})] {{ }}\n")
        s.append(f"func a{i}[T: A[K{i}]]() {{ }}\n\nfunc b{i}[T: B]() {{ }}\n\nfunc c{i}[T: C]() {{ }}\n")
    s.append("func go() {")
    for i in range(n):
        s.append(f"  call a{i}[bool]()\n  call b{i}[W[K{i}]]()\n  call c{i}[R[uses (s{i})]]()")
    s.append("}")
    return "\n".join(s) + "\n"


def gen_deep_bounds(n, depth=100):
    # n поисков, в каждом — depth реализаций подряд
    s = ["ir 1\n", HAS, "struct W[T] { x: T }\n"]
    s.append("impl[T: Has] Has for W[T] {\n  func get(self: W[T]) -> i64 {\n"
             "    t: i64 = call (T as Has).get(borrow self.x)\n    return copy t\n  }\n}\n")
    for i in range(n):
        s += [f"struct S{i} {{ x: i64 }}\n", has_impl("", f"S{i}")]
        s.append(f"func fn{i}(x: {'W[' * depth}S{i}{']' * depth}) {{")
        s.append(f"  t: i64 = call ({'W[' * depth}S{i}{']' * depth} as Has).get(borrow x)\n}}\n")
    return "\n".join(s)


def gen_deep_limits(n, depth=100):
    # n разных типов, и граница сверяется на каждом из depth уровней
    s = ["ir 1\n", "struct W[T] { x: T }\n"]
    s.append("impl[T: std.Eq uses (crash)] std.Eq for W[T] {\n"
             "  func eq(self: W[T], other: W[T]) -> bool uses ((T as std.Eq).eq) {\n"
             "    return const true\n  }\n}\n")
    s.append("func f[T: std.Eq uses (crash)]() { }\n")
    s.append('test "t" {')
    s += [f"  call f[{'W[' * depth}Array[i64, {i}]{']' * depth}]()" for i in range(n)]
    return "\n".join(s + ["}"]) + "\n"


def gen_circular_reqs(n):
    # методы from n реализаций нужны друг другу по кругу, и о каждом спрашивают
    s = ["ir 1\n", "struct V[T] { x: T }\n"]
    for i in range(n):
        a, b = f"N{(i + 1) % n}", f"N{(i + 2) % n}"
        s.append(f"struct N{i} {{ }}\n\ninterface K{i}: std.From[V[{a}]] {{ }}\n\nimpl K{i} for N{i} {{ }}\n")
        s.append(f"impl[T: K{(i + 1) % n}] std.From[V[T]] for N{i} {{\n"
                 f"  func from(value: V[T] take) -> N{i} uses ((T as std.From[V[{b}]]).from, log) {{\n"
                 f"    drop value\n    x: N{i} = make N{i}()\n    return move x\n  }}\n}}\n")
        s.append(f"func fn{i}(v: V[{a}] take) uses (log) {{\n"
                 f"  x: N{i} = call (N{i} as std.From[V[{a}]]).from(move v)\n  drop x\n}}\n")
    return "\n".join(s)


def gen_own_reqs(n):
    # методы from n реализаций нужны друг другу цепочкой, и у каждого своя служба: требования
    # помнит каждый, и наборы складываются в квадрат
    s = ["ir 1\n", "struct V[T] { x: T }\n"]
    for i in range(n):
        s.append(f"struct N{i} {{ }}\n\ninterface K{i}: std.From[V[N{i + 1}]] {{ }}\n\nimpl K{i} for N{i} {{ }}\n")
        need, arg = (f"(T as std.From[V[N{i + 2}]]).from, ", f"[T: K{i + 1}]") if i + 1 < n else ("", "[T]")
        s.append(f"impl{arg} std.From[V[T]] for N{i} {{\n"
                 f"  func from(value: V[T] take) -> N{i} uses ({need}s{i}) {{\n"
                 f"    drop value\n    x: N{i} = make N{i}()\n    return move x\n  }}\n}}\n")
    s.append(f"struct N{n} {{ }}\n\nstruct N{n + 1} {{ }}\n")
    s.append(f"func ask(v: V[N1] take) uses ({', '.join(f's{i}' for i in range(n))}) {{\n"
             "  x: N0 = call (N0 as std.From[V[N1]]).from(move v)\n  drop x\n}\n")
    return "\n".join(s)


def gen_subst_chain(n):
    # n объявлений, каждое подставляет в прежнее: тип внизу вложен на n уровней, и к нему идёт
    # путь из n полей
    s = ["ir 1\n", "struct N0[T] { x: T }\n\nimpl[T: std.Copy] std.Copy for N0[T] { }\n"]
    for i in range(1, n + 1):
        s.append(f"struct N{i}[T] {{ x: N{i - 1}[(T, i64)] }}\n\nimpl[T: std.Copy] std.Copy for N{i}[T] {{ }}\n")
    s.append(f"func f(a: N{n}[i64]) {{\n  b: N0[{'(' * n}i64{', i64)' * n}] = copy a{'.x' * n}\n}}\n")
    return "\n".join(s)


def gen_generic_chain(n):
    # n обобщённых функций, каждая зовёт следующую с типом побольше
    s = ["ir 1\n", HAS, "struct W[T] { x: T }\n"]
    s.append("impl[T: Has] Has for W[T] {\n  func get(self: W[T]) -> i64 {\n    return const 1\n  }\n}\n")
    for i in range(n):
        s.append(f"func fn{i}[T: Has](x: T take) uses (crash) {{\n  w: W[T] = make W[T](x: move x)\n"
                 f"  call fn{i + 1}[W[T]](move w)\n}}\n")
    s.append(f"func fn{n}[T: Has](x: T take) uses (crash) {{\n  drop x\n  crash \"всё\"\n}}\n")
    return "\n".join(s)


def gen_wide_params(n):
    # n параметров типа у записи и функции, у каждого ограничение
    ps = ", ".join(f"T{i}: Has" for i in range(n))
    names = ", ".join(f"T{i}" for i in range(n))
    fields = ", ".join(f"x{i}: T{i}" for i in range(n))
    s = ["ir 1\n", HAS, has_impl("", "u8"), f"struct Big[{ps}] {{ {fields} }}\n"]
    s.append(f"func f[{ps}](b: Big[{names}]) {{")
    s += [f"  t{i}: i64 = call (T{i} as Has).get(borrow b.x{i})" for i in range(n)]
    s.append("}\n")
    u8 = ", ".join(["u8"] * n)
    s.append(f"func go(b: Big[{u8}]) {{\n  call f[{u8}](borrow b)\n}}\n")
    return "\n".join(s)


def gen_defaults(n):
    # n методов с реализацией по умолчанию и n пустых реализаций
    s = ["ir 1\n", "interface I {"]
    s += [f"  func m{i}(self: Self) -> i64 {{\n    t: i64 = call (Self as I).m{(i + 1) % n}(borrow self)\n"
          "    return copy t\n  }\n" for i in range(n)]
    s.append("}\n")
    for i in range(n):
        s.append(f"struct S{i} {{ x: i64 }}\n\nimpl I for S{i} {{ }}\n")
    s = [x.replace(") -> i64 {", ") -> i64 uses (crash) {") for x in s]
    return "\n".join(s)


def gen_many_reqs(n):
    # n служб: функция требует все, зовёт n функций по одной службе и одну, которая требует все
    # и запрещает n других
    all_ = ", ".join(f"s{i}" for i in range(n))
    none = ", ".join(f"q{i}" for i in range(n))
    s = ["ir 1\n"]
    s += [f"func fn{i}() uses (s{i}) {{ }}\n" for i in range(n)]
    s.append(f"func all() uses ({all_}) without ({none}) {{ }}\n")
    s.append(f"func go[T]() uses ({all_}) {{")
    s += [f"  call fn{i}()" for i in range(n)]
    s += ["  call all()"] * n
    s.append("}")
    return "\n".join(s) + "\n"


def gen_req_variables(n):
    # переменная требований проходит через n функций
    s = ["ir 1\n", "struct R[uses E] { x: i64 }\n"]
    for i in range(n):
        s.append(f"func fn{i}[uses E without (log)](r: R[uses (E)]) uses (E, net) without (log) {{\n"
                 f"  await call fn{i + 1}[uses (E)](borrow r)\n}}\n")
    s.append(f"func fn{n}[uses E](r: R[uses (E)]) uses (E, net) {{ }}\n")
    return "\n".join(s)


# Поиск, который сам по себе экспоненциален, и построение, которое квадратично: их обрывает бюджет
# шагов, а он линеен по размеру модуля. Ожидается отказ за ограниченное время.


def gen_doubling_search(n):
    # на каждом уровне два разных поиска; n уровней — 2^n
    s = ["ir 1\n", "struct W[T] { x: T }\n", "interface I[X] { }\n"]
    s.append("impl[X, T: I[(X, i64)] and I[(i64, X)]] I[X] for W[T] { }\n\nimpl[X] I[X] for u8 { }\n")
    s.append(f"func f[T: I[bool]]() {{ }}\n\nfunc go() {{\n  call f[{'W[' * n}u8{']' * n}]()\n}}\n")
    return "\n".join(s)


def gen_doubling_supers(n):
    # у интерфейса два требуемых; у n-го — 2^n
    s = ["ir 1\n", "interface I0[X] { }\n"]
    s += [f"interface I{i}[X]: I{i - 1}[(X, i64)] and I{i - 1}[(i64, X)] {{ }}\n" for i in range(1, n + 1)]
    s.append(f"func f[T: I{n}[u8]](x: T) {{\n  y: T = copy x\n}}\n")
    return "\n".join(s)


def gen_wide_instances(n):
    # n аргументов у типа и n подстановок в него
    s = ["ir 1\n", f"struct W[{', '.join(f'T{i}' for i in range(n))}] {{ {', '.join(f'x{i}: T{i}' for i in range(n))} }}\n"]
    s.append("interface I[X] { }\n\nimpl[X, T] I[X] for T { }\n")
    s.append(f"func f[T: I[W[T, {', '.join(['i64'] * (n - 1))}]]]() {{ }}\n")
    for i in range(n):
        s.append(f"struct S{i} {{ x: i64 }}\n\nfunc g{i}() {{\n  call f[S{i}]()\n}}\n")
    return "\n".join(s)


def gen_general_heads(n):
    # каждая реализация для любого типа сверяется с каждой из частных
    s = ["ir 1\n", "interface I[X] { }\n\nstruct W[T] { x: T }\n"]
    for i in range(n):
        s.append(f"struct K{i} {{ x: i64 }}\n\nimpl I[u8] for W[K{i}] {{ }}\n\nimpl[T] I[K{i}] for T {{ }}\n")
    return "\n".join(s)


# Находки независимого ревью части 3 шага 4: здесь время или память росли квадратом. Произведения
# других размеров проверяет `probe_pairs.py`.


def gen_circular_vars(n):
    # две реализации, где переменные ведут друг в друга по кругам длины n и n + 1
    w = lambda k, t: "W[" * k + t + "]" * k
    return ("ir 1\n\nstruct X { x: i64 }\n\nstruct W[T] { x: T }\n\ninterface I[A, B, C, D, E] { }\n\n"
            "impl[T, S] I[T, T, T, S, S] for X { }\n\n"
            f"impl[U, V] I[V, U, {w(n, 'U')}, V, {w(n + 1, 'V')}] for X {{ }}\n")


def gen_tests_call_uses(n):
    # n тестов зовут функцию с n службами
    s = [f"ir 1\n\nfunc f() uses ({', '.join(f's{i}' for i in range(n))}) {{ }}\n"]
    s += [f'test "t{i}" {{\n  call f()\n}}\n' for i in range(n)]
    return "\n".join(s)


def gen_long_name(n):
    # n методов по умолчанию у интерфейса с именем в 30n знаков
    s = [f"ir 1\n\ninterface {'N' * (30 * n)} {{"] + [f"  func m{i}(self: Self) {{ }}" for i in range(n)]
    return "\n".join(s) + "\n}\n"


def gen_deep_impl(n):
    # реализация для типа, вложенного n раз
    t = "W[" * n + "i64" + "]" * n
    return f"ir 1\n\nstruct W[T] {{ x: T }}\n\ninterface I {{ }}\n\nimpl I for {t} {{ }}\n"


def gen_deep_error(n):
    # ошибка в самой глубине типа: её не повторяет каждый уровень
    return gen_deep_impl(n).replace("[i64]", "[Nowhere]")


def gen_wide_set_in_message(n):
    # набор из n служб стоит в типе n раз, и тип попадает в сообщение
    return ("ir 1\n\nstruct A[" + ", ".join(f"uses E{i}" for i in range(n)) + "] { x: i64 }\n\nfunc g[uses E](a: A["
            + ", ".join(["uses (E)"] * n) + "]) { }\n\nfunc f() {\n  call g[uses ("
            + ", ".join(f"s{i}" for i in range(n)) + ")](const 1)\n}\n")


def gen_wide_inherent(n):
    # n собственных методов у типа шириной n
    return ("ir 1\n\nstruct X[T] { x: T }\n\nimpl X[(" + ", ".join(["i64"] * n) + ")] {\n"
            + "".join(f"  func m{i}() {{ }}\n" for i in range(n)) + "}\n")


def gen_self_args(n):
    # тип шириной n стоит в аргументах интерфейса n раз
    return ("ir 1\n\ninterface I[" + ", ".join(f"A{i}" for i in range(n)) + "] { }\n\nimpl I["
            + ", ".join(["Self"] * n) + "] for (" + ", ".join(["i64"] * n) + ") { }\n")


def gen_vars_and_bans(n):
    # n переменных в требованиях против n переменных в запретах
    e, f = [f"E{i}" for i in range(n)], [f"F{i}" for i in range(n)]
    ps, args = ", ".join("uses " + x for x in e + f), ", ".join(f"uses ({x})" for x in e + f)
    sig = f"uses ({', '.join(e)}) without ({', '.join(f)})"
    return f"ir 1\n\nfunc f[{ps}]() {sig} {{ }}\n\nfunc g[{ps}]() {sig} {{\n  await call f[{args}]()\n}}\n"


PROBES = [
    ("вложенные if", [1000, 2000, 3000, 4000, 6000, 10000, 50000, 200000], gen_nested_if),
    ("вложенные циклы", [500, 2000], gen_nested_loop),
    ("switch по перечислению", [5000, 20000, 60000], gen_enum_switch),
    ("switch по i64", [5000, 20000, 60000], gen_int_switch),
    ("прямой код", [100000, 400000], gen_straight),
    ("много функций", [20000, 60000], gen_many_funcs),
    # критерий 6.4 опыта шага 3: размер ×4 — время ×4, если рост линеен
    ("заёмы подряд", [10000, 40000], gen_seq_loans),
    ("один долгий заём", [10000, 40000], gen_long_loan),
    ("читатели одного места", [10000, 40000], gen_readers),
    ("живые заёмы разных мест", [10000, 40000], gen_distinct_live),
    ("держатели одного займа", [10000, 40000], gen_holders),
    ("цепочка перезаёмов", [10000, 40000], gen_reborrow_chain),
    ("заём через if подряд", [10000, 40000], gen_if_chain),
    ("заём через вложенные циклы", [2000, 8000], gen_loan_loops),
    ("широкое состояние заёмов", [10000, 40000], gen_wide_state),
    ("вложенные if после end", [10000, 40000], gen_ifs_after_ends),
    ("вложенные if после имён", [10000, 40000], gen_ifs_after_names),
    ("варианты после switch", [10000, 40000], gen_known_variants),
    ("широкая запись held", [10000, 40000], gen_wide_held),
    ("аргументы одного вызова", [10000, 40000], gen_call_args),
    ("широкая запись: drop полей", [10000, 40000], gen_wide_drops),
    ("широкая запись: забрать и вернуть", [10000, 40000], gen_wide_refill),
    ("широкая запись: одно поле туда-обратно", [10000, 40000], gen_wide_cycles),
    ("широкая запись: слияния с одной частью", [10000, 40000], gen_wide_merges),
    # формы повторного независимого ревью: много выходов в одно слияние, широкий кортеж
    ("switch: выходы в слияние", [2000, 8000], gen_switch_merge),
    ("цикл: выходы через break", [2000, 8000], gen_loop_breaks),
    ("цикл: выходы, имена в теле", [2000, 8000], lambda n: gen_loop_breaks(n, True)),
    ("широкий кортеж", [5000, 20000], gen_wide_tuple),
    # обобщения шага 4: размер ×4 — время ×4
    ("реализации одного интерфейса", [5000, 20000], gen_many_impls),
    ("интерфейсы одного типа", [5000, 20000], gen_many_interfaces),
    ("похожие заголовки реализаций", [2000, 8000], gen_similar_heads),
    ("глубокие ограничения", [250, 1000], gen_deep_bounds),
    ("глубокие границы", [1000, 4000], gen_deep_limits),
    ("требования по кругу", [5000, 20000], gen_circular_reqs),
    ("цепочка подстановок", [2000, 8000], gen_subst_chain),
    ("обобщённые функции подряд", [10000, 40000], gen_generic_chain),
    ("широкий список параметров", [2000, 8000], gen_wide_params),
    ("методы по умолчанию", [5000, 20000], gen_defaults),
    ("много требований", [5000, 20000], gen_many_reqs),
    ("переменная требований подряд", [10000, 40000], gen_req_variables),
    ("переменные по кругу", [10000, 40000], gen_circular_vars),
    ("тесты и службы", [20000, 80000], gen_tests_call_uses),
    ("длинное имя", [4000, 16000], gen_long_name),
    ("реализация для глубокого типа", [17500, 70000], gen_deep_impl),
    ("ошибка в глубине типа", [17500, 70000], gen_deep_error),
    # эти модули обрывает бюджет шагов
    ("бюджет: общие заголовки", [2000, 8000], gen_general_heads),
    ("бюджет: поиск удваивается", [20, 100], gen_doubling_search),
    ("бюджет: требуемые удваиваются", [20, 2000], gen_doubling_supers),
    ("бюджет: широкие подстановки", [3000, 12000], gen_wide_instances),
    ("бюджет: набор в сообщении", [3000, 12000], gen_wide_set_in_message),
    ("бюджет: методы широкого типа", [4000, 16000], gen_wide_inherent),
    ("бюджет: Self в аргументах", [5000, 20000], gen_self_args),
    ("бюджет: переменные и запреты", [4000, 16000], gen_vars_and_bans),
    ("бюджет: своя служба у каждого", [5000, 20000], gen_own_reqs),
]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--repo", default=".", help="корень репозитория (там лежит compiler/)")
    ap.add_argument("--no-build", action="store_true")
    ap.add_argument("--timeout", type=int, default=120)
    args = ap.parse_args()
    crate = os.path.join(args.repo, "compiler")
    exe = os.path.join(crate, "target", "release", "examples", "verify_file")
    if not args.no_build:
        r = subprocess.run("cargo build --release --offline --example verify_file", shell=True, cwd=crate)
        if r.returncode != 0:
            sys.exit("пример не собрался")
    with tempfile.TemporaryDirectory() as tmp:
        print(f"{'проба':<26}{'размер':>8}  результат")
        for name, sizes, gen in PROBES:
            for n in sizes:
                path = os.path.join(tmp, "probe.ir")
                with open(path, "w", encoding="utf-8") as f:
                    f.write(gen(n))
                cmd = f"ulimit -s 8192; timeout {args.timeout} '{exe}' '{path}' 2>&1"
                r = subprocess.run(["bash", "-c", cmd], capture_output=True, text=True)
                out = r.stdout.strip().replace("\n", " | ")
                if r.returncode != 0:
                    if "stack overflow" in r.stdout + r.stderr:
                        res = "ПЕРЕПОЛНЕНИЕ СТЕКА (процесс прерван)"
                    elif r.returncode == 124:
                        res = f"дольше {args.timeout} с"
                    else:
                        res = f"аварийное завершение, код {r.returncode}: {out[:80]}"
                else:
                    res = out
                print(f"{name:<26}{n:>8}  {res}")


if __name__ == "__main__":
    main()
