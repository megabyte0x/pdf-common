set -u
sysctl -n machdep.cpu.brand_string hw.ncpu hw.perflevel0.logicalcpu hw.perflevel1.logicalcpu hw.memsize hw.pagesize 2>/dev/null
ARENA=target/pdf-arena/arena
PY=target/pdf-arena/venv/bin/python
if [ ! -d $ARENA/medir ]; then
  git init -q $ARENA
  git -C $ARENA fetch -q --depth 1 https://github.com/devruso-php-caca/pdf-arena.git d3f74f60f3a176f4cf82412c42544994e88bfb4b
  git -C $ARENA -c advice.detachedHead=false checkout -q FETCH_HEAD
fi
[ -x $PY ] || { python3 -m venv target/pdf-arena/venv; $PY -m pip install -q numpy; }
F=$ARENA/out/singularidad_abismo.pdf
[ -f $F ] || (cd $ARENA && time ../../../$PY generar.py abismo --semilla 4242 | tail -1)
export CARGO_TARGET_DIR=target/pdf-arena/build CARGO_PROFILE_RELEASE_DEBUG=1 RUSTFLAGS="-C target-cpu=native"
cargo build --release --locked -p pdfc-arena 2>&1 | tail -1
B=target/pdf-arena/build/release/pdfc-arena
one() { "$@" $F 992 /tmp/x 1 | grep '"n":1' | sed 's/.*"s":\([0-9.]*\).*/\1/'; }
for t in 0 1 2 3 4 6; do echo "threads $t: $(for i in 1 2 3 4 5; do PDFC_THREADS=$t one $B; done | tr '\n' ' ')"; done
/usr/bin/time -l $B $F 992 /tmp/x 1
sudo -n true && echo sudo
(sample pdfc-arena 2 1 -wait -mayDie -file /tmp/s.txt >/dev/null 2>&1 &) ; sleep 1; $B $F 992 /tmp/x 1 | tail -1; sleep 4
grep -v '^ *$' /tmp/s.txt | cut -c1-230 | head -400
