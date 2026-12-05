#!/usr/bin/env python3
"""Сверка вердиктов проверки исходника Nulix с rustc на программах из gen_moves.py.
Из комплекта повторной проверки внешнего рецензента (28 ноября 2026); при переносе в репозиторий
вердикты Nulix даёт тест compiler/tests/moves_paths.rs, который заодно сверяет два пути проверки владения.

Запуск из корня репозитория (ветка main, нужен rustc/cargo не старше 1.87 в PATH):
    MV_ROOT=/tmp/nulix_moves python3 tools/moves/gen_moves.py 8000 5
    MV_ROOT=/tmp/nulix_moves python3 tools/moves/compare_moves.py

Что делает: 1) гонит `cargo test --release --test moves_paths -- --ignored` (проверка исходника на всех `nx/*.nx`);
2) компилирует каждый пакет `rs/batch*.rs` командой `rustc --crate-type lib --emit=metadata` (это полный анализ
владения, как `cargo check`) и относит ошибки к функциям по номерам строк; 3) сравнивает вердикты.
Классы: «оба приняли», «оба отвергли», «Nulix ПРИНЯЛ, а rustc отверг» (опасное: пропущенная ошибка),
«Nulix отверг, а rustc принял» (строже rustc; ожидаемо там, где решения Nulix строже: match take, решение 29).
В MV_ROOT пишутся: summary.json, rust_bad.json (номера программ, отвергнутых rustc), hits/ (тексты расхождений).
"""
import collections, json, os, re, shutil, subprocess, sys

root = os.environ.get('MV_ROOT', '/tmp/nulix_moves')
repo = os.environ.get('NULIX_REPO', '.')
ranges = {int(k): v for k, v in json.load(open(f'{root}/ranges.json')).items()}

if os.path.exists(f'{root}/nx_out.tsv'):
    os.remove(f'{root}/nx_out.tsv')
r = subprocess.run(f'cd {repo}/compiler && MV_DIR={root}/nx MV_OUT={root}/nx_out.tsv cargo test --release --offline --test moves_paths -- --ignored 2>&1 | tail -3',
                   shell=True, capture_output=True, text=True)
if not os.path.exists(f'{root}/nx_out.tsv'):
    sys.exit('проверка исходника не отработала:\n' + r.stdout)
nx = {}
for l in open(f'{root}/nx_out.tsv', encoding='utf-8').read().strip().split('\n'):
    p = l.split('\t')
    nx[int(p[0][1:])] = p[1:]

by_batch = {}
for i, (b, s, e) in ranges.items():
    by_batch.setdefault(b, []).append((i, s, e))
rs_err, other = {}, []
BORROW = {'E0381', 'E0382', 'E0384', 'E0499', 'E0502', 'E0503', 'E0505', 'E0506', 'E0507', 'E0508', 'E0509', 'E0594', 'E0596', 'E0597'}
for b, items in sorted(by_batch.items()):
    p = subprocess.run(['rustc', '--edition', '2021', '--crate-type', 'lib', '--emit=metadata', '-A', 'warnings',
                        '--error-format=short', '-o', f'{root}/out.rmeta', f'{root}/rs/{b}.rs'], capture_output=True, text=True)
    for l in p.stderr.split('\n'):
        m = re.match(r'^.*?(batch\d+)\.rs:(\d+):\d+: error(?:\[(E\d+)\])?: (.*)$', l)
        if not m:
            continue
        line, code, msg = int(m.group(2)), m.group(3) or '-', m.group(4)
        owner = [i for (i, s, e) in items if s <= line <= e]
        if code not in BORROW:
            other.append((b, line, code, msg))
        if owner:
            rs_err.setdefault(owner[0], []).append((code, msg))

n = len(ranges)
cnt = collections.Counter()
danger, cons, parse = [], [], []
for i in range(n):
    nv = nx[i]
    if nv[0] == 'PARSE':
        parse.append(i); cnt['parse'] += 1; continue
    nulix_ok, rust_ok = nv[0] == 'OK', i not in rs_err
    if nulix_ok and rust_ok: cnt['оба приняли'] += 1
    elif not nulix_ok and not rust_ok: cnt['оба отвергли'] += 1
    elif nulix_ok: cnt['Nulix ПРИНЯЛ, а rustc отверг'] += 1; danger.append(i)
    else: cnt['Nulix отверг, а rustc принял'] += 1; cons.append(i)
print(f"программ {n} | оба приняли {cnt['оба приняли']} | оба отвергли {cnt['оба отвергли']} | "
      f"Nulix ПРИНЯЛ, а rustc отверг {cnt['Nulix ПРИНЯЛ, а rustc отверг']} | Nulix отверг, а rustc принял {cnt['Nulix отверг, а rustc принял']} | "
      f"не разобрано Nulix {cnt['parse']} | посторонних ошибок rustc {len(other)}")
if other:
    print('посторонние ошибки rustc (ошибка генератора?):', other[:5])
if cons:
    c = collections.Counter(re.sub(r'в строке \d+', 'в строке N', nx[i][2])[:80] for i in cons)
    print('строже rustc, по сообщению Nulix:')
    for k, v in c.most_common():
        print(f'  {v:3d}  {k}')
shutil.rmtree(f'{root}/hits', ignore_errors=True)
for kind, ids in (('danger', danger), ('conservative', cons)):
    os.makedirs(f'{root}/hits/{kind}', exist_ok=True)
    for i in ids[:60]:
        body = open(f'{root}/nx/p{i:05d}.nx', encoding='utf-8').read().split('func f(', 1)[1]
        open(f'{root}/hits/{kind}/p{i:05d}.txt', 'w', encoding='utf-8').write(f'func f({body}\n// Nulix: {nx[i]}\n// rustc: {rs_err.get(i)}\n')
json.dump({'danger': danger, 'conservative': cons, 'parse': parse}, open(f'{root}/summary.json', 'w'))
json.dump(sorted(rs_err), open(f'{root}/rust_bad.json', 'w'))
