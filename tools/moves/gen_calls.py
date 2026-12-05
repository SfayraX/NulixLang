#!/usr/bin/env python3
"""Программы «один вызов» для правил, где Nulix мягче Rust по замыслу: простое значение в аргументе
копируется при вычислении, а элементы массива с разными числами не пересекаются (решение 30
spec/core-check.md, правило 6 spec/ir-core.md). Написан при повторной проверке 30 ноября 2026: сверка
двух путей на этих программах нашла, что при `borrow mut` копия аргумента читалась раньше перемещения
аргумента левее.

Каждая программа — функция h с параметрами по режимам аргументов и тест: один вызов h(...) и проверки
значений после него (assert). h возвращает сумму значений, которые получила на входе, и прибавляет
10·(номер параметра + 1) к тому, что ей отдали как mut. Ожидаемые значения считает этот скрипт:
простое копируется при вычислении аргумента, до вызова ничего не меняется.

Виды аргумента (62): место типа Token — mut, для чтения и take; запись Pair — так же; i64 — копия
и mut; внутренние вызовы weight(место) и consume(место); use_i(места). Места: поля записи, элементы
массива с числами и с номерами-переменными i = 0 и j = 1, переменные.

Запуск: python3 gen_calls.py КАТАЛОГ [ЧИСЛО_ТРОЕК ЗЕРНО]
Пишет КАТАЛОГ/nx/cNNNNN.nx: все пары видов аргумента (3 844 программы) и ЧИСЛО_ТРОЕК случайных троек.
Проверяет их compiler/tests/moves_paths.rs.
"""
import itertools, os, random, shutil, sys

PRE = '''@file(develop)

struct Token {
\tweight: i64
}

struct Pair {
\tleft: Token
\tright: Token
\tcount: i64
}

func token(w: i64) -> Token {
\tToken(weight: w)
}

func weight(t: Token) -> i64 {
\tt.weight
}

func use_i(n: i64) -> i64 {
\tn
}

func consume(take t: Token) -> i64 {
\tt.weight
}

'''

# начальные значения простых мест; номера i = 0, j = 1
INIT = {'v.left.weight': 1, 'v.right.weight': 2, 'v.count': 3,
        'a[0].weight': 4, 'a[1].weight': 5, 'a[2].weight': 6,
        'ia[0]': 7, 'ia[1]': 8, 'ia[2]': 9, 't.weight': 10, 'x': 11}
IDX = {'i': 0, 'j': 1}


def resolve(place):
    """Место с номерами-переменными — место при исполнении."""
    for k, n in IDX.items():
        place = place.replace(f'[{k}]', f'[{n}]')
    return place


TOKENS = ['v.left', 'v.right', 'a[0]', 'a[1]', 'a[i]', 'a[j]', 't']
PAIRS = ['v']
INTS = ['v.count', 'v.left.weight', 'a[0].weight', 'a[1].weight', 'a[i].weight', 'ia[0]', 'ia[1]', 'ia[i]', 'ia[j]', 'x', 't.weight']

# аргумент: (текст, тип параметра, режим параметра, место, что делается с местом)
ARGS = []
for p in TOKENS:
    ARGS += [(f'mut {p}', 'Token', 'mut', p, 'mut'), (p, 'Token', 'read', p, 'read'), (p, 'Token', 'take', p, 'take')]
for p in PAIRS:
    ARGS += [(f'mut {p}', 'Pair', 'mut', p, 'mut'), (p, 'Pair', 'read', p, 'read'), (p, 'Pair', 'take', p, 'take')]
for p in INTS:
    ARGS += [(p, 'i64', 'read', p, 'copy'), (f'mut {p}', 'i64', 'mut', p, 'mut')]
for p in TOKENS:
    ARGS += [(f'weight({p})', 'i64', 'read', p, 'inner-read'), (f'consume({p})', 'i64', 'read', p, 'inner-take')]
ARGS += [('use_i(v.count)', 'i64', 'read', 'v.count', 'copy'), ('use_i(x)', 'i64', 'read', 'x', 'copy')]


def entry_value(ty, place, use):
    """Значение, которое h получает на входе: до вызова ничего не меняется."""
    r = resolve(place)
    if ty == 'Pair':
        return INIT['v.count'] + INIT['v.left.weight'] + INIT['v.right.weight']
    if ty == 'Token' or use in ('inner-read', 'inner-take'):
        return INIT[r + '.weight']
    return INIT[r]


def program(args):
    params, reads, effects = [], [], []
    for k, (_, ty, mode, _, _) in enumerate(args):
        name = f'p{k}'
        params.append(f'{"mut " if mode == "mut" else "take " if mode == "take" else ""}{name}: {ty}')
        reads.append({'Token': f'{name}.weight', 'Pair': f'{name}.count + {name}.left.weight + {name}.right.weight', 'i64': name}[ty])
        if mode == 'mut':
            field = {'Token': f'{name}.weight', 'Pair': f'{name}.count', 'i64': name}[ty]
            effects.append(f'\t{field} += {10 * (k + 1)}')
    callee = f'func h({", ".join(params)}) -> i64 {{\n\tlet s = {" + ".join(reads)}\n' + ''.join(e + '\n' for e in effects) + '\ts\n}\n'
    expected = 0
    state = dict(INIT)
    moved = set()
    for k, (_, ty, mode, place, use) in enumerate(args):
        expected += entry_value(ty, place, use)
        if use in ('take', 'inner-take'):
            moved.add(resolve(place))
        if mode == 'mut':
            r = resolve(place)
            state[{'Token': r + '.weight', 'Pair': 'v.count', 'i64': r}[ty]] += 10 * (k + 1)
    checks = [f'r == {expected}']
    for key, val in state.items():
        if not any(key == m or key.startswith(m + '.') for m in moved):
            checks.append(f'{key} == {val}')
    test = ('test "c" {\n\tvar v = Pair(left: token(1), right: token(2), count: 3)\n'
            '\tvar a: Array[Token, 3] = [token(4), token(5), token(6)]\n\tvar ia: Array[i64, 3] = [7, 8, 9]\n'
            '\tvar t = token(10)\n\tvar x = 11\n\tvar i = 0\n\tvar j = 1\n'
            f'\tlet r = h({", ".join(a[0] for a in args)})\n' + ''.join(f'\tassert {c}\n' for c in checks) + '}\n')
    return PRE + callee + '\n' + test


def main():
    root = sys.argv[1]
    triples = int(sys.argv[2]) if len(sys.argv) > 2 else 0
    seed = int(sys.argv[3]) if len(sys.argv) > 3 else 1
    shutil.rmtree(f'{root}/nx', ignore_errors=True)
    os.makedirs(f'{root}/nx')
    combos = list(itertools.product(ARGS, repeat=2))
    rng = random.Random(seed)
    combos += [tuple(rng.choice(ARGS) for _ in range(3)) for _ in range(triples)]
    for n, args in enumerate(combos):
        open(f'{root}/nx/c{n:05d}.nx', 'w', encoding='utf-8').write(program(list(args)))
    print('программ', len(combos))


main()
