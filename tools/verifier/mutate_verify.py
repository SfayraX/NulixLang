#!/usr/bin/env python3
"""Мутационная проверка тестов проверщика IR. Из комплекта внешней оценки проверщика (20–21 ноября 2026);
файлы `verify/decls.rs` и `verify/types.rs` и ослабления `if let` и вызовов добавлены в части 3 шага 4.

Портит исходник проверщика по одной правке за раз и запускает его тесты. Мутант «убит», если хотя бы
один тест упал; «выжил», если все тесты прошли, — значит, правку тесты не заметили (пробел покрытия
либо эквивалентный мутант: правка не меняет поведения).

Три режима:
  checks     — обезвредить проверку. `if УСЛОВИЕ {`, у которого в первых строках тела возврат ошибки
               (`self.fail`, `decl_err`, `Err`), становится `if false && (УСЛОВИЕ) {`, такое же
               `if let ОБРАЗЕЦ = X {` — `if let (ОБРАЗЕЦ, true) = (X, false) {`, а у вызова
               проверки `self.…(…)?;` пропадает `?`. Берутся только однострочные.
  operators  — один раз на строку заменить `&&`↔`||`, `==`↔`!=`, `.any(`↔`.all(`, `<=`→`<`,
               `>=`→`>`; строки со строковыми литералами пропускаются.
  statements — убрать инструкцию, записанную одной строкой: вызов или присваивание; `continue` сделать
               `break`, а `break` убрать. Предложено вторым независимым ревью части 3 шага 4.

Запуск из корня репозитория на ЧИСТОЙ копии (скрипт правит файл на месте и возвращает его; перед
правкой делает копию `….orig` и при обрыве восстанавливает её при следующем запуске):
    python3 tools/verifier/mutate_verify.py checks
    python3 tools/verifier/mutate_verify.py operators --file compiler/src/verify/decls.rs
Без --file берутся все три файла, --lines ограничивает строки одного файла, например изменённые. Если
оболочка ограничивает время, задайте --budget СЕКУНД: скрипт остановится, сохранит прогресс в файл
состояния и продолжит при повторном запуске той же командой. Прогон детерминирован: перебираются все
кандидаты по порядку строк.
"""
import argparse
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import time

FILES = ["compiler/src/verify.rs", "compiler/src/verify/decls.rs", "compiler/src/verify/types.rs"]

OPS = [(" && ", " || "), (" || ", " && "), (" == ", " != "), (" != ", " == "),
       (".any(", ".all("), (".all(", ".any("), (" <= ", " < "), (" >= ", " > ")]


def fails(lines, i):
    """Возвращает ли тело, которое начинается после строки `i`, ошибку."""
    body = " ".join(x.strip() for x in lines[i + 1:i + 7])
    cut = re.split(r"[;}]", body)[0]
    return re.search(r"return (Some\()?(self\.fail|decl_err|Err)\(|return self\.(no_answer|too_deep)\(", cut)


def cands_checks(lines):
    out = []
    for i, line in enumerate(lines):
        if line.strip().startswith("//"):
            continue
        m = re.match(r"^(\s*)if let (.*?) = (.*) \{\s*$", line)
        if m and fails(lines, i):
            out.append((f"{i}", i, f"{m[1]}if let ({m[2]}, true) = ({m[3]}, false) {{"))
            continue
        m = re.match(r"^(\s*)if (?!let )(.*) \{\s*$", line)
        if m and fails(lines, i):
            out.append((f"{i}", i, f"{m[1]}if false && ({m[2]}) {{"))
            continue
        m = re.match(r"^(\s*)(self\..*\))\?;\s*$", line)
        if m:
            out.append((f"{i}", i, f"{m[1]}let _ = {m[2]};"))
    return out


def cands_operators(lines):
    out = []
    for i, line in enumerate(lines):
        if line.strip().startswith("//") or '"' in line:
            continue
        for a, b in OPS:
            if a in line:
                out.append((f"{i}:{a}", i, line.replace(a, b, 1)))
    return out


def cands_statements(lines):
    out = []
    whole = True  # строка начинает инструкцию
    for i, line in enumerate(lines):
        text = line.strip()
        if text == "#[cfg(test)]":
            break
        if text.startswith("//"):
            continue
        skip = text.startswith(("let ", "use ", "return", "debug_assert", "}", ")", "pub", "const ", "type ", "mod "))
        if whole and text.endswith(";") and not text.endswith("?;") and not skip:
            new = "break;" if text == "continue;" else ""
            out.append((f"{i}", i, line.replace(text, new)))
        whole = text.endswith(("{", "}", ";", ",")) or not text
    return out


