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
    s = ["ir 1", "", "func f() {", "x0: i64 = const 0"]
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
    s = PAIR + ["func f(p: Pair take) -> i64 {", "  s0: i64 = const 0"]
    for i in range(1, n + 1):
        s += [f"  r{i}: ref i64 = borrow p.a", f"  t{i}: i64 = copy *r{i}", f"  end r{i}",
              f"  s{i}: i64 = add.i64(copy s{i-1}, copy t{i})"]
    s += ["  drop p", f"  return copy s{n}", "}"]
    return "\n".join(s) + "\n"


def gen_long_loan(n):
    s = PAIR + ["func f(p: Pair take) -> i64 {", "  r: ref i64 = borrow p.a", "  s0: i64 = const 0"]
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
