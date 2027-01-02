#!/usr/bin/env python3
"""Пробы линейности проверщика по парам размеров: часть 3 шага 4, по находкам независимого ревью.

Каждая проба `probe_limits.py` растит что-то одно, а квадрат прячется в произведении: n методов у типа
шириной n, n тестов, которые зовут функцию с n службами, n реализаций интерфейса с именем в n знаков.
Здесь один модуль, где связано всё, что бывает в обобщённом коде, и у каждого размера в нём — свой
параметр. Большими делаются один или два параметра, остальные малы; время и память проверки
сравниваются с размером текста.

Запуск из корня репозитория, собрав пример `verify_file` в выпускной сборке:
    cargo build --release --example verify_file --manifest-path compiler/Cargo.toml
    python3 tools/verifier/probe_pairs.py                 # все пары
    python3 tools/verifier/probe_pairs.py --only uses,tests   # одна пара
    python3 tools/verifier/probe_pairs.py --error         # тот же модуль с ошибкой в самом конце
Печатает пары, где проверка дольше --ms миллисекунд на мегабайт текста (и не меньше --floor мс всего)
или берёт больше --mb мегабайт на мегабайт текста (и не меньше --base МБ), и худшие из остальных.
"""
import argparse
import itertools
import os
import resource
import subprocess
import sys
import tempfile

EXE = 'compiler/target/release/examples/verify_file'

# размер: малое значение
SMALL = dict(
    tparams=2,     # параметры типов у записи
    rparams=1,     # переменные требований у записи и функции
    fields=1,      # поля записи без параметров
    width=2,       # элементы кортежа
    depth=2,       # вложенность типа
    iparams=1,     # параметры интерфейса
    supers=2,      # требуемые интерфейсы списком
    chain=2,       # и цепочкой
    grow=1,        # на сколько уровней растёт аргумент у каждого следующего в цепочке
    required=1,    # методы без тела
    defaults=1,    # методы по умолчанию
    iuses=1,       # службы у методов интерфейса
    mparams=1,     # параметры типов у метода интерфейса
    mbounds=1,     # ограничения у каждого из них
    impls=2,       # реализации интерфейса
    hvars=2,       # переменные в заголовке, который сверяется со всеми остальными
    copies=1,      # типы, у которых простое перечисление
    inherent=1,    # собственные методы у одной реализации
    blocks=1,      # собственные реализации у одного типа
    uses=1,        # службы функции
    without=1,     # запреты
    bounds=1,      # ограничения параметра
    calls=1,       # вызовы в теле
    funcs=1,       # функции, которые зовут
    tests=1,       # тесты, которые зовут
    variants=2,    # варианты перечисления
    vfields=1,     # поля одного варианта
    params=1,      # параметры функции
    kinds=1,       # разные типы, с которыми зовут
    nest=1,        # вложенность блоков
    sets=1,        # пункты в наборе-аргументе
    again=1,       # повторы первого в каждом списке: ограничений, требуемых, служб, запретов
    limits=1,      # границы требований у одного ограничения
    litems=1,      # службы в границе
    lchain=2,      # границы цепочкой: одна отсылает к методу следующего параметра
    name_type=1, name_iface=1, name_method=1, name_func=1, name_service=1, name_param=1, name_field=1,
    name_variant=1, name_var=1,
)


