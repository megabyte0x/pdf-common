"""pdf-common's drawings of the arena's real PDFs against its four judges, all drawn on this Mac, by the arena's own rule."""
import base64, collections, json, os, struct, sys, time, zlib
from concurrent.futures import ThreadPoolExecutor
ROOT = os.getcwd(); ARENA = os.path.join(ROOT, 'target/pdf-arena/arena')
sys.path[:0] = [ARENA + '/medir', ARENA]; os.chdir(ARENA)
import numpy as np
import arena, reales, internet
READERS = ['pdf-common', 'emipdf']
reales.A_LA_VEZ = internet.A_LA_VEZ = 3
def say(*a): print(*a, flush=True)
def png(a):
    raw = b''.join(b'\0' + r.tobytes() for r in a)
    c = lambda t, d: struct.pack('>I', len(d)) + t + d + struct.pack('>I', zlib.crc32(t + d))
    return base64.b64encode(b'\x89PNG\r\n\x1a\n' + c(b'IHDR', struct.pack('>IIBBBBB', a.shape[1], a.shape[0], 8, 2, 0, 0, 0)) + c(b'IDAT', zlib.compress(raw, 9)) + c(b'IEND', b'')).decode()
def judge(what, drawn, pages, get):
    """drawn: {reader: {page: (class, blocks)}}"""
    J = {j: {q: b for q, (_, b) in drawn[j].items() if b is not None} for j in reales.JUECES}
    say(what, 'judged here: %d of the %d the arena judges;' % (sum(bool(reales.trio(J, q)) for q in pages), len(pages)), 'drawn by', {j: len(J[j]) for j in J})
    for r in READERS:
        n, bad = collections.Counter(), []
        for q in pages:
            c = reales.juzgar(r, q, *drawn[r][q], J)
            if c not in (None, 'bien'):
                c = reales.juzgar(r, q, *get(r, q), J)      # once more, alone
            n[c] += 1
            if c not in (None, 'bien'): bad.append((q, c))
        n[None] = n.pop(None, 0)
        say(' ', r, dict(n))
        for q, c in bad[:40]:
            b = drawn[r][q][1]; t = reales.trio(J, q, reales.FAMILIA.get(r))
            say('    WRONG', what, q, c, [(j, round(100 * reales.distintos(b, J[j][q]), 2), round(reales.tinta(b, J[j][q]), 2)) if b is not None else j for j in t])
            if r == 'pdf-common':
                k = J[t[0]][q]
                if b is None: b = k * 0
                h = min(len(b), len(k)); say('PNG', what, q, png(np.concatenate([b[:h], k[:h] * 0 + 128, k[:h]], 1)[:, :]) if b.shape[1] else '')
        # pages without three judges here, against any one of them
        far = [q for q in pages if reales.trio(J, q, reales.FAMILIA.get(r)) is None and drawn[r][q][1] is not None
               and not any(reales.coinciden(drawn[r][q][1], J[j][q]) for j in J if q in J[j] and j != reales.FAMILIA.get(r))]
        say('    not judged here and like no judge:', far[:30])
t0 = time.time()
reales.bajar()
with open(reales.JUZGADAS) as f: pages = sorted(json.load(f)['paginas'])
rutas = reales.pdfs(); arena.LADO = reales.LADO
def one(r, q):
    c, _, _, b, _ = reales.dibujar(r, rutas[q]); return c, b
drawn = {}
for r in (*reales.JUECES, *READERS):
    with ThreadPoolExecutor(3) as ex: drawn[r] = dict(zip(pages, ex.map(lambda q: one(r, q), pages)))
    say(r, 'pdf.js files drawn, %d s' % (time.time() - t0))
judge('pdfjs', drawn, pages, one)
internet.bajar()
say('internet files here, %d s' % (time.time() - t0))
c = internet.corpus(); plan = c['juzgadas']; pages = ['%s|%d' % (i, k) for i, ks in plan.items() for k in ks]
drawn = {}
for r in (*reales.JUECES, *READERS):
    drawn[r] = internet.acierto(r, plan); say(r, 'internet files drawn, %d s' % (time.time() - t0))
def again(r, q):
    i, k = q.split('|'); return internet.acierto(r, {i: [int(k)]})[q]
judge('internet', drawn, pages, again)
for p, (_, side) in internet.PRUEBAS.items():
    ses = {i: ks for i, ks in c['sesiones'][p]}; pages = list(c['velocidad'][p]); drawn = {}
    def clock(r, i):
        _, _, d = internet.pasar(r, i, ses[i], side); return {'%s|%d' % (i, k): (None, d.get(k)) for k in ses[i]}
    for r in (*reales.JUECES, *READERS):
        drawn[r] = {}
        with ThreadPoolExecutor(2) as ex:
            for d in ex.map(lambda i: clock(r, i), ses): drawn[r].update(d)
    judge(p, drawn, pages, lambda r, q: clock(r, q.split('|')[0])[q])
say('took %d s' % (time.time() - t0))