def run(cmd, crate, timeout):
    p = subprocess.Popen(cmd, shell=True, cwd=crate, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                         text=True, start_new_session=True)
    try:
        out = "\n".join(p.communicate(timeout=timeout))
    except subprocess.TimeoutExpired:
        os.killpg(p.pid, signal.SIGKILL)  # вместе с зависшим тестом: он в той же группе процессов
        p.communicate()
        return "убит", ""  # тесты зависли — правка замечена
    if p.returncode == 0:
        return "ВЫЖИЛ", out  # собралось, и все тесты прошли
    if "could not compile" in out or "error[" in out:
        return "не собралось", out
    return "убит", out


def mutate(path, args, crate, state, deadline):
    """Перебирает мутантов одного файла; `False` — время вышло."""
    src, bak = os.path.join(args.repo, path), os.path.join(args.repo, path) + ".orig"
    with open(src, encoding="utf-8") as f:
        lines = f.read().split("\n")
    cands = MODES[args.mode](lines)
    if args.lines:
        ranges = [[int(x) for x in r.split("-")] for r in args.lines.split(",")]
        cands = [c for c in cands if any(r[0] <= c[1] + 1 <= r[-1] for r in ranges)]
    done = state.setdefault(path, {})
    complete = True
    shutil.copyfile(src, bak)
    try:
        for key, i, new_line in cands:
            if key in done:
                continue
            if time.time() > deadline:
                complete = False
                break
            with open(src, "w", encoding="utf-8") as f:
                f.write("\n".join(lines[:i] + [new_line] + lines[i + 1:]))
            done[key] = [run(args.test_cmd, crate, 300)[0], i + 1, lines[i].strip()]
            with open(args.state, "w") as f:
                json.dump(state, f)
    finally:
        shutil.copyfile(bak, src)
        os.remove(bak)
    seen = [done[c[0]] for c in cands if c[0] in done]
    count = {w: sum(v[0] == w for v in seen) for w in ("убит", "ВЫЖИЛ", "не собралось")}
    print(f"{path}, {args.mode}: кандидатов {len(cands)} | проверено {len(seen)} | убито {count['убит']}"
          f" | ВЫЖИЛО {count['ВЫЖИЛ']} | не собралось {count['не собралось']}")
    for v in sorted((v for v in seen if v[0] == "ВЫЖИЛ"), key=lambda v: v[1]):
        print(f"  выжил: строка {v[1]}: {v[2]}")
    return complete


MODES = {"checks": cands_checks, "operators": cands_operators, "statements": cands_statements}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("mode", choices=MODES)
    ap.add_argument("--repo", default=".")
    ap.add_argument("--file", action="append", help="какой файл портить; можно несколько раз")
    ap.add_argument("--lines", help="только эти строки: `ОТ-ДО` и номера через запятую")
    ap.add_argument("--budget", type=float, default=1e9)
    ap.add_argument("--state", default=None)
    ap.add_argument("--test-cmd", default="cargo test --offline --test verify --test verify_generics")
    args = ap.parse_args()
    crate = os.path.join(args.repo, "compiler")
    args.state = args.state or os.path.join(args.repo, f".mutate_{args.mode}.json")
    files = args.file or FILES
    for path in FILES:  # прошлый запуск оборвали: вернуть исходник
        src = os.path.join(args.repo, path)
        if os.path.exists(src + ".orig"):
            shutil.copyfile(src + ".orig", src)
            os.remove(src + ".orig")
    # Базовый прогон: на неиспорченном коде тесты обязаны проходить, иначе все мутанты «убиты» впустую.
    verdict, out = run(args.test_cmd, crate, 900)
    if verdict != "ВЫЖИЛ":
        sys.exit("базовый прогон не проходит — мутации бессмысленны. Запускайте из корня полного клона "
                 "репозитория (тестам нужен spec/ir-core.md).\n" + "\n".join(out.strip().split("\n")[-15:]))
    state = {}
    if os.path.exists(args.state):
        with open(args.state) as f:
            state = json.load(f)
    deadline = time.time() + args.budget
    if not all([mutate(path, args, crate, state, deadline) for path in files]):
        print("не закончено: повторите команду, прогресс сохранён в", args.state)


if __name__ == "__main__":
    main()