def gen(d, error=False):
    n = lambda key, base: base + 'x' * (d['name_' + key] - 1)
    T, I, M, F, S, P, X, V, E = (n(k, b) for k, b in (
        ('type', 'S'), ('iface', 'I'), ('method', 'm'), ('func', 'f'), ('service', 's'), ('param', 'p'),
        ('field', 'y'), ('variant', 'v'), ('var', 'E')))
    join = lambda k, f, sep=', ': sep.join(f(i) for i in range(k))
    tps, rps = join(d['tparams'], lambda i: f'T{i}'), join(d['rparams'], lambda i: f'uses {E}{i}')
    sset = 'uses (' + join(d['sets'], lambda i: f'net{i}') + ')'
    deep = lambda t: 'W[' * d['depth'] + t + ']' * d['depth']
    wide = lambda t: '(' + ', '.join([t] * max(2, d['width'])) + ')'
    # большой тип: глубокий, а в глубине — широкий
    big = lambda k: deep(wide(f'K{k % d["kinds"]}'))
    record = lambda k: (f'{T}[' + ', '.join([big(k)] + ['i64'] * (d['tparams'] - 1) + [sset] * d['rparams']) + ']')
    again = lambda items: items[:1] * (d['again'] - 1) + items
    services = [f'{S}{i}' for i in range(d['uses'])]
    evars = [f'{E}{i}' for i in range(d['rparams'])]
    bans = [f'ban{i}' for i in range(d['without'])]
    bounds = ' and '.join(again([f'B{i}' for i in range(d['bounds'])]) + [f'{I}[' + ', '.join(['i64'] * d['iparams']) + ']'])
    nets = [f'net{i}' for i in range(d['sets'])]
    out = ['ir 1', 'struct W[T] { x: T }']
    out += [f'struct K{i} {{ k: i64 }}' for i in range(d['kinds'])]
    out += [f'struct {T}[{tps}, {rps}] {{ ' + join(d['tparams'], lambda i: f'{X}{i}: T{i}') + ', '
            + join(d['fields'], lambda i: f'{X}g{i}: i64') + ' }']
    out += [f'enum {T}V[T] {{ ' + ', '.join([f'{V}0(' + join(d['vfields'], lambda i: f'{X}{i}: T') + ')']
                                           + [f'{V}{i}(T)' for i in range(1, d['variants'])]) + ' }']
    # интерфейсы: ограничения, требуемые списком и цепочкой; все реализованы для любого типа
    out += [f'interface B{i} {{ }}\n\nimpl[T] B{i} for T {{ }}' for i in range(d['bounds'])]
    out += [f'interface A{i} {{ }}\n\nimpl[T] A{i} for T {{ }}' for i in range(d['supers'])]
    grown = 'W[' * d['grow'] + 'X' + ']' * d['grow']
    out += [f'interface C{i}[X]' + (f': C{i - 1}[{grown}]' if i else '') + f' {{ }}\n\nimpl[X, T] C{i}[X] for T {{ }}'
            for i in range(d['chain'])]
    supers = ' and '.join(again([f'A{i}' for i in range(d['supers'])]) + [f'C{d["chain"] - 1}[i64]'])
    iservices = again([f'i{S}{i}' for i in range(d['iuses'])])
    mgen = lambda own: '[' + join(d['mparams'], lambda i: f'U{i}: {own}') + ']'
    # у реализации — те же ограничения, но каждое один раз
    listed = [f'B{i % d["bounds"]}' for i in range(d['mbounds'])]
    theirs, mine = (mgen(' and '.join(b)) for b in (listed, dict.fromkeys(listed)))
    head = lambda i: (f'func {M}{i}{theirs}(self: Self) uses ({", ".join(iservices)}) '
                      f'without ({", ".join(again(bans[:1]))}, crash)')
    out += [f'interface {I}[' + join(d['iparams'], lambda i: f'X{i}') + f']: {supers} {{\n'
            + ''.join(f'  {head(i)}\n' for i in range(d['required']))
            + ''.join(f'  func {M}d{i}(self: Self) without (crash) {{ }}\n' for i in range(d['defaults'])) + '}']
    body = lambda t: ''.join(f'  func {M}{i}{mine}(self: {t}) without ({bans[0]}) {{ }}\n' for i in range(d['required']))
    iargs = lambda first: ', '.join([first] + ['i64'] * (d['iparams'] - 1))
    kinds = list(dict.fromkeys(record(k) for k in range(d['kinds'])))
    out += [f'impl {I}[{iargs("i64")}] for {t} {{\n{body(t)}}}' for t in kinds]
    out += [f'struct Z{i} {{ z: i64 }}\n\nimpl {I}[{", ".join(["Self"] * d["iparams"])}] for (Z{i}, {big(0)}) {{\n{body(f"(Z{i}, {big(0)})")}}}'
            for i in range(d['impls'])]
    # одна широкая реализация не пересекается с остальными только потому, что тип был бы бесконечным;
    # широкая часть стоит последней: с неё начинается сверка
    wide_head = join(max(2, d['hvars']), lambda i: f'N{i}')
    out += ['interface H[X, Y, U, V] { }']
    out += [f'impl[Y, U] H[Array[u8, {i}], Y, W[Y], U] for K0 {{ }}' for i in range(d['impls'])]
    out += [f'impl[Z, {wide_head}, B] H[Z, B, B, ({wide_head})] for K0 {{ }}']
    out += [f'impl[{tps}, {rps}] {T}[{tps}, ' + join(d['rparams'], lambda i: f'uses ({E}{i})') + '] {\n'
            + ''.join(f'  func h{b}x{i}() {{ }}\n' for i in range(d['inherent'])) + '}' for b in range(d['blocks'])]
    out += [f'struct Q{i} {{ }}\n\nimpl std.Copy for Q{i} {{ }}\n\nimpl std.Copy for {T}V[Q{i}] {{ }}' for i in range(d['copies'])]
    # граница у ограничения: реализация подходит тем, кто укладывается в обещание интерфейса, и
    # выводится это через границы вызывающей функции — доказывает последняя из них
    lits, eq = ', '.join(f'l{S}{i}' for i in range(d['litems'])), lambda t: f'({t} as std.Eq).eq'
    out += [f'interface Lim {{\n  func lim(self: Self) uses ({lits})\n}}', 'struct LP[T] { x: T }',
            f'impl[T: std.Eq uses ({lits})] Lim for LP[T] {{\n  func lim(self: LP[T]) uses ({eq("T")}) {{\n'
            f'    t: bool = call {eq("T")}(borrow self.x, borrow self.x)\n  }}\n}}']
    to_next = lambda i: ' and '.join(f'std.Eq uses ({eq(f"L{i + 1}")}' + (f', more{j}' if j else '') + ')'
                                     for j in reversed(range(d['limits'])))
    lgen = ', '.join([f'L{i}: {to_next(i)}' for i in range(d['lchain'] - 1)] + [f'L{d["lchain"] - 1}: std.Eq uses ({lits})'])
    out += [f'func l{i}[{lgen}](p: LP[L0]) uses ({eq("L0")}) {{\n'
            + '  call (LP[L0] as Lim).lim(borrow p)\n' * d['calls'] + '}' for i in range(d['funcs'])]
    out += [f'struct LK{i} {{ }}\n\nimpl std.Eq for LK{i} {{\n  func eq(self: LK{i}, other: LK{i}) -> bool uses ({lits}) {{\n'
            f'    return const true\n  }}\n}}' for i in range(d['kinds'])]
    out += [f'func lg{i}(p: LP[LK{i % d["kinds"]}]) uses ({lits}) {{\n  call l0[' + ', '.join([f'LK{i % d["kinds"]}'] * d['lchain'])
            + '](borrow p)\n}' for i in range(d['tests'])]
    # функция, где всё это требуется, и те, кто её зовёт
    fgen = f'[T: {bounds}, ' + ', '.join(f'uses {e} without ({", ".join(bans)})' for e in evars) + ']'
    fsig = (f'func {F}{fgen}(' + ', '.join([f'{P}: T'] + [f'{P}{i}: i64' for i in range(1, d['params'])])
            + f') uses ({", ".join(again(services) + iservices[-d["iuses"]:] + evars)}) without ({", ".join(again(bans))})')
    margs = '[' + ', '.join(['i64'] * d['mparams']) + ']'
    out += [f'{fsig} {{\n  call (T as {I}[{iargs("i64")}]).{M}0{margs}(borrow {P})\n  call (T as {I}[{iargs("i64")}]).{M}d0(borrow {P})\n}}']
    # значение каждого типа — параметр вызывающей
    params = ', '.join(f'{P}k{k}: {record(k)}' for k in range(d['kinds']))
    call = lambda k: (f'await call {F}[{record(k)}, ' + ', '.join([sset] * d['rparams'])
                      + f'](borrow {P}k{k % d["kinds"]}' + ', const 1' * (d['params'] - 1) + ')')
    use = lambda k: [call(k), f'call ({record(k)}).h{k % d["blocks"]}x{k % d["inherent"]}()',
                     f'local o{k}: {T}V[{big(k)}]']
    code = ''.join(f'  {s}\n' for k in range(max(d['calls'], d['kinds'])) for s in use(k))
    for i in range(d['nest']):
        code = f'  c{i}: bool = const true\n  if c{i} {{\n{code}  }} else {{ }} [held:]\n'
    usual = f'({params}) uses ({", ".join(services + iservices[-d["iuses"]:] + nets)})'
    out += [f'func g{i}{usual} without ({", ".join(bans)}) {{\n{code}}}' for i in range(d['funcs'])]
    args = ', '.join(f'borrow {P}k{k}' for k in range(d['kinds']))
    out += [f'func t{i}{usual} {{\n  call g0({args})\n}}' for i in range(d['tests'])]
    out += [f'func svc() uses ({", ".join(services)}) {{ }}']
    out += [f'test "u{i}" {{\n  call svc()\n  local a: {record(i)}\n}}' for i in range(d['tests'])]
    if error:
        out += [f'func last(a: {record(0)}) -> {record(0)} {{ }}']
    return '\n\n'.join(out) + '\n'


