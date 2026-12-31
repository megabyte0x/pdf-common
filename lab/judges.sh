# Draws the arena's real PDFs with its four judges on this Mac, and judges pdf-common's drawings as the arena does.
set -u
sw_vers | tr '\n' ' '; sysctl -n machdep.cpu.brand_string hw.ncpu hw.memsize
R=$PWD; ARENA=$R/target/pdf-arena/arena; PY=$R/target/pdf-arena/venv/bin/python; L=$R/target/pdf-arena/readers
REV=a0710804
[ "$(cat $ARENA/.rev 2>/dev/null)" = $REV ] || { mkdir -p $ARENA; git init -q $ARENA; git -C $ARENA fetch -q --depth 1 https://github.com/devruso-php-caca/pdf-arena.git a07108045f646ad2e27b12925d6091b0f975098b; git -C $ARENA -c advice.detachedHead=false checkout -q -f FETCH_HEAD; echo $REV > $ARENA/.rev; }
cp crates/pdfc-arena/entry/pdf-common.json $ARENA/medir/contrincantes/
[ -x $PY ] || python3 -m venv target/pdf-arena/venv
$PY -m pip install -q numpy pypdfium2 fonttools pillow 2>&1 | tail -1
BIN=$ARENA/lectores/bin; AD=$ARENA/medir/adaptadores; mkdir -p $BIN $L; cd $L
[ -f mupdf/build/release/libmupdf.a ] || { git clone -q --depth 1 --branch 1.28.7 --recurse-submodules --shallow-submodules https://github.com/ArtifexSoftware/mupdf.git; make -C mupdf -j3 build=release libs >/tmp/mu.log 2>&1 || tail -5 /tmp/mu.log; }
cc -O2 -I $AD -I mupdf/include $AD/mupdf.c mupdf/build/release/libmupdf.a mupdf/build/release/libmupdf-third.a -lm -o $BIN/mupdf
[ -x $BIN/emipdf ] || { rm -rf emipdf; git clone -q --depth 1 --branch v1.2.0 https://github.com/emidevv/emipdf.git; make -C emipdf -j3 MUPDF=$L/mupdf LIBDIR=$L/mupdf/build/release >/tmp/emi.log 2>&1 || tail -5 /tmp/emi.log; cp emipdf/emipdf $BIN/emipdf; }
[ -d pdfium/public ] || { git clone -q --depth 1 --filter=blob:none --sparse https://github.com/chromium/pdfium.git; git -C pdfium sparse-checkout set public; }
D=$($PY -c 'import pypdfium2_raw,os;print(os.path.dirname(pypdfium2_raw.__file__))')
$PY -m pip list 2>/dev/null | grep -i pdfium
cp $D/libpdfium.dylib $BIN/; install_name_tool -id @rpath/libpdfium.dylib $BIN/libpdfium.dylib 2>/dev/null; codesign -f -s - $BIN/libpdfium.dylib 2>/dev/null
cc -O2 -I $AD -I pdfium/public $AD/pdfium.c $BIN/libpdfium.dylib -Wl,-rpath,$BIN -o $BIN/pdfium
swiftc -O $AD/pdfkit.swift -o $BIN/pdfkit 2>&1 | grep error
HOMEBREW_NO_AUTO_UPDATE=1 HOMEBREW_NO_INSTALL_CLEANUP=1 brew install -q poppler pkgconf >/tmp/brew.log 2>&1 || tail -5 /tmp/brew.log
c++ -O2 -std=c++20 -I $AD $AD/poppler.cpp $(pkg-config --cflags --libs poppler-cpp fontconfig) -o $BIN/poppler
cd $R
export CARGO_TARGET_DIR=$R/target/pdf-arena/build RUSTFLAGS="-C target-cpu=native"
cargo build --release --locked -p pdfc-arena 2>&1 | tail -1
rm -f $BIN/pdf-common; cp $CARGO_TARGET_DIR/release/pdfc-arena $BIN/pdf-common
ls $BIN
$PY lab/judges.py
