"""Times a Python reference in a warm process, for the accessibility benchmark.

Usage: accessibility.py MODE OUTPUT SAMPLES INPUT...

`check` runs the PDF/UA checker pdfua, which knows 12 rules. `merge` runs
qpdf through pikepdf, which is fast and drops the tags. The last result goes
to OUTPUT; the median seconds per call are printed.
"""
import io
import statistics
import sys
import time


def check(paths):
    from pdfua import validate

    report = validate(paths[0])
    return repr([finding.rule_id for finding in report.findings]).encode()


def merge(files):
    import pikepdf

    target = pikepdf.new()
    for data in files:
        with pikepdf.open(io.BytesIO(data)) as source:
            target.pages.extend(source.pages)
    out = io.BytesIO()
    target.save(out)
    return out.getvalue()


def main():
    mode, output, samples, *paths = sys.argv[1:]
    if mode == "check":
        job, argument = check, paths
    else:
        job, argument = merge, [open(path, "rb").read() for path in paths]
    job(argument)
    times = []
    for _ in range(int(samples)):
        start = time.perf_counter()
        result = job(argument)
        times.append(time.perf_counter() - start)
    with open(output, "wb") as file:
        file.write(result)
    print(statistics.median(times))


if __name__ == "__main__":
    main()
