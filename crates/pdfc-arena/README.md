# pdfc-arena

The adapter that lets [PDF Arena](https://pdf-arena.com/en/) measure `pdfc-view`: it draws the pages it is asked for to
PPM files and prints how long each one took.

```sh
cargo run --release -p pdfc-arena -- file.pdf 1000 /tmp/page 1 2   # /tmp/page_p1.ppm, /tmp/page_p2.ppm
```

## Try it on your machine

```sh
python3 scripts/try-pdf-arena.py          # quick
python3 scripts/try-pdf-arena.py --all    # every heavy page, about 6 GB of files
python3 scripts/try-pdf-arena.py --score  # all of it, 140 real PDFs (200 MB more), and the score
```

This fetches the arena at a fixed commit, builds the adapter from this checkout, writes the arena's test files from a
seed and measures the reader with the arena's own code. It needs Git, Cargo and Python 3.9 or later. Everything stays in
`target/pdf-arena`; no other reader is downloaded, and nothing is sent anywhere. The start of the script says what it
leaves out.

## The entry

`entry/` holds what a pull request to the arena would add: `pdf-common.json` goes in `medir/contrincantes/`, and
`arena.patch` changes `medir/arena.py`. It has not been submitted. It pins a commit of
`main` that is older than this branch, so the entry would build a slower engine than the script measures. The pin moves
when this branch is merged.
