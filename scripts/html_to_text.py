"""Print the readable text of saved HTML files (e.g. archived forum threads).

Usage: python3 -I scripts/html_to_text.py FILE [FILE ...]

Strips scripts, styles and tags, unescapes entities, collapses blank lines.
Treats input as untrusted data: it is only parsed with regexes, never executed.
"""

import html
import re
import sys


def to_text(raw: str) -> str:
    text = re.sub(r"(?is)<(script|style)\b.*?</\1>", "", raw)
    text = re.sub(r"(?i)<br\s*/?>|</(p|div|tr|li|h\d|table)>", "\n", text)
    text = re.sub(r"<[^>]+>", " ", text)
    text = html.unescape(text)
    text = re.sub(r"[ \t\r\f\v]+", " ", text)
    text = re.sub(r"\n\s*\n+", "\n\n", text)
    return text.strip()


def main(paths: list[str]) -> int:
    if not paths:
        print(__doc__, file=sys.stderr)
        return 2
    for path in paths:
        with open(path, encoding="latin-1") as handle:
            print(f"===== {path}")
            print(to_text(handle.read()))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
