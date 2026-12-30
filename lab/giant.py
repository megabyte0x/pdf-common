"""Times the giant plan with different numbers of threads for each kind of work.

python3 lab/giant.py : builds, draws the page a few times in each way, prints the medians."""
import json
import os
import pathlib
import platform
import statistics
import subprocess
import sys
import tempfile

ROOT = pathlib.Path(__file__).resolve().parent.parent
ARENA = ROOT / 'target/pdf-arena/arena'
PLAN = ARENA / 'out/singularidad_abismo.pdf'
ROUNDS = int(os.environ.get('ROUNDS', 7))
# threads, run apart, decoders, readers, painters, bytes in a piece, pieces, errands, work in a batch, first step, ahead
WAYS = [
    '', '0,1,2', '0,1,3', '0,1,4', '0,1,4,6,6', '0,1,3,5,8', '0,1,4,,,1048576,20',
    '0,0,1', '0,0,2', '0,0,3', '0,0,4', '0,0,3,4,8', '0,0,3,5,6', '0,0,3,,,,,,50000,,4',
    '8', '6', '8,0,3', '6,0,3', '6,1,3', '12,1,4',
]


def main():
    if not PLAN.exists():
        sys.exit('no giant plan yet: run scripts/try-pdf-arena.py first')
    env = dict(os.environ, CARGO_TARGET_DIR=str(ROOT / 'target/pdf-arena/lab'), RUSTFLAGS='-C target-cpu=native')
    subprocess.run(['cargo', 'build', '--release', '--locked', '-q', '-p', 'pdfc-arena'], cwd=ROOT, env=env, check=True)
    binary = ROOT / 'target/pdf-arena/lab/release/pdfc-arena'
    print(platform.platform(), os.cpu_count(), 'cores')
    if sys.platform == 'darwin':
        names = ['machdep.cpu.brand_string', 'hw.perflevel0.logicalcpu', 'hw.perflevel1.logicalcpu', 'hw.memsize']
        print(subprocess.run(['sysctl', '-n', *names], capture_output=True, text=True).stdout.split('\n'))
    other = ARENA / 'lectores/bin/emipdf'
    ways = [(w or 'as it is', str(binary), w) for w in WAYS] + ([('emipdf', str(other), '')] if other.exists() else [])
    took = {name: [] for name, _, _ in ways}
    cpu = {name: [] for name, _, _ in ways}
    with tempfile.TemporaryDirectory() as tmp:
        for _ in range(ROUNDS):
            for name, program, knobs in ways:
                before = os.times()
                run = subprocess.run([program, str(PLAN), '992', tmp + '/p', '1'], capture_output=True, text=True,
                                     env=dict(os.environ, PDFC_KNOBS=knobs), check=False)
                after = os.times()
                for line in run.stdout.splitlines():
                    step = json.loads(line)
                    if step.get('paso') == 'pagina' and 's' in step:
                        took[name].append(step['s'] * 1000)
                        cpu[name].append((after[2] + after[3] - before[2] - before[3]) * 1000)
    for name, _, _ in ways:
        if took[name]:
            print('%-26s median %4.0f ms, best %4.0f, processor time %5.0f' % (
                name, statistics.median(took[name]), min(took[name]), statistics.median(cpu[name])))


main()