def limit():
    resource.setrlimit(resource.RLIMIT_AS, (6 << 30, 6 << 30))


def run(text, path):
    with open(path, 'w', encoding='utf-8') as f:
        f.write(text)
    # память — самого процесса, а не наибольшего из бывших
    shell = [sys.executable, '-c', 'import resource, subprocess, sys\n'
             'r = subprocess.run(sys.argv[1:], capture_output=True, text=True)\n'
             'print(resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss // 1024, r.returncode)\nprint(r.stdout)']
    try:
        r = subprocess.run(shell + [EXE, path], capture_output=True, text=True, timeout=60, preexec_fn=limit)
    except subprocess.TimeoutExpired:
        return 60_000.0, 0, 'не кончилось за 60 с'
    first, _, rest = r.stdout.partition('\n')
    mb, code = map(int, first.split())
    line = [l for l in rest.split('\n') if l.startswith('verify')]
    if code or not line:
        return 0.0, mb, f'не проверилось: код {code} {rest.strip()[-200:]}'
    word = line[0].rsplit(' ', 1)[1]
    for unit, k in (('ms', 1.0), ('µs', 1e-3), ('ns', 1e-6), ('s', 1e3)):
        if word.endswith(unit):
            return float(word[:-len(unit)]) * k, mb, line[0]
    return 0.0, mb, line[0]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('--n', type=int, default=3000, help='большое значение')
    ap.add_argument('--bytes', type=int, default=1_500_000, help='наибольший текст: до него растёт n')
    ap.add_argument('--only', help='размеры через запятую')
    ap.add_argument('--ms', type=float, default=1200)
    ap.add_argument('--floor', type=float, default=250)
    ap.add_argument('--mb', type=float, default=600)
    ap.add_argument('--base', type=float, default=250)
    ap.add_argument('--error', action='store_true')
    ap.add_argument('--save')
    a = ap.parse_args()
    if not os.path.exists(EXE):
        sys.exit(f'нет {EXE}')
    # вложенность блоков обходится рекурсивно, её предел ниже (probe_limits.py)
    pairs = [tuple(a.only.split(','))] if a.only else (
        [(k,) for k in SMALL] + list(itertools.combinations(SMALL, 2)))
    rows, bad = [], 0
    with tempfile.TemporaryDirectory() as tmp:
        path = a.save or os.path.join(tmp, 'm.ir')
        for keys in pairs:
            # текст сам бывает квадратом: размер растёт, пока текст помещается
            n, text = 8, ''
            while True:
                more = gen({**SMALL, **{k: n for k in keys}}, a.error)
                if text and len(more) > a.bytes:
                    n = last
                    break
                text, last = more, n
                if n >= a.n:
                    break
                n = min(a.n, n * 3 // 2)
            ms, mb, line = run(text, path)
            size = len(text) / 1e6
            slow = ms > a.floor and ms / size > a.ms
            fat = mb > a.base and mb / size > a.mb
            verdict = 'принято' if 'принято' in line else line[line.find('«') + 1:][:110]
            row = (ms / size, f'{"×".join(keys):28} n={n:<5} {size * 1000:7.0f} КБ {ms:8.1f} мс {mb:5} МБ  {verdict}')
            rows.append(row)
            if slow or fat or line.startswith('не '):
                bad += 1
                print('МНОГО ', row[1], flush=True)
    rows.sort(reverse=True)
    print('худшие по времени на мегабайт:')
    for _, line in rows[:12]:
        print('      ', line)
    odd = [r for r in rows if 'принято' not in r[1] and 'не хватило шагов' not in r[1]]
    print(f'проб {len(rows)}, много времени или памяти — {bad}, отвергнуто не по бюджету — {len(odd)}')
    for _, line in odd[:10]:
        print('      ', line)


if __name__ == '__main__':
    main()
