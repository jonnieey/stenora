#!/usr/bin/env python3
"""Overlay Stenora's new monitoring macros onto a shipped footswitch3.oxt.

The original 55 macros and every accelerator/add-on definition stay
byte-identical. Only the two new files in `macros/` are added.

Usage:
    python3 extension/build_extension.py BASE.oxt OUT.oxt

The base extension is not committed to this repository (the Python reference
is intentionally reference-only); pass the `footswitch3.oxt` from your
Footswitch3 installation or release archive.
"""

import pathlib
import sys
import zipfile


def main(argv):
    if len(argv) != 3:
        print(__doc__.strip(), file=sys.stderr)
        return 2
    base = pathlib.Path(argv[1])
    output = pathlib.Path(argv[2])
    source = pathlib.Path(__file__).resolve().parent / "macros"
    new_files = {path.name: path.read_bytes() for path in source.glob("*.py")}

    with zipfile.ZipFile(base) as archive:
        entries = archive.infolist()
        with zipfile.ZipFile(output, "w", zipfile.ZIP_DEFLATED) as result:
            for entry in entries:
                name = entry.filename
                if name in {"macros/" + new for new in new_files}:
                    continue
                result.writestr(entry, archive.read(name))
            for name, data in sorted(new_files.items()):
                result.writestr("macros/" + name, data)
    print("wrote {}".format(output))
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
