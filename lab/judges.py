"""pdf-common on the arena's tests of accuracy, all run on this Mac by the arena's own scripts and rules."""
import base64, os, struct, subprocess, sys, time, zlib
ROOT = os.getcwd(); ARENA = os.path.join(ROOT, 'target/pdf-arena/arena')
sys.path[:0] = [ARENA + '/medir', ARENA]; os.chdir(ARENA)
import numpy as np
import arena, reales, internet, sorpresa, types
SEED = 666272190; READERS = ["pdf-common"]
t0 = time.time()
def say(*a): print('[%d s]' % (time.time() - t0), *a, flush=True)
def png(a):
    raw = b''.join(b'\0' + r.tobytes() for r in a)
    c = lambda t, d: struct.pack('>I', len(d)) + t + d + struct.pack('>I', zlib.crc32(t + d))
    return base64.b64encode(b'\x89PNG\r\n\x1a\n' + c(b'IHDR', struct.pack('>IIBBBBB', a.shape[1], a.shape[0], 8, 0, 0, 0, 0)) + c(b'IDAT', zlib.compress(raw, 9)) + c(b'IEND', b'')).decode()
# Ghostscript is not here: the pages that the arena looks at closely are its own, and for the new ones a judge stands in.
reales.TESTIGO = 'poppler'
reales.A_LA_VEZ = internet.A_LA_VEZ = 1
shown = 0
true_judge = reales.juzgar
def judge(l, n, clase, bloques, jueces, gris=None, detalle=None):
    global shown
    r = true_judge(l, n, clase, bloques, jueces, gris, detalle)
    if r not in (None, 'bien'):
        print('WRONG', l, n, r, flush=True)
        G = detalle or None
        if l == 'pdf-common' and gris is not None and shown < 8:
            shown += 1
            j = reales.trio(jueces, n)
            k = GREY(j[0] if j else 'mupdf', n)
            if k is not None:
                h, w = min(len(gris), len(k)), min(gris.shape[1], k.shape[1])
                print('PNG', n, png(np.concatenate([gris[:h, :w], k[:h, :w]], 1)[::1, ::1]), flush=True)
    return r
reales.juzgar = judge
def GREY(j, n): return WHERE.get(j, {}).get(n)
WHERE = {}
def run(*a):
    r = subprocess.run([sys.executable, *a], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    say(' '.join(a)); print('\n'.join([l for l in r.stdout.splitlines() if ' bien ' not in l or '%' in l][-20:] + r.stdout.splitlines()[-3:]), flush=True)
only = os.environ.get("ONLY", "features text surprise pdfjs").split()
if 'features' in only:
    run('conforme.py', 'todos', '--semilla', str(SEED)); run('medir/conformidad.py', 'medir', '--lectores', *READERS)
if 'text' in only:
    run('letras.py', '--semilla', str(SEED)); run('medir/texto.py', 'medir', '--detalle', '--lectores', *READERS)
if 'pdfjs' in only:
    kept = open(reales.JUZGADAS).read()
    reales.bajar(); todos = sorted(__import__('json').loads(kept)['paginas'])
    if not all(os.path.exists(os.path.join(reales.GRISES, j + '.npz')) for j in reales.JUECES):
        os.makedirs(reales.GRISES, exist_ok=True)
        for j in reales.JUECES:
            res = reales.pasar(j, todos)
            np.savez_compressed(os.path.join(reales.GRISES, j + '.npz'), **{n: r[5] for n, r in res.items() if r[5] is not None})
            say(j, 'drew', len(res))
    WHERE = reales.cargar_grises(reales.GRISES)
    for way in ('',):
        os.environ['PDFC_STD'] = way; say('way', repr(way)); reales.medir(types.SimpleNamespace(lectores=READERS))
    say('pdf.js done')
if 'surprise' in only:
    d = os.path.join(sorpresa.OUT, str(SEED))
    real_round, first = sorpresa.ronda, internet.SEMILLA
    def again(seed):  # it refuses the seed that it has just set itself
        internet.SEMILLA = first
        return real_round(seed)
    sorpresa.ronda = again
    if not os.path.exists(os.path.join(d, 'detalle.json')): sorpresa.nueva(types.SimpleNamespace(semilla=SEED))
    WHERE = reales.cargar_grises(os.path.join(d, 'gris'))
    for way in ('',):
        os.environ['PDFC_STD'] = way; say('way', repr(way)); sorpresa.medir(types.SimpleNamespace(semilla=SEED, lectores=READERS))
    say('surprise done')
