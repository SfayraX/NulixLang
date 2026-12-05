#!/bin/sh
# Поведение целей для разбора раскладки и атомарных операций по таблице 16.48
# (spec/ir-core.md, раздел 6). Нужен clang с перечисленными целями; проверено на
# clang 18.1.3. Печатает числа раскладки и ассемблер; выводы записаны в разделе 6.
#   sh tools/targets/run.sh            — clang-18
#   CLANG=clang sh tools/targets/run.sh — другой clang
set -eu
CLANG=${CLANG:-clang-18}
dir=$(dirname "$0")

# Ассемблер функций одной строкой на функцию: цель, флаги, файл. Предупреждения
# clang печатаются по одному разу; без -mmcu AVR предупреждает о компоновке — оно
# к разбору не относится и выключено.
asm() {
	"$CLANG" --target="$1" $2 -Wno-avr-rtlib-linking-quirks -O2 -S -o - "$dir/$3" 2>&1 |
		awk '/warning:/ { sub(/^.*warning: /, "  предупреждение: "); if (!seen[$0]++) print; next }
			/^[a-z_0-9]+:/ { printf "\n  %s", $1; next }
			/^\t[a-z]/ { gsub(/\t/, " "); printf "%s;", $0 }
			END { print "" }'
}

echo "== Раскладка: {i8,i64} размер, смещение, выравнивание | {i8,i32,i8} размер, смещение | {i16,i8} | packed размер, смещение, выравнивание | align(16) размер, выравнивание | указатель"
for t in x86_64-linux-gnu i386-linux-gnu x86_64-windows-msvc i686-windows-msvc aarch64-linux-gnu \
	armv7a-linux-gnueabihf riscv32-unknown-elf msp430 avr; do
	printf '%-24s ' "$t"
	"$CLANG" --target="$t" -Wno-avr-rtlib-linking-quirks -S -emit-llvm -O0 -o - "$dir/layout.c" |
		grep -o '@sizes = .*' | sed 's/.*\[\(.*\)\].*/\1/; s/i16 //g; s/i32 //g'
done

echo
echo "== Поле @packed-записи: get — поле, deref — указатель, via_ref — указатель на поле"
for t in x86_64-linux-gnu thumbv6m-none-eabi riscv32-unknown-elf; do
	echo "-- $t"; asm "$t" "" packed.c
done

echo
echo "== Изменчивые обращения: rd64, wr64, rd32"
for t in x86_64-linux-gnu i386-linux-gnu armv7a-linux-gnueabihf thumbv6m-none-eabi riscv32-unknown-elf avr; do
	echo "-- $t"; asm "$t" "" volatile.c
done

echo
echo "== Атомарные операции"
asm_at() { echo "-- $1 $2"; asm "$1" "$2" atomics.c; }
asm_at x86_64-linux-gnu ""
asm_at aarch64-linux-gnu "-march=armv8-a"
asm_at aarch64-linux-gnu "-march=armv8.1-a"
asm_at armv7a-linux-gnueabihf ""
asm_at riscv64-unknown-linux-gnu "-march=rv64gc"
asm_at riscv32-unknown-elf "-march=rv32imac"
asm_at riscv32-unknown-elf "-march=rv32imc"
asm_at thumbv6m-none-eabi ""
asm_at avr ""

echo
echo "== 64-битное атомарное сложение на 32-битном x86"
for m in i486 i586; do
	echo "-- i386-linux-gnu -march=$m"
	"$CLANG" --target=i386-linux-gnu -march="$m" -O2 -S -o - "$dir/atomic64.c" 2>&1 |
		grep -E 'warning:|^add64a?:|cmpxchg8b|calll\s+__atomic|^al_[a-z_]*:|\.long\s+[0-9]' |
		sed 's/^\(.*\):\([0-9]*\):[0-9]*: warning: /  предупреждение, строка \2: /; s/#.*//; s/\t/ /g'
done
