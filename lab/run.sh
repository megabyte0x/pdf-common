set -u
sysctl -n machdep.cpu.brand_string hw.ncpu hw.memsize
ARENA=$PWD/target/pdf-arena/arena; PY=$PWD/target/pdf-arena/venv/bin/python
[ -d $ARENA/medir ] || { git init -q $ARENA; git -C $ARENA fetch -q --depth 1 https://github.com/devruso-php-caca/pdf-arena.git d3f74f60f3a176f4cf82412c42544994e88bfb4b; git -C $ARENA -c advice.detachedHead=false checkout -q FETCH_HEAD; }
cp crates/pdfc-arena/entry/pdf-common.json $ARENA/medir/contrincantes/
[ -x $PY ] || { python3 -m venv target/pdf-arena/venv; $PY -m pip install -q numpy; }
for m in abismo helipuerto; do [ -f $ARENA/out/singularidad_$m.pdf ] || (cd $ARENA && $PY generar.py $m --semilla 4242 >/dev/null); done
$PY - <<'P'
import zlib
d=open('target/pdf-arena/arena/out/singularidad_abismo.pdf','rb').read()
i=j=0; best=(0,0)
while (j:=d.find(b'endstream',i))>=0:
    k=d.rfind(b'stream',i,j); best=max(best,(j-k,k)); i=j+9
o=zlib.decompressobj().decompress(d[best[1]:best[1]+best[0]].split(b'\n',1)[1])
for n,f in (('a',.5),('b',.7),('c',.15)): open('/tmp/%s.bin'%n,'wb').write(o[int(len(o)*f):][:12000000])
P
mkdir -p $ARENA/lectores/bin
if [ ! -x $ARENA/lectores/bin/emipdf ]; then
  L=$PWD/target/pdf-arena/readers; mkdir -p $L; cd $L
  [ -f mupdf/build/release/libmupdf.a ] || { git clone -q --depth 1 --branch 1.28.7 --recurse-submodules --shallow-submodules https://github.com/ArtifexSoftware/mupdf.git; make -C mupdf -j3 build=release libs >/tmp/mu.log 2>&1 || tail -5 /tmp/mu.log; }
  git clone -q --depth 1 --branch v1.2.0 https://github.com/emidevv/emipdf.git
  make -C emipdf -j3 MUPDF=$L/mupdf LIBDIR=$L/mupdf/build/release >/tmp/emi.log 2>&1 || tail -5 /tmp/emi.log
  cp emipdf/emipdf $ARENA/lectores/bin/emipdf; cd - >/dev/null
fi
export CARGO_TARGET_DIR=$PWD/target/pdf-arena/build CARGO_PROFILE_RELEASE_DEBUG=1 RUSTFLAGS="-C target-cpu=native"
cargo build --release --locked -p pdfc-arena 2>&1 | tail -1
B=$CARGO_TARGET_DIR/release/pdfc-arena; rm -f $ARENA/lectores/bin/pdf-common; cp $B $ARENA/lectores/bin/pdf-common
F=$ARENA/out/singularidad_abismo.pdf
E=$ARENA/lectores/bin/emipdf
cargo test --release -p pdfc-view --lib -- --ignored --nocapture list_names 2>&1 | grep -v '^warning' | cut -c1-400
T() { for i in 1 2 3 4 5; do /usr/bin/time -l "$@" $F 992 /tmp/x 1 2>&1 | awk '/"n":1/{split($0,a,"\"s\":"); w=substr(a[2],1,6)} / real /{u=$3; s=$5} END{print w, u, s}'; done | sort -n | sed -n '1p;3p' | tr '\n' '|'; echo; }
for round in 1; do echo "emipdf: wall user sys, best | median"; T $E
for c in "0 1 3" "1 1 3" "0 2 3" "0 3 3" "1 2 3" "1 4 10"; do set -- $c; echo "apart $1 split $2 threads $3"; PDFC_APART=$1 PDFC_SPLIT=$2 PDFC_THREADS=$3 T $B; done; done
for t in 1 3; do rm -f /tmp/s.txt; (for i in 1 2 3 4 5 6 7 8 9 10 11 12; do sample pdfc-arena 9 1 -wait -mayDie -file /tmp/s.$t.$i.txt >/dev/null 2>&1; done &) ; sleep 1; for i in 1 2 3 4 5; do PDFC_APART=0 PDFC_THREADS=$t $B $F 992 /tmp/x 1 | tail -1 | cut -c1-40; sleep 2; done
echo "== top of stack, $t threads"; cat /tmp/s.$t.*.txt | sed -n '/Sort by top of stack/,/Binary Images/p' | grep ' (in ' | sed -E 's/_R[A-Za-z0-9]*[0-9]+(pdfc_view|pdfc_flate|std|core|alloc)/\1/; s/Nt[A-Z][a-z0-9]*//g' | awk '{k=$1; n=$NF; t[k]+=n; a+=n} END{for(k in t) printf "%5.1f %6d %s\n", 100*t[k]/a, t[k], k}' | sort -rn | head -45 | cut -c1-140
pkill -f "sample pdfc-arena"; done
cargo test --release -p pdfc-view -p pdfc-jpeg -p pdfc-flate --lib 2>&1 | grep "test result\|panicked\|FAILED"
$PY lab/mac.py
