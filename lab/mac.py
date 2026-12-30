"""Both readers on this Mac: big files in turns, then the timed internet documents against the arena's published times."""
import collections, os, sys, subprocess, json, statistics
from concurrent.futures import ThreadPoolExecutor
ROOT = os.getcwd(); ARENA = os.path.join(ROOT, 'target/pdf-arena/arena')
sys.path[:0] = [ARENA + '/medir', ARENA]; os.chdir(ARENA)
import arena, interactividad as it, internet
print(arena.maquina(), flush=True)
READERS = [r for r in ('pdf-common', 'emipdf') if os.path.exists(os.path.join(arena.BIN, r))]
got = collections.defaultdict(list)
arena.LADO = 992
for rnd in range(5):
    for r in READERS:
        for pdf, n in (('abismo', 1), ('helipuerto', 1)):
            f = os.path.join(ARENA, 'out/singularidad_%s.pdf' % pdf)
            if not os.path.exists(f) or pdf == 'helipuerto' and rnd > 1: continue
            st, steps = it.ejecutar_pasos(arena.comando(r, f, '/tmp/x', [n]), 120)
            got[pdf, r].append(round(steps.get(1, 0) + 0 * steps.get('abrir', 0), 3))
for k in sorted(got): print(*k, got[k], 'median', statistics.median(got[k]), flush=True)
c = internet.corpus(); ses = c['sesiones']
ids = {i for p in ses.values() for i, _ in p}
os.makedirs(internet.DIR, exist_ok=True)
def one(d):
    if not os.path.exists(internet.ruta(d['id'])):
        with open(internet.ruta(d['id']), 'wb') as f: f.write(internet._sacar(d))
with ThreadPoolExecutor(8) as ex: list(ex.map(one, [d for d in internet.lista() if d['id'] in ids]))
ms = {}
for r in READERS:
    t, _, n = internet.reloj(r, ses, 2)
    ms[r] = t
    reg = {'ms': t, 'mal': {p: {} for p in t}}
    print(r, 'rounds', n, json.dumps(internet.puntuar(reg, c)), flush=True)
for p in ms[READERS[0]]:
    vel = c['velocidad'][p]
    a = ms[READERS[0]][p]
    rows = sorted((internet.nota_pagina(a.get(q, 1e9), v), q, a.get(q), v, ms[READERS[-1]][p].get(q)) for q, v in vel.items())
    print('worst', p, [('%.2f' % x[0], *x[1:]) for x in rows[:14]], flush=True)
print('MS', json.dumps({r: {p: {q: round(v, 2) for q, v in ms[r][p].items()} for p in ms[r]} for r in ms}), flush=True)
